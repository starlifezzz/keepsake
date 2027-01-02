//! Game library folders: scan user-added directories (and Wine prefixes) for
//! installed games, read installed programs from registry uninstall keys
//! (the Windows registry on Windows, each prefix's registry files in Wine
//! prefixes), match them against the manifest and merge them into the manual
//! game list.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
#[cfg(windows)]
use keepsake_saves::engine::registry::RegistryValue;
use keepsake_saves::engine::registry::{RegistryBackend, RegistryData, RegistryHive, RegistryKey, WineRegistry};
use keepsake_saves::engine::roots::{expand_home, paths_same};
use keepsake_saves::model::manifest::normalize_title;
use keepsake_saves::model::{GameRef, Manifest};
use keepsake_saves::util::fs::write_atomic;
use serde::{Deserialize, Serialize};

use crate::library::{self, ManualGame};
use crate::paths::HostEnv;
use crate::steam;

/// `libraries.json` inside the host's data folder.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LibrariesFile {
    #[serde(default)]
    roots: Vec<String>,
}

/// The Uninstall keys where Windows stores installed programs.
const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
const WOW6432_UNINSTALL_KEY: &str = "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall";

/// One installed program read from registry uninstall keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryProgram {
    pub display_name: String,
    pub install_location: String,
}

/// One installed game found in a library folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredGame {
    /// Manifest title when matched, else the folder name.
    pub title: String,
    pub folder_name: String,
    pub install_path: String,
    pub executable: Option<String>,
    /// `"windows"` | `"linux"` | `None`.
    pub platform: Option<String>,
    pub wine_prefix: Option<String>,
    /// The matched manifest title, when there is one.
    pub manifest_title: Option<String>,
}

/// `libraries.json` inside the host's data folder.
pub fn libraries_path(env: &HostEnv) -> PathBuf {
    env.data_root.join("libraries.json")
}

/// Reads the configured game library folders. A missing file is an empty
/// list; invalid JSON or a read failure is an error and the file is left
/// untouched.
pub fn load_roots(env: &HostEnv) -> Result<Vec<String>> {
    let path = libraries_path(env);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let file: LibrariesFile = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(file.roots)
}

/// Trims, expands `~`, requires every folder to exist and drops duplicates,
/// then writes `libraries.json` atomically. Returns the stored folders.
pub fn save_roots(env: &HostEnv, roots: &[String]) -> Result<Vec<String>> {
    let home = env.home.to_string_lossy().into_owned();
    let mut out: Vec<String> = Vec::new();
    for raw in roots {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let expanded = expand_home(trimmed, &home).unwrap_or_else(|| trimmed.to_string());
        let path = PathBuf::from(&expanded);
        if !path.is_dir() {
            bail!("library folder does not exist: {expanded}");
        }
        if out.iter().any(|existing| paths_same(Path::new(existing), &path)) {
            continue;
        }
        out.push(expanded);
    }
    let file = LibrariesFile { roots: out.clone() };
    let bytes = serde_json::to_vec_pretty(&file).context("encoding library folders")?;
    let path = libraries_path(env);
    write_atomic(&path, &bytes).with_context(|| format!("writing {}", path.display()))?;
    Ok(out)
}

struct Candidate {
    folder: PathBuf,
    wine_prefix: Option<PathBuf>,
}

/// Folder names that are not game install folders themselves.
const SKIP_DIRS: &[&str] = &["steamapps", "compatdata", "drive_c", "steam", "lost+found", "$recycle.bin", "system volume information"];

/// Standard executable names that are installers/helpers, not the game.
const EXE_SKIP_PREFIXES: &[&str] =
    &["unins", "uninstall", "vcredist", "dxsetup", "dxwebsetup", "oalinst", "dotnet", "physx", "setup", "crashhandler", "crashreport"];

/// Directories inside a Wine prefix's `drive_c` that hold installed games.
const PREFIX_GAME_DIRS: &[&str] = &["games", "program files", "program files (x86)", "gog games"];

fn skip_dir_name(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_lowercase();
    SKIP_DIRS.contains(&lower.as_str())
}

fn child_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    out.sort();
    out
}

/// Child folders of `dir` treated as games. A child that is itself a Wine
/// prefix (has `drive_c`) is scanned through [`collect_prefix_games`] at the
/// top level only.
fn collect_game_dirs(dir: &Path, wine_prefix: Option<&Path>, depth: u8, out: &mut Vec<Candidate>) {
    for folder in child_dirs(dir) {
        let Some(name) = folder.file_name().and_then(|name| name.to_str()) else { continue };
        if skip_dir_name(name) {
            continue;
        }
        if folder.join("drive_c").is_dir() {
            if depth == 0 {
                collect_prefix_games(&folder, out);
            }
            continue;
        }
        out.push(Candidate { folder, wine_prefix: wine_prefix.map(Path::to_path_buf) });
    }
}

/// Game folders in the common install locations inside a Wine prefix:
/// `drive_c/<Games|Program Files|...>/<game>` and `drive_c/users/<user>/Games/<game>`.
fn collect_prefix_games(prefix: &Path, out: &mut Vec<Candidate>) {
    let drive_c = prefix.join("drive_c");
    for dir in child_dirs(&drive_c) {
        let Some(name) = dir.file_name().and_then(|name| name.to_str()) else { continue };
        let lower = name.to_lowercase();
        if PREFIX_GAME_DIRS.contains(&lower.as_str()) {
            collect_game_dirs(&dir, Some(prefix), 1, out);
        } else if lower == "users" {
            for user in child_dirs(&dir) {
                for sub in child_dirs(&user) {
                    let Some(sub_name) = sub.file_name().and_then(|name| name.to_str()) else { continue };
                    if sub_name.eq_ignore_ascii_case("games") {
                        collect_game_dirs(&sub, Some(prefix), 1, out);
                    }
                }
            }
        }
    }
}

fn candidate_dirs(roots: &[String]) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    for root in roots {
        let root_path = PathBuf::from(root);
        if !root_path.is_dir() {
            continue;
        }
        let mut found = Vec::new();
        if root_path.join("drive_c").is_dir() {
            collect_prefix_games(&root_path, &mut found);
        } else {
            collect_game_dirs(&root_path, None, 0, &mut found);
        }
        for candidate in found {
            if seen.iter().any(|existing| paths_same(existing, &candidate.folder)) {
                continue;
            }
            seen.push(candidate.folder.clone());
            out.push(candidate);
        }
    }
    out
}

fn stem_matches_folder(stem: &str, folder: &str) -> bool {
    let a = normalize_title(stem);
    let b = normalize_title(folder);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || b.contains(&a) || a.contains(&b)
}

fn noisy_executable(stem: &str) -> bool {
    let lower = stem.to_lowercase();
    EXE_SKIP_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

fn is_shared_library(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.ends_with(".so") || lower.contains(".so.") || lower.ends_with(".dll") || lower.ends_with(".dylib")
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(_path: &Path) -> bool {
    false
}

/// Finds the most likely game executable at the top of `folder`: a `.exe`
/// for Windows games, else an executable file (Linux). Entries whose name
/// matches the folder are preferred; installers and helpers are skipped.
pub(crate) fn find_executable(folder: &Path, folder_name: &str) -> Option<(PathBuf, &'static str)> {
    let entries = fs::read_dir(folder).ok()?;
    let mut windows: Vec<(u8, String, PathBuf)> = Vec::new();
    let mut native: Vec<(u8, String, PathBuf)> = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        let lower = name.to_lowercase();
        if lower.ends_with(".exe") {
            let stem = &name[..name.len() - 4];
            if noisy_executable(stem) {
                continue;
            }
            let rank = if stem_matches_folder(stem, folder_name) { 0 } else { 1 };
            windows.push((rank, lower, path));
        } else if !is_shared_library(name) && is_executable_file(&path) {
            let rank = if stem_matches_folder(name, folder_name) { 0 } else { 1 };
            native.push((rank, lower, path));
        }
    }
    windows.sort();
    if let Some((_, _, path)) = windows.into_iter().next() {
        return Some((path, "windows"));
    }
    native.sort();
    if let Some((_, _, path)) = native.into_iter().next() {
        return Some((path, "linux"));
    }
    None
}

struct TitleIndex {
    titles: Vec<(String, String)>,
}

impl TitleIndex {
    fn build(manifest: &Manifest) -> Self {
        let mut titles: Vec<(String, String)> = manifest
            .entries()
            .filter_map(|(title, _)| {
                let normalized = normalize_title(title);
                (!normalized.is_empty()).then(|| (normalized, title.to_string()))
            })
            .collect();
        titles.sort();
        titles.dedup_by(|a, b| a.0 == b.0);
        Self { titles }
    }

    fn exact(&self, normalized: &str) -> Option<&str> {
        self.titles.binary_search_by(|(norm, _)| norm.as_str().cmp(normalized)).ok().map(|index| self.titles[index].1.as_str())
    }

    /// Best multi-word title that the folder name starts with (for example
    /// the folder `The Witcher 3 Wild Hunt` for the title `The Witcher 3`).
    /// Single-word titles and folders that only extend a longer title stay
    /// unmatched here. Only names of at least 4 characters participate.
    fn fuzzy(&self, raw: &str) -> Option<&str> {
        let normalized = normalize_title(raw);
        if normalized.len() < 4 {
            return None;
        }
        let folder_tokens = title_tokens(raw);
        if folder_tokens.is_empty() {
            return None;
        }
        let mut best: Option<(u32, &str)> = None;
        for (title_norm, title) in &self.titles {
            if title_norm.len() < 4 {
                continue;
            }
            let title_tokens = title_tokens(title);
            if title_tokens.len() < 2 || folder_tokens.len() <= title_tokens.len() || !folder_tokens.starts_with(&title_tokens) {
                continue;
            }
            let score = 2000 + title_norm.len() as u32;
            let better = match best {
                None => true,
                Some((best_score, best_title)) => score > best_score || (score == best_score && title.as_str() > best_title),
            };
            if better {
                best = Some((score, title.as_str()));
            }
        }
        best.map(|(_, title)| title)
    }
}

/// Lowercase words of `text` without articles.
fn title_tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|token| !token.is_empty() && !matches!(token.as_str(), "the" | "a" | "an"))
        .collect()
}

fn strip_brackets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    for ch in text.chars() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn is_version_or_edition(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if matches!(lower.as_str(), "gog" | "steam" | "repack" | "fitgirl" | "codex" | "skidrow" | "tenoke" | "kaos") {
        return true;
    }
    let body = lower.strip_prefix('v').unwrap_or(&lower);
    if body.is_empty() || !body.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    if !body.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return false;
    }
    lower.starts_with('v') || body.contains('.')
}

/// Folder name variants to try after the raw name: brackets removed, then
/// trailing version/edition tokens stripped (for example `My Game v1.2`).
fn folder_variants(folder_name: &str) -> Vec<String> {
    let mut variants = vec![folder_name.trim().to_string()];
    let stripped = strip_brackets(folder_name);
    if !stripped.is_empty() && stripped != variants[0] {
        variants.push(stripped);
    }
    while let Some(current) = variants.last().cloned() {
        let trimmed = current.trim_end_matches([' ', '-', '_', '.']);
        let Some((head, tail)) = trimmed.rsplit_once([' ', '-', '_']) else { break };
        if !is_version_or_edition(tail) {
            break;
        }
        let head = head.trim();
        if head.is_empty() || variants.iter().any(|variant| variant == head) {
            break;
        }
        variants.push(head.to_string());
    }
    variants
}

fn match_title(index: Option<&TitleIndex>, manifest: Option<&Manifest>, folder_name: &str) -> Option<String> {
    if let Some(manifest) = manifest {
        if let Some((title, _)) = manifest.find(&GameRef::new(folder_name, folder_name)) {
            return Some(title.to_string());
        }
    }
    let index = index?;
    for variant in folder_variants(folder_name) {
        let normalized = normalize_title(&variant);
        if normalized.len() < 3 {
            continue;
        }
        if let Some(title) = index.exact(&normalized).or_else(|| index.fuzzy(&variant)) {
            if let Some(manifest) = manifest {
                if let Some((resolved, _)) = manifest.find(&GameRef::new(title, title)) {
                    return Some(resolved.to_string());
                }
            }
            return Some(title.to_string());
        }
    }
    None
}

/// Expands `%NAME%` placeholders with `lookup`; unknown names stay as-is.
fn expand_env_vars(value: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match lookup(name) {
                    Some(replacement) => out.push_str(&replacement),
                    None => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(windows)]
fn system_env(name: &str) -> Option<String> {
    std::env::var(name).ok().or_else(|| std::env::vars().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value))
}

fn key_string(key: &RegistryKey, name: &str) -> Option<String> {
    key.values.iter().find(|value| value.name.eq_ignore_ascii_case(name)).and_then(|value| match &value.data {
        RegistryData::Sz(text) | RegistryData::ExpandSz(text) => Some(text.clone()),
        _ => None,
    })
}

fn key_dword(key: &RegistryKey, name: &str) -> Option<u32> {
    key.values.iter().find(|value| value.name.eq_ignore_ascii_case(name)).and_then(|value| match &value.data {
        RegistryData::Dword(number) => Some(*number),
        _ => None,
    })
}

fn key_has(key: &RegistryKey, name: &str) -> bool {
    key.values.iter().any(|value| value.name.eq_ignore_ascii_case(name))
}

/// Whether `path` is an immediate child key of `root` (single normalized
/// back slashes, case-insensitive).
fn is_direct_child(path: &str, root: &str) -> bool {
    path.len() > root.len() + 1
        && path.as_bytes()[..root.len()].eq_ignore_ascii_case(root.as_bytes())
        && path.as_bytes()[root.len()] == b'\\'
        && !path[root.len() + 1..].contains('\\')
}

/// The folder holding the program named by an `UninstallString`: quoted
/// paths and plain paths are accepted, `msiexec` entries are ignored.
fn uninstall_location(raw: &str, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    let expanded = expand_env_vars(raw.trim(), lookup);
    let trimmed = expanded.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_part = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    };
    let file_name = path_part.rsplit(['\\', '/']).next().unwrap_or("");
    if file_name.eq_ignore_ascii_case("msiexec.exe") || file_name.eq_ignore_ascii_case("msiexec") {
        return None;
    }
    let trimmed_path = path_part.trim_end_matches(['\\', '/']);
    let (parent, _) = trimmed_path.rsplit_once(['\\', '/'])?;
    let parent = parent.trim();
    if parent.is_empty() || parent.ends_with(':') {
        return None;
    }
    Some(parent.to_string())
}

/// Programs directly under an Uninstall key: entries with a display name and
/// an install folder, skipping components and updates.
fn programs_from_uninstall(root: &str, keys: &[RegistryKey], lookup: impl Fn(&str) -> Option<String> + Copy) -> Vec<RegistryProgram> {
    let mut out = Vec::new();
    for key in keys {
        if !is_direct_child(&key.path, root) {
            continue;
        }
        if key_dword(key, "SystemComponent") == Some(1) || key_has(key, "ParentKeyName") || key_has(key, "ParentDisplayName") {
            continue;
        }
        let Some(display_name) = key_string(key, "DisplayName")
            .map(|name| expand_env_vars(name.trim(), lookup).trim().to_string())
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let location = key_string(key, "InstallLocation")
            .map(|value| expand_env_vars(value.trim(), lookup).trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| key_string(key, "UninstallString").and_then(|value| uninstall_location(&value, lookup)));
        let Some(install_location) = location else { continue };
        out.push(RegistryProgram { display_name, install_location });
    }
    out
}

/// Maps a Windows path from a prefix's registry (`C:\Games\My Game`) to the
/// folder inside the prefix (`<prefix>/drive_c/Games/My Game`).
fn wine_install_path(prefix: &Path, location: &str) -> Option<PathBuf> {
    let trimmed = location.trim();
    let mut chars = trimmed.chars();
    let drive = chars.next()?;
    if !drive.is_ascii_alphabetic() || chars.next()? != ':' {
        return None;
    }
    let rest = trimmed[2..].trim_start_matches(['\\', '/']);
    if rest.is_empty() {
        return None;
    }
    let mut path = prefix.join(format!("drive_{}", drive.to_ascii_lowercase()));
    for part in rest.split(['\\', '/']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

/// Wine prefixes named by the configured folders: a folder holding `drive_c`,
/// or a folder whose immediate children hold `drive_c`.
fn prefix_dirs(roots: &[String]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let push = |path: PathBuf, out: &mut Vec<PathBuf>| {
        if !out.iter().any(|existing| paths_same(existing, &path)) {
            out.push(path);
        }
    };
    for root in roots {
        let root_path = PathBuf::from(root);
        if !root_path.is_dir() {
            continue;
        }
        if root_path.join("drive_c").is_dir() {
            push(root_path, &mut out);
            continue;
        }
        for folder in child_dirs(&root_path) {
            let Some(name) = folder.file_name().and_then(|name| name.to_str()) else { continue };
            if skip_dir_name(name) {
                continue;
            }
            if folder.join("drive_c").is_dir() {
                push(folder, &mut out);
            }
        }
    }
    out
}

/// Turns a registry entry into a discovered game when its display name or
/// folder name matches a manifest title.
fn registry_program_candidate(
    program: &RegistryProgram,
    folder: &Path,
    wine_prefix: Option<&Path>,
    manifest: &Manifest,
    index: Option<&TitleIndex>,
) -> Option<DiscoveredGame> {
    let folder_name = folder.file_name().and_then(|name| name.to_str())?.to_string();
    let manifest_title =
        match_title(index, Some(manifest), &program.display_name).or_else(|| match_title(index, Some(manifest), &folder_name))?;
    let executable = find_executable(folder, &folder_name);
    let (executable, platform) = match executable {
        Some((path, platform)) => (Some(path.to_string_lossy().into_owned()), platform.to_string()),
        None => (None, "windows".to_string()),
    };
    Some(DiscoveredGame {
        title: manifest_title.clone(),
        folder_name,
        install_path: folder.to_string_lossy().into_owned(),
        executable,
        platform: Some(platform),
        wine_prefix: wine_prefix.map(|path| path.to_string_lossy().into_owned()),
        manifest_title: Some(manifest_title),
    })
}

/// Games registered in the uninstall registry of configured Wine prefixes.
fn wine_registry_candidates(roots: &[String], manifest: Option<&Manifest>, index: Option<&TitleIndex>) -> Vec<DiscoveredGame> {
    let Some(manifest) = manifest else { return Vec::new() };
    let sources = [
        (RegistryHive::LocalMachine, UNINSTALL_KEY),
        (RegistryHive::LocalMachine, WOW6432_UNINSTALL_KEY),
        (RegistryHive::CurrentUser, UNINSTALL_KEY),
    ];
    let mut out = Vec::new();
    for prefix in prefix_dirs(roots) {
        let registry = WineRegistry::new(&prefix);
        for (hive, root) in sources {
            let Ok(Some(keys)) = registry.read_key(hive, root) else { continue };
            // Prefix registries may contain `%ProgramFiles%` placeholders that
            // belong to the prefix, not to this machine; leave them unexpanded
            // and skip entries whose folder does not exist.
            for program in programs_from_uninstall(root, &keys, |_| None) {
                let Some(folder) = wine_install_path(&prefix, &program.install_location) else { continue };
                if !folder.is_dir() {
                    continue;
                }
                if let Some(candidate) = registry_program_candidate(&program, &folder, Some(&prefix), manifest, index) {
                    out.push(candidate);
                }
            }
        }
    }
    out
}

/// Games registered in the system registry of the running Windows machine.
#[cfg(windows)]
fn system_registry_programs() -> Vec<RegistryProgram> {
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
        KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_DWORD, REG_EXPAND_SZ, REG_SZ,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn open_key(root: HKEY, subkey: &str, view: u32) -> Option<HKEY> {
        let name = wide(subkey);
        let mut opened: HKEY = std::ptr::null_mut();
        let status = RegOpenKeyExW(root, name.as_ptr(), 0, KEY_READ | view, &mut opened);
        (status == ERROR_SUCCESS && !opened.is_null()).then_some(opened)
    }

    unsafe fn subkey_names(key: HKEY) -> Vec<String> {
        let mut names = Vec::new();
        let mut index = 0u32;
        loop {
            let mut buffer = [0u16; 256];
            let mut length = buffer.len() as u32;
            let status = RegEnumKeyExW(
                key,
                index,
                buffer.as_mut_ptr(),
                &mut length,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if status != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buffer[..length as usize]));
            index += 1;
        }
        names
    }

    unsafe fn query_string(key: HKEY, name: &str) -> Option<String> {
        let name = wide(name);
        let mut kind = 0u32;
        let mut size = 0u32;
        let status = RegQueryValueExW(key, name.as_ptr(), std::ptr::null(), &mut kind, std::ptr::null_mut(), &mut size);
        if status != ERROR_SUCCESS || (kind != REG_SZ && kind != REG_EXPAND_SZ) || size == 0 {
            return None;
        }
        let mut buffer: Vec<u16> = vec![0; (size as usize).div_ceil(2)];
        let mut size = (buffer.len() * 2) as u32;
        let status = RegQueryValueExW(key, name.as_ptr(), std::ptr::null(), &mut kind, buffer.as_mut_ptr().cast::<u8>(), &mut size);
        if status != ERROR_SUCCESS {
            return None;
        }
        let units = (size as usize / 2).min(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..units]);
        Some(text.trim_end_matches('\0').to_string())
    }

    unsafe fn query_dword(key: HKEY, name: &str) -> Option<u32> {
        let name = wide(name);
        let mut kind = 0u32;
        let mut data = 0u32;
        let mut size = 4u32;
        let status = RegQueryValueExW(key, name.as_ptr(), std::ptr::null(), &mut kind, (&mut data as *mut u32).cast::<u8>(), &mut size);
        (status == ERROR_SUCCESS && kind == REG_DWORD && size == 4).then_some(data)
    }

    unsafe fn read_uninstall(root: HKEY, view: u32) -> Vec<RegistryProgram> {
        let Some(uninstall) = open_key(root, UNINSTALL_KEY, view) else { return Vec::new() };
        let mut keys: Vec<RegistryKey> = Vec::new();
        for name in subkey_names(uninstall) {
            let Some(child) = open_key(uninstall, &name, view) else { continue };
            let mut values: Vec<RegistryValue> = Vec::new();
            for value_name in ["DisplayName", "InstallLocation", "UninstallString", "ParentKeyName", "ParentDisplayName"] {
                if let Some(text) = query_string(child, value_name) {
                    values.push(RegistryValue { name: value_name.to_string(), data: RegistryData::Sz(text) });
                }
            }
            if let Some(number) = query_dword(child, "SystemComponent") {
                values.push(RegistryValue { name: "SystemComponent".to_string(), data: RegistryData::Dword(number) });
            }
            let _ = RegCloseKey(child);
            keys.push(RegistryKey { path: format!("{UNINSTALL_KEY}\\{name}"), values });
        }
        let _ = RegCloseKey(uninstall);
        programs_from_uninstall(UNINSTALL_KEY, &keys, system_env)
    }

    let mut out = Vec::new();
    unsafe {
        out.extend(read_uninstall(HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY));
        out.extend(read_uninstall(HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY));
        out.extend(read_uninstall(HKEY_CURRENT_USER, 0));
    }
    out
}

#[cfg(not(windows))]
fn system_registry_programs() -> Vec<RegistryProgram> {
    Vec::new()
}

fn system_registry_candidates(
    programs: Vec<RegistryProgram>,
    manifest: Option<&Manifest>,
    index: Option<&TitleIndex>,
) -> Vec<DiscoveredGame> {
    let Some(manifest) = manifest else { return Vec::new() };
    let mut out = Vec::new();
    for program in programs {
        let folder = PathBuf::from(program.install_location.trim());
        if !folder.is_dir() {
            continue;
        }
        if let Some(candidate) = registry_program_candidate(&program, &folder, None, manifest, index) {
            out.push(candidate);
        }
    }
    out
}

/// Keeps one entry per install folder; a manifest-matched title found by the
/// registry (or another source) wins over an unmatched folder name.
fn dedupe_found(found: &mut Vec<DiscoveredGame>) {
    let mut out: Vec<DiscoveredGame> = Vec::new();
    for candidate in found.drain(..) {
        let key = path_key(&candidate.install_path);
        if let Some(existing) = out.iter_mut().find(|game| path_key(&game.install_path) == key) {
            if existing.manifest_title.is_none() && candidate.manifest_title.is_some() {
                existing.title = candidate.title;
                existing.manifest_title = candidate.manifest_title;
            }
            if existing.executable.is_none() && candidate.executable.is_some() {
                existing.executable = candidate.executable;
                existing.platform = candidate.platform;
            }
            if existing.wine_prefix.is_none() && candidate.wine_prefix.is_some() {
                existing.wine_prefix = candidate.wine_prefix;
            }
            continue;
        }
        out.push(candidate);
    }
    *found = out;
}

fn scan_candidates(roots: &[String], manifest: Option<&Manifest>, index: Option<&TitleIndex>) -> Vec<DiscoveredGame> {
    let mut out = Vec::new();
    for candidate in candidate_dirs(roots) {
        let Some(folder_name) = candidate.folder.file_name().and_then(|name| name.to_str()).map(str::to_string) else {
            continue;
        };
        let executable = find_executable(&candidate.folder, &folder_name);
        let manifest_title = match_title(index, manifest, &folder_name);
        if executable.is_none() && manifest_title.is_none() {
            continue;
        }
        let (executable, platform) = match executable {
            Some((path, platform)) => (Some(path.to_string_lossy().into_owned()), Some(platform.to_string())),
            None => (None, None),
        };
        let title = manifest_title.clone().unwrap_or_else(|| folder_name.clone());
        out.push(DiscoveredGame {
            title,
            folder_name,
            install_path: candidate.folder.to_string_lossy().into_owned(),
            executable,
            platform,
            wine_prefix: candidate.wine_prefix.map(|path| path.to_string_lossy().into_owned()),
            manifest_title,
        });
    }
    out
}

/// Scans the configured library folders and their Wine prefixes, plus the
/// system registry on Windows, for installed games.
pub fn scan(env: &HostEnv, manifest: Option<&Manifest>) -> Vec<DiscoveredGame> {
    let Ok(roots) = load_roots(env) else { return Vec::new() };
    let index = manifest.map(TitleIndex::build);
    let mut found = scan_candidates(&roots, manifest, index.as_ref());
    found.extend(wine_registry_candidates(&roots, manifest, index.as_ref()));
    found.extend(system_registry_candidates(system_registry_programs(), manifest, index.as_ref()));
    dedupe_found(&mut found);
    found
}

fn path_key(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if cfg!(windows) {
        trimmed.replace('\\', "/").to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

/// Scans the configured library folders, their Wine prefixes and the system
/// registry on Windows, then merges the games into `games.json` as
/// auto-discovered entries. Games already listed (Steam or manual) are
/// skipped; discovered entries whose folder disappeared are removed.
/// `manifest` is only called when one of those sources exists. Returns how
/// many manual entries were added, updated or removed.
pub fn refresh_library_games(env: &HostEnv, manifest: impl FnOnce() -> Option<Arc<Manifest>>) -> Result<usize> {
    let roots = load_roots(env)?;
    let manual = library::load_manual(env)?;
    let had_discovered = manual.iter().any(|game| game.discovered);
    let system_programs = system_registry_programs();
    if roots.is_empty() && system_programs.is_empty() {
        if !had_discovered {
            return Ok(0);
        }
        let before = manual.len();
        let kept: Vec<ManualGame> = manual.into_iter().filter(|game| !game.discovered).collect();
        let removed = before - kept.len();
        library::save_manual(env, &kept)?;
        return Ok(removed);
    }

    let manifest = manifest();
    let index = manifest.as_deref().map(TitleIndex::build);
    let mut found = scan_candidates(&roots, manifest.as_deref(), index.as_ref());
    found.extend(wine_registry_candidates(&roots, manifest.as_deref(), index.as_ref()));
    found.extend(system_registry_candidates(system_programs, manifest.as_deref(), index.as_ref()));
    dedupe_found(&mut found);

    let mut taken_titles: HashSet<String> = HashSet::new();
    let mut taken_paths: HashSet<String> = HashSet::new();
    for game in steam::installed_games(env) {
        taken_titles.insert(normalize_title(&game.name));
        taken_paths.insert(path_key(&game.install_dir.to_string_lossy()));
    }
    for game in manual.iter().filter(|game| !game.discovered) {
        taken_titles.insert(normalize_title(&game.title));
        if let Some(path) = &game.install_path {
            taken_paths.insert(path_key(path));
        }
    }

    let before_games = manual.clone();
    let (existing, mut kept): (Vec<ManualGame>, Vec<ManualGame>) = manual.into_iter().partition(|game| game.discovered);
    let mut matched_existing: HashSet<String> = HashSet::new();
    let mut naming: Vec<ManualGame> = kept.clone();
    naming.extend(existing.iter().cloned());
    let mut next_discovered: Vec<ManualGame> = Vec::new();
    let mut changed = 0usize;

    for candidate in found {
        let install_key = path_key(&candidate.install_path);
        let title_key = normalize_title(&candidate.title);
        if taken_titles.contains(&title_key) || taken_paths.contains(&install_key) {
            continue;
        }
        if let Some(found_existing) =
            existing.iter().find(|game| game.install_path.as_deref().map(path_key).as_deref() == Some(install_key.as_str()))
        {
            if matched_existing.insert(install_key.clone()) {
                let mut updated = found_existing.clone();
                let before = updated.clone();
                updated.title = candidate.title.clone();
                updated.install_path = Some(candidate.install_path.clone());
                updated.executable = candidate.executable.clone();
                updated.platform = candidate.platform.clone();
                updated.wine_prefix = candidate.wine_prefix.clone();
                if updated != before {
                    changed += 1;
                }
                taken_titles.insert(normalize_title(&updated.title));
                taken_paths.insert(install_key.clone());
                next_discovered.push(updated);
            }
            continue;
        }
        let game = ManualGame {
            app_name: library::app_name_for(&candidate.title, &naming),
            title: candidate.title.clone(),
            install_path: Some(candidate.install_path.clone()),
            executable: candidate.executable.clone(),
            platform: candidate.platform.clone(),
            wine_prefix: candidate.wine_prefix.clone(),
            discovered: true,
        };
        naming.push(game.clone());
        next_discovered.push(game);
        taken_titles.insert(title_key);
        taken_paths.insert(install_key);
        changed += 1;
    }

    changed += existing
        .iter()
        .filter(|game| !game.install_path.as_deref().map(path_key).map(|key| matched_existing.contains(&key)).unwrap_or(false))
        .count();
    kept.extend(next_discovered);
    if changed > 0 || before_games != kept {
        library::save_manual(env, &kept)?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use keepsake_saves::engine::registry::RegistryValue;
    use keepsake_saves::model::GameEntry;
    use std::collections::BTreeMap;

    fn env() -> (tempfile::TempDir, HostEnv) {
        let dir = tempfile::tempdir().unwrap();
        let host_env = HostEnv::new(dir.path().join("data"), dir.path().join("home"), None);
        fs::create_dir_all(&host_env.home).unwrap();
        (dir, host_env)
    }

    fn manifest_with(titles: &[&str]) -> Manifest {
        let entries: BTreeMap<String, GameEntry> = titles.iter().map(|title| (title.to_string(), GameEntry::default())).collect();
        Manifest::new(entries)
    }

    fn write_file(path: &Path, bytes: &[u8]) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        path.to_path_buf()
    }

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn scans_library_root_merges_discovered_games_and_removes_stale_ones() {
        let (dir, env) = env();
        let root = dir.path().join("library");
        write_file(&root.join("My Game").join("MyGame.exe"), b"MZ");
        write_file(&root.join("Second Game").join("SecondGame.exe"), b"MZ");
        write_file(&root.join("Not A Game").join("readme.txt"), b"hello");
        write_file(&root.join(".hidden").join("Hidden.exe"), b"MZ");

        assert!(load_roots(&env).unwrap().is_empty());
        save_roots(&env, &[root.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(load_roots(&env).unwrap(), vec![root.to_string_lossy().into_owned()]);

        let manifest = manifest_with(&["My Game"]);
        let changed = refresh_library_games(&env, || Some(Arc::new(manifest.clone()))).unwrap();
        assert_eq!(changed, 2);

        let games = library::load_manual(&env).unwrap();
        assert_eq!(games.len(), 2, "{games:?}");
        let my_game = games.iter().find(|game| game.title == "My Game").unwrap();
        assert!(my_game.discovered);
        assert_eq!(my_game.install_path.as_deref(), Some(root.join("My Game").to_string_lossy().as_ref()));
        assert_eq!(my_game.platform.as_deref(), Some("windows"));
        assert_eq!(my_game.executable.as_deref(), Some(root.join("My Game").join("MyGame.exe").to_string_lossy().as_ref()));
        let second = games.iter().find(|game| game.title == "Second Game").unwrap();
        assert_eq!(second.platform.as_deref(), Some("windows"));
        assert_eq!(second.install_path.as_deref(), Some(root.join("Second Game").to_string_lossy().as_ref()));
        assert!(games.iter().all(|game| game.title != "Not A Game" && game.title != "Hidden"));

        // A second scan with the same folders changes nothing.
        let changed = refresh_library_games(&env, || Some(Arc::new(manifest.clone()))).unwrap();
        assert_eq!(changed, 0);
        assert_eq!(library::load_manual(&env).unwrap().len(), 2);

        // A removed folder disappears from the manual list.
        fs::remove_dir_all(root.join("Second Game")).unwrap();
        let changed = refresh_library_games(&env, || Some(Arc::new(manifest.clone()))).unwrap();
        assert_eq!(changed, 1);
        let games = library::load_manual(&env).unwrap();
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "My Game");

        // Clearing the folders removes every discovered game.
        save_roots(&env, &[]).unwrap();
        let changed = refresh_library_games(&env, || {
            if cfg!(windows) {
                // Windows reads its uninstall registry even without library folders.
                None
            } else {
                panic!("manifest must not be read without folders")
            }
        })
        .unwrap();
        assert_eq!(changed, 1);
        assert!(library::load_manual(&env).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn native_linux_executables_are_discovered_in_library_folders() {
        let (dir, env) = env();
        let root = dir.path().join("library");
        let native = write_file(&root.join("Linux Quest").join("linuxquest"), b"#!/bin/sh\n");
        make_executable(&native);
        save_roots(&env, &[root.to_string_lossy().into_owned()]).unwrap();

        let found = scan(&env, None);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].title, "Linux Quest");
        assert_eq!(found[0].platform.as_deref(), Some("linux"));
        assert_eq!(found[0].executable.as_deref(), Some(native.to_string_lossy().as_ref()));
    }

    #[test]
    fn wine_prefix_root_scans_common_install_dirs() {
        let (dir, env) = env();
        let prefix = dir.path().join(".wine");
        write_file(&prefix.join("drive_c").join("Games").join("Wine Game").join("WineGame.exe"), b"MZ");
        write_file(&prefix.join("drive_c").join("Program Files").join("Folder Game").join("FolderGame.exe"), b"MZ");
        write_file(&prefix.join("drive_c").join("users").join("steamuser").join("Games").join("User Game").join("UserGame.exe"), b"MZ");
        write_file(&prefix.join("drive_c").join("Elsewhere").join("Ignored Game").join("Ignored.exe"), b"MZ");
        save_roots(&env, &[prefix.to_string_lossy().into_owned()]).unwrap();

        let found = scan(&env, None);
        let mut titles: Vec<&str> = found.iter().map(|game| game.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, vec!["Folder Game", "User Game", "Wine Game"]);
        for game in &found {
            assert_eq!(game.wine_prefix.as_deref(), Some(prefix.to_string_lossy().as_ref()));
            assert_eq!(game.platform.as_deref(), Some("windows"));
        }

        let changed = refresh_library_games(&env, || None).unwrap();
        assert_eq!(changed, 3);
        let games = library::load_manual(&env).unwrap();
        assert_eq!(games.len(), 3);
        assert!(games.iter().all(|game| game.wine_prefix.as_deref() == Some(prefix.to_string_lossy().as_ref())));
    }

    #[test]
    fn manifest_titles_match_folders_with_versions_and_extra_words() {
        let (dir, env) = env();
        let root = dir.path().join("library");
        write_file(&root.join("My Game v1.2").join("game.exe"), b"MZ");
        write_file(&root.join("The Witcher 3 Wild Hunt").join("witcher.exe"), b"MZ");
        write_file(&root.join("Unknown Folder").join("unknown.exe"), b"MZ");
        save_roots(&env, &[root.to_string_lossy().into_owned()]).unwrap();

        let manifest = manifest_with(&["My Game", "The Witcher 3"]);
        let found = scan(&env, Some(&manifest));
        let by_folder = |folder: &str| found.iter().find(|game| game.folder_name == folder).unwrap();
        let my_game = by_folder("My Game v1.2");
        assert_eq!(my_game.title, "My Game");
        assert_eq!(my_game.manifest_title.as_deref(), Some("My Game"));
        let witcher = by_folder("The Witcher 3 Wild Hunt");
        assert_eq!(witcher.title, "The Witcher 3");
        let unknown = by_folder("Unknown Folder");
        assert_eq!(unknown.title, "Unknown Folder");
        assert_eq!(unknown.manifest_title, None);
    }

    #[test]
    fn rescan_after_manifest_refresh_retitles_discovered_games() {
        let (dir, env) = env();
        let root = dir.path().join("library");
        write_file(&root.join("My Game v1.2").join("game.exe"), b"MZ");
        save_roots(&env, &[root.to_string_lossy().into_owned()]).unwrap();

        // Before a cached manifest exists the folder name is the title.
        assert_eq!(refresh_library_games(&env, || None).unwrap(), 1);
        let before = library::load_manual(&env).unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].title, "My Game v1.2");
        assert!(before[0].discovered);

        // The next scan matches the folder against the manifest and only
        // replaces the title, keeping the same discovered entry.
        let manifest = manifest_with(&["My Game"]);
        assert_eq!(refresh_library_games(&env, || Some(Arc::new(manifest))).unwrap(), 1);
        let after = library::load_manual(&env).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].title, "My Game");
        assert_eq!(after[0].app_name, before[0].app_name);
        assert!(after[0].discovered);
    }

    #[test]
    fn folders_matching_existing_games_are_not_duplicated_and_edits_take_ownership() {
        let (dir, env) = env();
        let root = dir.path().join("library");
        write_file(&root.join("My Game").join("MyGame.exe"), b"MZ");
        save_roots(&env, &[root.to_string_lossy().into_owned()]).unwrap();

        let manual = library::add_manual(&env, ManualGame { title: "My Game".into(), ..Default::default() }).unwrap();
        let manifest = manifest_with(&["My Game"]);
        assert_eq!(refresh_library_games(&env, || Some(Arc::new(manifest.clone()))).unwrap(), 0);
        let games = library::load_manual(&env).unwrap();
        assert_eq!(games.len(), 1);
        assert!(!games[0].discovered);
        assert_eq!(games[0].app_name, manual.app_name);

        library::remove_manual(&env, &manual.app_name).unwrap();
        assert_eq!(refresh_library_games(&env, || Some(Arc::new(manifest))).unwrap(), 1);
        let mut discovered = library::load_manual(&env).unwrap().into_iter().next().unwrap();
        assert!(discovered.discovered);

        // A user edit turns it into a regular manual game that rescans keep.
        discovered.title = "Renamed Game".into();
        library::update_manual(&env, discovered.clone()).unwrap();
        let edited = library::load_manual(&env).unwrap().into_iter().next().unwrap();
        assert!(!edited.discovered);
        assert_eq!(edited.title, "Renamed Game");
        refresh_library_games(&env, || None).unwrap();
        assert!(!library::load_manual(&env).unwrap()[0].discovered);
    }

    #[test]
    fn fuzzy_title_matching_requires_whole_words_and_does_not_extend_the_folder() {
        let manifest = manifest_with(&["My Game", "My Game City", "MATCH", "The Quest", "The Witcher 3"]);
        let index = TitleIndex::build(&manifest);
        let matched = |folder: &str| match_title(Some(&index), Some(&manifest), folder);
        assert_eq!(matched("My Game"), Some("My Game".into()));
        assert_eq!(matched("My Game City"), Some("My Game City".into()));
        assert_eq!(matched("Unmatched"), None);
        assert_eq!(matched("Linux Quest"), None);
        assert_eq!(matched("The Witcher 3 Wild Hunt"), Some("The Witcher 3".into()));

        let only_longer = manifest_with(&["My Game City"]);
        let index = TitleIndex::build(&only_longer);
        assert_eq!(match_title(Some(&index), Some(&only_longer), "My Game"), None);
    }

    #[test]
    fn save_roots_expands_home_deduplicates_and_rejects_missing_folders() {
        let (dir, env) = env();
        let games = dir.path().join("home").join("Games");
        fs::create_dir_all(&games).unwrap();
        let stored = save_roots(&env, &[" ~/Games ".into(), games.to_string_lossy().into_owned(), "".into()]).unwrap();
        assert_eq!(stored.len(), 1, "{stored:?}");
        assert!(paths_same(Path::new(&stored[0]), &games), "{}", stored[0]);
        assert_eq!(load_roots(&env).unwrap(), stored);

        let error = save_roots(&env, &[dir.path().join("missing").to_string_lossy().into_owned()]).unwrap_err().to_string();
        assert!(error.contains("does not exist"), "{error}");
        assert_eq!(load_roots(&env).unwrap(), stored);

        let path = libraries_path(&env);
        fs::write(&path, b"{ not json").unwrap();
        assert!(load_roots(&env).is_err());
    }

    #[test]
    fn wine_install_path_maps_windows_drives_inside_the_prefix() {
        let prefix = Path::new("/prefixes/demo");
        assert_eq!(wine_install_path(prefix, r"C:\Games\My Game"), Some(prefix.join("drive_c").join("Games").join("My Game")));
        assert_eq!(wine_install_path(prefix, "c:/Games/My Game/"), Some(prefix.join("drive_c").join("Games").join("My Game")));
        assert_eq!(wine_install_path(prefix, r"D:\Other"), Some(prefix.join("drive_d").join("Other")));
        assert_eq!(wine_install_path(prefix, r"C:\..\etc"), None);
        assert_eq!(wine_install_path(prefix, r"C:\"), None);
        assert_eq!(wine_install_path(prefix, "relative/path"), None);
        assert_eq!(wine_install_path(prefix, r"\\server\share"), None);
    }

    #[test]
    fn uninstall_entries_filter_noise_and_expand_locations() {
        fn key(path: &str, values: &[(&str, RegistryData)]) -> RegistryKey {
            RegistryKey {
                path: path.to_string(),
                values: values.iter().map(|(name, data)| RegistryValue { name: (*name).to_string(), data: data.clone() }).collect(),
            }
        }

        let lookup = |name: &str| (name == "ProgramFiles").then(|| r"C:\Program Files".to_string());
        let keys = vec![
            key(UNINSTALL_KEY, &[]),
            key(
                &format!("{UNINSTALL_KEY}\\Game"),
                &[
                    ("DisplayName", RegistryData::Sz("My Game".into())),
                    ("InstallLocation", RegistryData::ExpandSz(r"%ProgramFiles%\My Game".into())),
                ],
            ),
            key(
                &format!("{UNINSTALL_KEY}\\Component"),
                &[
                    ("DisplayName", RegistryData::Sz("Component".into())),
                    ("InstallLocation", RegistryData::Sz(r"C:\Component".into())),
                    ("SystemComponent", RegistryData::Dword(1)),
                ],
            ),
            key(
                &format!("{UNINSTALL_KEY}\\Patch"),
                &[
                    ("DisplayName", RegistryData::Sz("Patch".into())),
                    ("InstallLocation", RegistryData::Sz(r"C:\Patch".into())),
                    ("ParentDisplayName", RegistryData::Sz("My Game".into())),
                ],
            ),
            key(
                &format!("{UNINSTALL_KEY}\\Quoted"),
                &[
                    ("DisplayName", RegistryData::Sz("Quoted Game".into())),
                    ("UninstallString", RegistryData::Sz(r#""C:\Games\Quoted Game\unins000.exe" /S"#.into())),
                ],
            ),
            key(
                &format!("{UNINSTALL_KEY}\\Msi"),
                &[
                    ("DisplayName", RegistryData::Sz("Msi Game".into())),
                    ("UninstallString", RegistryData::Sz("MsiExec.exe /X{1234}".into())),
                ],
            ),
            key(&format!("{UNINSTALL_KEY}\\NoName"), &[("InstallLocation", RegistryData::Sz(r"C:\NoName".into()))]),
            key(
                &format!("{UNINSTALL_KEY}\\Nested\\Child"),
                &[("DisplayName", RegistryData::Sz("Nested".into())), ("InstallLocation", RegistryData::Sz(r"C:\Nested".into()))],
            ),
        ];
        let programs = programs_from_uninstall(UNINSTALL_KEY, &keys, lookup);
        assert_eq!(
            programs,
            vec![
                RegistryProgram { display_name: "My Game".into(), install_location: r"C:\Program Files\My Game".into() },
                RegistryProgram { display_name: "Quoted Game".into(), install_location: r"C:\Games\Quoted Game".into() },
            ]
        );
    }

    #[test]
    fn wine_prefix_registry_adds_games_outside_common_folders() {
        let (dir, env) = env();
        let prefix = dir.path().join("prefix");
        write_file(&prefix.join("drive_c").join("CustomGames").join("Wine Registry Game").join("WineGame.exe"), b"MZ");
        write_file(&prefix.join("drive_c").join("CustomGames").join("User Game").join("UserGame.exe"), b"MZ");
        write_file(
            &prefix.join("system.reg"),
            r#"WINE REGISTRY Version 2
;; All keys relative to \\Registry\\Machine

[Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{game-guid}] 1700000000
"DisplayName"="Wine Registry Game"
"InstallLocation"="C:\\CustomGames\\Wine Registry Game"

[Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Component] 1700000000
"DisplayName"="Wine Registry Game"
"InstallLocation"="C:\\CustomGames\\Wine Registry Game"
"SystemComponent"=dword:00000001

[Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Patch] 1700000000
"DisplayName"="Wine Registry Game Patch"
"ParentKeyName"="Wine Registry Game"
"InstallLocation"="C:\\CustomGames\\Wine Registry Game"

[Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Unrelated] 1700000000
"DisplayName"="Not In Manifest"
"InstallLocation"="C:\\CustomGames\\Wine Registry Game"

[Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Missing] 1700000000
"DisplayName"="Wine Registry Game"
"InstallLocation"="C:\\Nowhere\\Missing Game"
"#
            .as_bytes(),
        );
        write_file(
            &prefix.join("user.reg"),
            r#"WINE REGISTRY Version 2
;; All keys relative to \\User\\S-1-5-21

[Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\UserGame] 1700000000
"DisplayName"="User Game"
"UninstallString"="\"C:\\CustomGames\\User Game\\unins000.exe\" /S"
"#
            .as_bytes(),
        );
        save_roots(&env, &[prefix.to_string_lossy().into_owned()]).unwrap();

        let manifest = manifest_with(&["Wine Registry Game", "User Game"]);
        let found = scan(&env, Some(&manifest));
        let mut titles: Vec<&str> = found.iter().map(|game| game.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, vec!["User Game", "Wine Registry Game"], "{found:?}");
        for game in &found {
            assert_eq!(game.wine_prefix.as_deref(), Some(prefix.to_string_lossy().as_ref()));
            assert_eq!(game.platform.as_deref(), Some("windows"));
            assert!(game.manifest_title.is_some());
            let folder = if game.title == "User Game" { "User Game" } else { "Wine Registry Game" };
            assert_eq!(
                game.install_path,
                prefix.join("drive_c").join("CustomGames").join(folder).to_string_lossy(),
                "{}",
                game.install_path
            );
        }

        let changed = refresh_library_games(&env, || Some(Arc::new(manifest.clone()))).unwrap();
        assert_eq!(changed, 2);
        let games = library::load_manual(&env).unwrap();
        assert_eq!(games.len(), 2);
        assert!(games.iter().all(|game| game.discovered));
        assert!(games.iter().all(|game| game.wine_prefix.as_deref() == Some(prefix.to_string_lossy().as_ref())));
    }

    #[cfg(windows)]
    #[test]
    fn windows_uninstall_registry_entries_are_discovered() {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_SZ,
        };

        fn wide(text: &str) -> Vec<u16> {
            text.encode_utf16().chain(std::iter::once(0)).collect()
        }

        unsafe fn set_string(key: HKEY, name: &str, value: &str) {
            let name = wide(name);
            let value = wide(value);
            let bytes = value.as_ptr().cast::<u8>();
            let length = (value.len() * 2) as u32;
            assert_eq!(RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, bytes, length), ERROR_SUCCESS);
        }

        let (dir, env) = env();
        let install = dir.path().join("Registry Game");
        write_file(&install.join("RegistryGame.exe"), b"MZ");
        let key_name = format!("KeepsakeAutoDiscoverTest{}", std::process::id());
        let subkey = format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{key_name}");
        let subkey_w = wide(&subkey);
        let mut key: HKEY = std::ptr::null_mut();
        unsafe {
            assert_eq!(RegCreateKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr(), &mut key), ERROR_SUCCESS);
            set_string(key, "DisplayName", "Registry Game");
            set_string(key, "InstallLocation", &install.to_string_lossy());
            let _ = RegCloseKey(key);
        }

        let manifest = manifest_with(&["Registry Game"]);
        let programs = system_registry_programs();
        let listed = programs.iter().any(|program| {
            program.display_name == "Registry Game" && path_key(&program.install_location) == path_key(&install.to_string_lossy())
        });
        let refreshed = refresh_library_games(&env, || Some(Arc::new(manifest.clone()))).unwrap();
        let games = library::load_manual(&env).unwrap();
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, subkey_w.as_ptr());
        }

        assert!(listed, "registry entry not found among {} programs", programs.len());
        assert_eq!(refreshed, 1);
        let game = games.iter().find(|game| game.title == "Registry Game").expect("discovered from the registry");
        assert_eq!(game.install_path.as_deref(), Some(install.to_string_lossy().as_ref()));
        assert_eq!(game.platform.as_deref(), Some("windows"));
        assert_eq!(game.executable.as_deref(), Some(install.join("RegistryGame.exe").to_string_lossy().as_ref()));
    }
}
