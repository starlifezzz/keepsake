//! Save locations from the Ludusavi manifest: placeholder expansion,
//! wildcard matching on disk and registry key expansion.
//!
//! Placeholder rules follow the manifest's upstream semantics: `<base>` is
//! the install folder, `<game>` its folder name, `<home>` and the XDG folders
//! are host folders, `<win*>` folders are resolved through the game's Wine
//! prefix on non-Windows hosts (or the Windows environment on Windows), and
//! `<storeUserId>` is a single-folder wildcard. `when` constraints are not
//! evaluated; an entry whose path does not exist on this machine is skipped.

mod glob;

use std::fs;
use std::path::{Path, PathBuf};

use glob::NamePattern;

use super::backup::SavesGame;
use super::precise::map_host_path;
use super::registry::{normalize_key_path, RegistryHive};
use super::roots::{self, GameRoots};
use super::scan::{insert_found, walk_dir, Found, SaveSource, MAX_FOUND_FILES};
use super::wine;
use crate::model::{GameEntry, GameRef, Manifest};

const MAX_ENTRIES_PER_DIR: usize = 4096;
/// Upper bound on directories visited by all wildcard walks of one game.
const MAX_MANIFEST_VISITED_DIRS: usize = 50_000;
/// How many directory levels a `**` component may consume.
const MAX_STAR_DEPTH: usize = 10;

/// Adds every save file of `game` named by `manifest` to `out`.
pub(crate) fn scan_manifest(manifest: &Manifest, game: &SavesGame, roots: &GameRoots, out: &mut Found) {
    let Some((_, entry)) = lookup_game(manifest, game, roots.steam_app_id.as_deref()) else { return };
    let envs = environments(game, roots);
    if envs.is_empty() {
        return;
    }
    let mut seen: Vec<String> = Vec::new();
    for (pattern, _) in entry.save_files() {
        let Some(pattern) = normalize_pattern(pattern) else { continue };
        for env in &envs {
            let Some(expanded) = expand_pattern(&pattern, env) else { continue };
            if seen.contains(&expanded) {
                continue;
            }
            seen.push(expanded.clone());
            scan_expanded(&expanded, roots, out);
        }
    }
}

/// One registry key from the manifest, with a normalized hive and path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestRegistryKey {
    pub hive: RegistryHive,
    pub path: String,
}

/// Registry keys of `game` from `manifest`, plus warnings for entries that
/// use wildcards or placeholders the engine cannot resolve to one key.
pub fn registry_keys(manifest: &Manifest, game: &SavesGame, steam_app_id: Option<&str>) -> (Vec<ManifestRegistryKey>, Vec<String>) {
    let Some((_, entry)) = lookup_game(manifest, game, steam_app_id) else { return (Vec::new(), Vec::new()) };
    let store_id = store_game_id(game, steam_app_id);
    let mut keys = Vec::new();
    let mut warnings = Vec::new();
    for (raw, _) in entry.save_registry() {
        match parse_registry_key(raw, store_id.as_deref()) {
            Ok(key) => keys.push(key),
            Err(reason) => warnings.push(format!("{raw}: {reason}")),
        }
    }
    (keys, warnings)
}

fn lookup_game<'a>(manifest: &'a Manifest, game: &SavesGame, steam_app_id: Option<&str>) -> Option<(&'a str, &'a GameEntry)> {
    let game_ref = GameRef {
        app_name: game.app_name.clone(),
        title: game.title.clone(),
        steam_app_id: game
            .steam_app_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| steam_app_id.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)),
        gog_id: None,
    };
    manifest.find(&game_ref)
}

fn store_game_id(game: &SavesGame, steam_app_id: Option<&str>) -> Option<String> {
    let id = game
        .steam_app_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| steam_app_id.map(str::trim).filter(|s| !s.is_empty()))?;
    let is_steam = game.runner.eq_ignore_ascii_case("steam") || game.steam_app_id.is_some() || steam_app_id.is_some();
    if is_steam {
        Some(id.to_owned())
    } else {
        None
    }
}

/// Collapses the `*<storeUserId>` / `<storeUserId>*` forms the manifest uses
/// so they do not turn into two adjacent wildcards.
fn normalize_pattern(pattern: &str) -> Option<String> {
    let normalized = pattern.trim().replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    let normalized = normalized.replace("*<storeUserId>", "<storeUserId>").replace("<storeUserId>*", "<storeUserId>");
    Some(normalized)
}

#[derive(Debug, Clone)]
struct Env {
    home: Option<String>,
    xdg_data: Option<String>,
    xdg_config: Option<String>,
    install: Option<String>,
    install_name: Option<String>,
    steam_root: Option<String>,
    win_app_data: Option<String>,
    win_local_app_data: Option<String>,
    win_local_app_data_low: Option<String>,
    win_documents: Option<String>,
    win_public: Option<String>,
    win_program_data: Option<String>,
    win_dir: Option<String>,
    os_user: Option<String>,
    store_game_id: Option<String>,
    prefix_drive_c: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct WindowsFolders {
    app_data: Option<String>,
    local_app_data: Option<String>,
    local_app_data_low: Option<String>,
    documents: Option<String>,
    public: Option<String>,
    program_data: Option<String>,
    dir: Option<String>,
}

fn environments(game: &SavesGame, roots: &GameRoots) -> Vec<Env> {
    let home = non_empty(&roots.home).map(|s| s.replace('\\', "/"));
    let install = roots.install.as_deref().and_then(non_empty).map(|s| s.replace('\\', "/"));
    let install_name =
        install.as_deref().and_then(|p| Path::new(p).file_name()).map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty());
    let steam_root = derive_steam_root(game, roots).map(|p| slash_path(&p));
    let store_id = store_game_id(game, roots.steam_app_id.as_deref());
    let prefix = roots.prefix.as_deref().and_then(non_empty).map(PathBuf::from);
    let prefix_user = prefix.as_deref().map(|p| roots::wine_user(p, None).unwrap_or_else(|| "steamuser".to_string()));
    let host_user = host_user_name(home.as_deref());
    let folders = windows_folders(prefix.as_deref(), prefix_user.as_deref(), home.as_deref());
    let xdg_data = if cfg!(windows) { None } else { home.as_ref().map(|h| format!("{h}/.local/share")) };
    let xdg_config = if cfg!(windows) { None } else { home.as_ref().map(|h| format!("{h}/.config")) };
    let prefix_drive_c = prefix.as_deref().map(|p| slash_path(&p.join("drive_c")));
    let base = Env {
        home: home.clone(),
        xdg_data,
        xdg_config,
        install,
        install_name,
        steam_root,
        win_app_data: folders.app_data.clone(),
        win_local_app_data: folders.local_app_data.clone(),
        win_local_app_data_low: folders.local_app_data_low.clone(),
        win_documents: folders.documents.clone(),
        win_public: folders.public.clone(),
        win_program_data: folders.program_data.clone(),
        win_dir: folders.dir.clone(),
        os_user: host_user,
        store_game_id: store_id,
        prefix_drive_c,
    };
    let mut out = vec![base.clone()];
    let wine_user = if cfg!(windows) { None } else { prefix.as_deref().zip(prefix_user.as_deref()) };
    if let Some((prefix, user)) = wine_user {
        // On Linux/macOS a Windows game's `<home>` can mean the Wine
        // user's profile inside the prefix (`C:\users\steamuser`).
        let user_dir = slash_path(&prefix.join("drive_c").join("users").join(user));
        let mut wine = base;
        wine.home = Some(user_dir);
        wine.os_user = Some(user.to_string());
        out.push(wine);
    }
    out
}

fn derive_steam_root(game: &SavesGame, roots: &GameRoots) -> Option<PathBuf> {
    let is_steam = game.runner.eq_ignore_ascii_case("steam") || game.steam_app_id.is_some() || roots.steam_app_id.is_some();
    if !is_steam {
        return None;
    }
    if let Some(ud) = roots.userdata.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(parent) = Path::new(ud).parent().filter(|p| !p.as_os_str().is_empty()) {
            return Some(parent.to_path_buf());
        }
    }
    let install = roots.install.as_deref()?.trim();
    if install.is_empty() {
        return None;
    }
    Path::new(install)
        .ancestors()
        .find(|anc| anc.file_name().is_some_and(|n| n.eq_ignore_ascii_case("steamapps")))
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

fn host_user_name(home: Option<&str>) -> Option<String> {
    for name in ["USERNAME", "USER", "LOGNAME"] {
        if let Some(value) = std::env::var_os(name) {
            let value = value.to_string_lossy().trim().to_string();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    home.and_then(|h| Path::new(h).file_name()).map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty())
}

fn windows_folders(prefix: Option<&Path>, user: Option<&str>, home: Option<&str>) -> WindowsFolders {
    if cfg!(windows) {
        let env_dir = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()).map(|p| slash_path(&p));
        let documents = env_dir("USERPROFILE").map(|p| format!("{p}/Documents")).or_else(|| home.map(|h| format!("{h}/Documents")));
        let public = env_dir("PUBLIC").or_else(|| {
            home.and_then(|h| Path::new(h).parent()).filter(|p| !p.as_os_str().is_empty()).map(|p| slash_path(&p.join("Public")))
        });
        return WindowsFolders {
            app_data: env_dir("APPDATA").or_else(|| home.map(|h| format!("{h}/AppData/Roaming"))),
            local_app_data: env_dir("LOCALAPPDATA").or_else(|| home.map(|h| format!("{h}/AppData/Local"))),
            local_app_data_low: home.map(|h| format!("{h}/AppData/LocalLow")),
            documents,
            public,
            program_data: env_dir("PROGRAMDATA").or_else(|| Some("C:/ProgramData".into())),
            dir: env_dir("WINDIR").or_else(|| env_dir("SystemRoot")).or_else(|| Some("C:/Windows".into())),
        };
    }
    let Some(prefix) = prefix else { return WindowsFolders::default() };
    let user = user.unwrap_or("steamuser");
    let known = wine::known_folders(prefix, user);
    let drive_c = prefix.join("drive_c");
    let folder = |name: &str| known.get(name).map(|p| slash_path(p));
    WindowsFolders {
        app_data: folder("roaming"),
        local_app_data: folder("local"),
        local_app_data_low: folder("locallow"),
        documents: folder("documents"),
        public: Some(slash_path(&drive_c.join("users").join("Public"))),
        program_data: Some(slash_path(&drive_c.join("ProgramData"))),
        dir: Some(slash_path(&drive_c.join("windows"))),
    }
}

fn non_empty(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn slash_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Escapes literal text so it is matched as characters, not wildcards.
fn escape_glob_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '*' | '?' | '[' => {
                out.push('[');
                out.push(ch);
                out.push(']');
            }
            _ => out.push(ch),
        }
    }
    out
}

fn strip_drive_c(path: &str) -> Option<&str> {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].eq_ignore_ascii_case(&b'c') && bytes[1] == b':' {
        let rest = &path[2..];
        return Some(rest.strip_prefix('/').unwrap_or(rest));
    }
    None
}

fn expand_pattern(pattern: &str, env: &Env) -> Option<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() + 64);
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '<' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let close = chars[i..].iter().position(|&c| c == '>')? + i;
        let name: String = chars[i..=close].iter().collect();
        if name == "<storeUserId>" {
            out.push('*');
        } else {
            let value = match name.as_str() {
                "<root>" => env.steam_root.as_deref(),
                "<game>" => env.install_name.as_deref(),
                "<base>" => env.install.as_deref(),
                "<home>" => env.home.as_deref(),
                "<storeGameId>" => env.store_game_id.as_deref(),
                "<osUserName>" => env.os_user.as_deref(),
                "<winAppData>" => env.win_app_data.as_deref(),
                "<winLocalAppData>" => env.win_local_app_data.as_deref(),
                "<winLocalAppDataLow>" => env.win_local_app_data_low.as_deref(),
                "<winDocuments>" => env.win_documents.as_deref(),
                "<winPublic>" => env.win_public.as_deref(),
                "<winProgramData>" => env.win_program_data.as_deref(),
                "<winDir>" => env.win_dir.as_deref(),
                "<xdgData>" => env.xdg_data.as_deref(),
                "<xdgConfig>" => env.xdg_config.as_deref(),
                _ => return None,
            }?;
            out.push_str(&escape_glob_literal(value));
        }
        i = close + 1;
    }
    if out.contains('<') {
        return None;
    }
    if !cfg!(windows) {
        if let (Some(drive_c), Some(rest)) = (env.prefix_drive_c.as_deref(), strip_drive_c(&out).map(str::to_owned)) {
            out = if rest.is_empty() { drive_c.to_string() } else { format!("{drive_c}/{rest}") };
        }
    }
    Some(out)
}

fn parse_expanded(expanded: &str) -> Option<(PathBuf, Vec<NamePattern>)> {
    if cfg!(windows) {
        let bytes = expanded.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let drive = &expanded[..2];
            let rest = expanded[2..].trim_start_matches(['/', '\\']);
            let mut comps = Vec::new();
            for seg in rest.split('/').filter(|s| !s.is_empty() && *s != ".") {
                if seg == ".." {
                    return None;
                }
                comps.push(parse_segment(seg)?);
            }
            if comps.is_empty() {
                return None;
            }
            return Some((PathBuf::from(format!("{drive}/")), comps));
        }
    }
    if !expanded.starts_with('/') {
        return None;
    }
    let mut comps = Vec::new();
    for seg in expanded.trim_start_matches('/').split('/').filter(|s| !s.is_empty() && *s != ".") {
        if seg == ".." {
            return None;
        }
        comps.push(parse_segment(seg)?);
    }
    if comps.is_empty() {
        return None;
    }
    Some((PathBuf::from("/"), comps))
}

fn parse_segment(seg: &str) -> Option<NamePattern> {
    if seg.contains('<') {
        return None;
    }
    Some(NamePattern::parse(seg))
}

fn scan_expanded(expanded: &str, roots: &GameRoots, out: &mut Found) {
    let Some((anchor, comps)) = parse_expanded(expanded) else { return };
    let mut walker = PatternWalker::new(roots, out);
    let mut current = anchor;
    let mut index = 0;
    while index < comps.len() {
        let Some(literal) = comps[index].literal_text() else { break };
        let ci = walker.case_insensitive(&current);
        let Some(path) = resolve_entry(&current, &literal, ci) else { return };
        if index + 1 == comps.len() {
            walker.add_match(&path);
            return;
        }
        if !is_regular_dir(&path) {
            return;
        }
        current = path;
        index += 1;
    }
    if index < comps.len() {
        walker.walk(&current, &comps[index..], 0);
    }
}

fn sorted_entries(dir: &Path) -> Vec<fs::DirEntry> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut entries: Vec<fs::DirEntry> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    entries.truncate(MAX_ENTRIES_PER_DIR);
    entries
}

fn is_regular_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).map(|m| m.file_type().is_dir()).unwrap_or(false)
}

fn resolve_entry(dir: &Path, name: &str, case_insensitive: bool) -> Option<PathBuf> {
    let direct = dir.join(name);
    if let Ok(meta) = fs::symlink_metadata(&direct) {
        let ft = meta.file_type();
        if ft.is_symlink() {
            return None;
        }
        if ft.is_file() || ft.is_dir() {
            return Some(direct);
        }
    }
    if !case_insensitive {
        return None;
    }
    for entry in sorted_entries(dir) {
        if !entry.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_file() || ft.is_dir() {
            return Some(entry.path());
        }
    }
    None
}

struct PatternWalker<'a, 'b> {
    roots: &'a GameRoots,
    out: &'b mut Found,
    prefix: Option<PathBuf>,
    visited: usize,
}

impl<'a, 'b> PatternWalker<'a, 'b> {
    fn new(roots: &'a GameRoots, out: &'b mut Found) -> Self {
        Self { roots, out, prefix: roots.prefix.as_deref().and_then(non_empty).map(PathBuf::from), visited: 0 }
    }

    fn case_insensitive(&self, dir: &Path) -> bool {
        cfg!(windows) || self.prefix.as_deref().is_some_and(|prefix| dir.starts_with(prefix))
    }

    fn budget_left(&self) -> bool {
        self.visited < MAX_MANIFEST_VISITED_DIRS && self.out.len() < MAX_FOUND_FILES
    }

    fn add_match(&mut self, path: &Path) {
        let Ok(meta) = fs::symlink_metadata(path) else { return };
        let ft = meta.file_type();
        if ft.is_symlink() {
            return;
        }
        let Some((root, rel)) = map_host_path(path, self.roots) else { return };
        // Paths outside the game's roots cannot be restored safely, so the
        // manifest scan keeps only files inside them.
        if root == "absolute" {
            return;
        }
        if ft.is_dir() {
            if rel.is_empty() && root == "home" {
                return;
            }
            walk_dir(&root, path, &rel, self.out, SaveSource::Manifest);
        } else if ft.is_file() {
            if rel.is_empty() {
                return;
            }
            insert_found(self.out, &root, &rel, path.to_path_buf(), SaveSource::Manifest);
        }
    }

    fn walk(&mut self, dir: &Path, comps: &[NamePattern], star_depth: usize) {
        if !self.budget_left() {
            return;
        }
        self.visited += 1;
        let Some((first, rest)) = comps.split_first() else { return };
        let ci = self.case_insensitive(dir);
        if first.is_any_dirs() {
            if rest.is_empty() {
                self.add_match(dir);
                return;
            }
            self.walk(dir, rest, star_depth);
            if star_depth >= MAX_STAR_DEPTH {
                return;
            }
            for entry in sorted_entries(dir) {
                if !self.budget_left() {
                    return;
                }
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_symlink() || !ft.is_dir() {
                    continue;
                }
                self.walk(&entry.path(), comps, star_depth + 1);
            }
            return;
        }
        if rest.is_empty() {
            for entry in sorted_entries(dir) {
                if !self.budget_left() {
                    return;
                }
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_symlink() || (!ft.is_file() && !ft.is_dir()) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if first.matches(&name, ci) {
                    self.add_match(&entry.path());
                }
            }
            return;
        }
        for entry in sorted_entries(dir) {
            if !self.budget_left() {
                return;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if first.matches(&name, ci) {
                self.walk(&entry.path(), rest, 0);
            }
        }
    }
}

fn parse_registry_key(raw: &str, store_game_id: Option<&str>) -> Result<ManifestRegistryKey, String> {
    let mut path = raw.trim().replace('\\', "/");
    if path.contains("<storeGameId>") {
        let Some(id) = store_game_id else { return Err("cannot resolve <storeGameId> for this game".into()) };
        path = path.replace("<storeGameId>", id);
    }
    if path.contains('<') || path.contains('>') {
        return Err("contains an unsupported placeholder".into());
    }
    if path.chars().any(|c| matches!(c, '*' | '?' | '[' | ']')) {
        return Err("contains wildcard characters".into());
    }
    let (hive_part, rest) = path.split_once('/').ok_or_else(|| "missing a registry hive".to_string())?;
    let hive = RegistryHive::parse(hive_part).ok_or_else(|| format!("unknown registry hive '{hive_part}'"))?;
    let normalized = normalize_key_path(rest).ok_or_else(|| "invalid registry key path".to_string())?;
    Ok(ManifestRegistryKey { hive, path: normalized })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FileConstraint, FileEntry, RegistryEntry};
    use std::collections::BTreeMap;

    fn manifest_with(title: &str, files: &[&str], registry: &[&str]) -> Manifest {
        let mut file_map = BTreeMap::new();
        for path in files {
            file_map.insert((*path).to_string(), FileEntry::default());
        }
        let mut registry_map = BTreeMap::new();
        for path in registry {
            registry_map.insert((*path).to_string(), RegistryEntry::default());
        }
        let entry = GameEntry { files: file_map, registry: registry_map, ..Default::default() };
        Manifest::new(BTreeMap::from([(title.to_string(), entry)]))
    }

    fn game() -> SavesGame {
        SavesGame { app_name: "game".into(), title: "Test Game".into(), runner: "sideload".into(), steam_app_id: None }
    }

    fn home_roots(home: &Path) -> GameRoots {
        GameRoots { home: home.to_string_lossy().into_owned(), ..Default::default() }
    }

    fn write(path: &Path, body: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, body).unwrap();
    }

    fn scan(manifest: &Manifest, game: &SavesGame, roots: &GameRoots) -> Found {
        let mut out = Found::new();
        scan_manifest(manifest, game, roots, &mut out);
        out
    }

    fn rels<'a>(out: &'a Found, root: &str) -> Vec<&'a str> {
        out.iter().filter(|((kind, _), _)| kind == root).map(|((_, rel), _)| rel.as_str()).collect()
    }

    #[test]
    fn scans_home_patterns_wildcards_and_full_trees() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        write(&home.join(".config/MyGame/saves/slot1.sav"), b"1");
        write(&home.join(".config/MyGame/saves/slot2.dat"), b"2");
        write(&home.join(".config/MyGame/saves/[hd]/save.sav"), b"3");
        write(&home.join(".config/MyGame/root.sav"), b"4");
        write(&home.join(".config/MyGame/x/y/deep.sav"), b"5");
        let roots = home_roots(&home);
        let g = game();

        let m = manifest_with("Test Game", &["<home>/.config/MyGame/saves/*.sav"], &[]);
        let out = scan(&m, &g, &roots);
        assert_eq!(rels(&out, "home"), vec![".config/MyGame/saves/slot1.sav"]);
        assert!(out.values().all(|(_, source)| *source == SaveSource::Manifest));

        let m = manifest_with("Test Game", &["<home>/.config/MyGame/saves/slot?.dat"], &[]);
        let out = scan(&m, &g, &roots);
        assert_eq!(rels(&out, "home"), vec![".config/MyGame/saves/slot2.dat"]);

        let m = manifest_with("Test Game", &["<home>/.config/MyGame/**/*.sav"], &[]);
        let out = scan(&m, &g, &roots);
        let found = rels(&out, "home");
        assert!(found.contains(&".config/MyGame/root.sav"), "{found:?}");
        assert!(found.contains(&".config/MyGame/x/y/deep.sav"), "{found:?}");
        assert!(found.contains(&".config/MyGame/saves/slot1.sav"), "{found:?}");

        let m = manifest_with("Test Game", &["<home>/.config/MyGame"], &[]);
        let out = scan(&m, &g, &roots);
        let found = rels(&out, "home");
        assert!(found.contains(&".config/MyGame/x/y/deep.sav"), "{found:?}");
        assert!(found.contains(&".config/MyGame/saves/slot2.dat"), "{found:?}");
    }

    #[test]
    fn placeholder_values_match_literally_and_unknown_placeholders_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        // `*` is not a valid Windows file name; `[` and `]` still verify
        // literal matching there.
        let folder = if cfg!(windows) { "Steam Library/Game [HD]" } else { "Steam Library/Game [HD]*" };
        let install = dir.path().join(folder);
        write(&install.join("save.sav"), b"save");
        let roots = GameRoots {
            home: home.to_string_lossy().into_owned(),
            install: Some(install.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let m = manifest_with("Test Game", &["<base>/save.sav", "<unknown>/save.sav"], &[]);
        let out = scan(&m, &game(), &roots);
        assert_eq!(rels(&out, "install"), vec!["save.sav"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn windows_placeholders_resolve_in_the_wine_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let prefix = dir.path().join("prefix");
        let user = prefix.join("drive_c/users/steamuser");
        write(&user.join("AppData/LocalLow/Game/save.dat"), b"save");
        write(&user.join("Documents/Game/save2.dat"), b"save");
        fs::create_dir_all(prefix.join("drive_c/ProgramData/Game")).unwrap();
        write(&prefix.join("drive_c/ProgramData/Game/save3.dat"), b"save");
        let roots = GameRoots {
            home: home.to_string_lossy().into_owned(),
            prefix: Some(prefix.to_string_lossy().into_owned()),
            windows_game: true,
            ..Default::default()
        };
        let m = manifest_with(
            "Test Game",
            &["<winLocalAppDataLow>/Game/save.dat", "<home>/Documents/Game/save2.dat", "<winProgramData>/Game/save3.dat"],
            &[],
        );
        let out = scan(&m, &game(), &roots);
        let found = rels(&out, "prefix");
        assert!(found.contains(&"drive_c/users/steamuser/AppData/LocalLow/Game/save.dat"), "{found:?}");
        assert!(found.contains(&"drive_c/users/steamuser/Documents/Game/save2.dat"), "{found:?}");
        assert!(found.contains(&"drive_c/ProgramData/Game/save3.dat"), "{found:?}");
    }

    #[test]
    fn store_user_id_is_a_one_folder_wildcard() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        write(&home.join(".config/MyGame/users/alice/save.dat"), b"save");
        let roots = home_roots(&home);
        let m = manifest_with("Test Game", &["<home>/.config/MyGame/users/*<storeUserId>*/save.dat"], &[]);
        let out = scan(&m, &game(), &roots);
        assert_eq!(rels(&out, "home"), vec![".config/MyGame/users/alice/save.dat"]);
    }

    #[test]
    fn steam_root_and_store_game_id_expand() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let steam = dir.path().join("steam");
        write(&steam.join("userdata/12345/4242/remote/save.dat"), b"save");
        let roots = GameRoots {
            home: home.to_string_lossy().into_owned(),
            userdata: Some(steam.join("userdata").to_string_lossy().into_owned()),
            steam_app_id: Some("4242".into()),
            ..Default::default()
        };
        let g = SavesGame { app_name: "g".into(), title: "Test Game".into(), runner: "steam".into(), steam_app_id: Some("4242".into()) };
        let m = manifest_with("Test Game", &["<root>/userdata/<storeUserId>/<storeGameId>/remote/save.dat"], &[]);
        let out = scan(&m, &g, &roots);
        assert_eq!(rels(&out, "userdata"), vec!["12345/4242/remote/save.dat"]);

        let gog = SavesGame { app_name: "g".into(), title: "Test Game".into(), runner: "gog".into(), steam_app_id: None };
        let gog_roots = GameRoots { steam_app_id: None, ..roots.clone() };
        let out = scan(&m, &gog, &gog_roots);
        assert!(out.is_empty(), "a non-Steam game cannot resolve <root> or <storeGameId>");
    }

    #[test]
    fn when_constraints_do_not_filter_entries() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        write(&home.join(".config/MyGame/save.dat"), b"save");
        let roots = home_roots(&home);
        let mut files = BTreeMap::new();
        files.insert(
            "<home>/.config/MyGame/save.dat".to_string(),
            FileEntry { tags: Vec::new(), when: vec![FileConstraint { os: Some("mac".into()), store: Some("gog".into()) }] },
        );
        let manifest = Manifest::new(BTreeMap::from([("Test Game".to_string(), GameEntry { files, ..Default::default() })]));
        let out = scan(&manifest, &game(), &roots);
        assert_eq!(rels(&out, "home"), vec![".config/MyGame/save.dat"]);
    }

    #[test]
    fn registry_keys_are_normalized_and_unsupported_entries_are_reported() {
        let m = manifest_with(
            "Test Game",
            &[],
            &[
                "HKEY_CURRENT_USER/Software/Game",
                "HKEY_LOCAL_MACHINE/SOFTWARE/Wow6432Node/Game/Save",
                "HKEY_CURRENT_USER/Software/Game/Save*",
                "HKEY_CURRENT_USER/Software/Game/<storeUserId>",
                "HKEY_CURRENT_USER/Software/Game/<storeGameId>",
            ],
        );
        let (keys, warnings) = registry_keys(&m, &game(), Some("4242"));
        assert_eq!(
            keys,
            vec![
                ManifestRegistryKey { hive: RegistryHive::CurrentUser, path: r"Software\Game".into() },
                ManifestRegistryKey { hive: RegistryHive::CurrentUser, path: r"Software\Game\4242".into() },
                ManifestRegistryKey { hive: RegistryHive::LocalMachine, path: r"SOFTWARE\Wow6432Node\Game\Save".into() },
            ]
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("wildcard")), "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("placeholder")), "{warnings:?}");
    }

    const REAL_SAMPLE: &str = include_str!("../../../tests/fixtures/ludusavi_manifest_sample.yaml");

    #[test]
    fn scans_files_and_registry_from_real_manifest_entries() {
        let manifest = crate::resolver::manifest::parse_manifest(REAL_SAMPLE).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        write(&home.join("Library/Application Support/Celeste/Saves/slot1.celeste"), b"1");
        write(&home.join(".config/unity3d/Roman Uhlig/12 orbits/Save.dat"), b"2");
        write(&home.join(".config/StardewValley/Saves/farm/save"), b"3");
        write(&home.join(".config/StardewValley/default_options"), b"4");
        write(&home.join("AppData/LocalLow/La Cosa Entertainment/KLAUS/player1/slot.sav"), b"5");
        let roots = home_roots(&home);

        let celeste = scan(&manifest, &SavesGame { title: "Celeste".into(), ..game() }, &roots);
        assert_eq!(rels(&celeste, "home"), vec!["Library/Application Support/Celeste/Saves/slot1.celeste"]);
        assert!(celeste.values().all(|(_, source)| *source == SaveSource::Manifest));

        let orbits = scan(&manifest, &SavesGame { title: "12 Orbits".into(), ..game() }, &roots);
        assert_eq!(rels(&orbits, "home"), vec![".config/unity3d/Roman Uhlig/12 orbits/Save.dat"]);

        let stardew = scan(&manifest, &SavesGame { title: "Stardew Valley".into(), ..game() }, &roots);
        assert_eq!(rels(&stardew, "home"), vec![".config/StardewValley/Saves/farm/save"]);

        let klaus = scan(&manifest, &SavesGame { title: "Klaus".into(), ..game() }, &roots);
        assert_eq!(rels(&klaus, "home"), vec!["AppData/LocalLow/La Cosa Entertainment/KLAUS/player1/slot.sav"]);

        let orbits_game = SavesGame { title: "12 Orbits".into(), ..game() };
        let (keys, warnings) = registry_keys(&manifest, &orbits_game, None);
        assert_eq!(keys, vec![ManifestRegistryKey { hive: RegistryHive::CurrentUser, path: r"Software\Roman Uhlig\12 orbits".into() }]);
        assert!(warnings.is_empty(), "{warnings:?}");

        let hollow_game = SavesGame { title: "Hollow Knight".into(), ..game() };
        let (keys, warnings) = registry_keys(&manifest, &hollow_game, None);
        assert!(keys.is_empty(), "a config-only registry key is skipped: {keys:?}");
        assert!(warnings.is_empty(), "{warnings:?}");
    }
}
