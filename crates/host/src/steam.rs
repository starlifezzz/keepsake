//! Steam library discovery: roots, library folders, installed apps and their
//! install/userdata folders.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use keepsake_saves::engine::roots::paths_same;
use keepsake_saves::engine::vdf::Vdf;
use keepsake_saves::host::SteamData;

use crate::paths::HostEnv;

/// One installed Steam app found in an `appmanifest_*.acf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamGame {
    pub app_id: String,
    pub name: String,
    pub install_dir: PathBuf,
    pub library_root: PathBuf,
}

/// The Steam root: the configured folder when set, else the first default
/// location that holds a `steamapps` folder.
pub fn steam_root(env: &HostEnv) -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = match &env.steam_dir {
        Some(dir) => vec![dir.clone()],
        None => default_steam_dirs(&env.home),
    };
    candidates.into_iter().find(|dir| dir.join("steamapps").is_dir())
}

fn default_steam_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![
        home.join(".steam").join("steam"),
        home.join(".steam").join("root"),
        home.join(".local").join("share").join("Steam"),
        home.join(".var").join("app").join("com.valvesoftware.Steam").join("data").join("Steam"),
    ];
    if cfg!(windows) {
        let drive = std::env::var("SystemDrive").ok().filter(|value| !value.trim().is_empty()).unwrap_or_else(|| "C:".into());
        let base = PathBuf::from(drive);
        dirs.push(base.join("Program Files (x86)").join("Steam"));
        dirs.push(base.join("Program Files").join("Steam"));
    }
    dirs
}

/// The Steam root plus every library folder in `steamapps/libraryfolders.vdf`,
/// deduplicated in order.
pub fn library_roots(env: &HostEnv) -> Vec<PathBuf> {
    let Some(root) = steam_root(env) else { return Vec::new() };
    let mut out = vec![root.clone()];
    let vdf_path = root.join("steamapps").join("libraryfolders.vdf");
    let Ok(text) = fs::read_to_string(&vdf_path) else { return out };
    let Ok(vdf) = Vdf::parse(&text) else { return out };
    let Some(folders) = vdf.get("libraryfolders") else { return out };
    for (key, value) in folders.entries() {
        if !key.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let path = match value {
            Vdf::Obj(_) => value.str_of("path"),
            Vdf::Str(text) => Some(text.as_str()),
        };
        let Some(path) = path.map(str::trim).filter(|path| !path.is_empty()) else { continue };
        let candidate = PathBuf::from(path);
        if !out.iter().any(|existing| paths_same(existing, &candidate)) {
            out.push(candidate);
        }
    }
    out
}

struct ManifestApp {
    app_id: String,
    name: String,
    install_dir_name: String,
}

/// Parses `appmanifest_<id>.acf` and returns its `AppState` entry.
fn read_app_manifest(path: &Path) -> Option<ManifestApp> {
    let text = fs::read_to_string(path).ok()?;
    let vdf = Vdf::parse(&text).ok()?;
    let app = vdf.get("AppState")?;
    let app_id = app.str_of("appid").map(str::trim).filter(|id| !id.is_empty())?;
    let name = app.str_of("name").unwrap_or_default().trim().to_string();
    let install_dir_name = app.str_of("installdir").unwrap_or_default().trim().to_string();
    Some(ManifestApp { app_id: app_id.to_string(), name, install_dir_name })
}

fn is_filtered_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with("proton") || lower.starts_with("steam linux runtime") || lower.starts_with("steamworks common redistributables")
}

fn is_game_app(app: &ManifestApp) -> bool {
    !app.name.is_empty() && !is_filtered_name(&app.name) && !app.install_dir_name.is_empty()
}

/// Every installed Steam app, filtering out empty names, tools/proton
/// runtimes and entries without an install folder. When the same app id is
/// listed by several libraries the first one wins.
pub fn installed_games(env: &HostEnv) -> Vec<SteamGame> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for library in library_roots(env) {
        let steamapps = library.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else { continue };
        let mut manifests: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else { return false };
                let lower = name.to_ascii_lowercase();
                lower.starts_with("appmanifest_") && lower.ends_with(".acf")
            })
            .collect();
        manifests.sort();
        for manifest in manifests {
            let Some(app) = read_app_manifest(&manifest) else { continue };
            if !is_game_app(&app) {
                continue;
            }
            if !seen.insert(app.app_id.clone()) {
                continue;
            }
            out.push(SteamGame {
                app_id: app.app_id,
                name: app.name,
                install_dir: steamapps.join("common").join(&app.install_dir_name),
                library_root: library.clone(),
            });
        }
    }
    out
}

/// The Steam folders the engine asks for: the app's install folder, Steam's
/// `userdata` folder when it exists, and the library roots.
pub fn steam_data(env: &HostEnv, app_id: &str) -> SteamData {
    let Some(root) = steam_root(env) else { return SteamData::default() };
    let roots = library_roots(env);
    let mut install = None;
    for library in &roots {
        let manifest = library.join("steamapps").join(format!("appmanifest_{app_id}.acf"));
        let Some(app) = read_app_manifest(&manifest) else { continue };
        if app.install_dir_name.is_empty() {
            continue;
        }
        install = Some(library.join("steamapps").join("common").join(&app.install_dir_name).to_string_lossy().into_owned());
        break;
    }
    let userdata = root.join("userdata");
    SteamData {
        install,
        userdata: userdata.is_dir().then(|| userdata.to_string_lossy().into_owned()),
        library_roots: roots.iter().map(|path| path.to_string_lossy().into_owned()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A filesystem path escaped for a quoted VDF string (backslashes and
    /// quotes), matching what real `libraryfolders.vdf` files contain.
    fn vdf_path(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"")
    }

    fn app_manifest(dir: &Path, id: &str, name: &str, installdir: &str) {
        let text =
            format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{installdir}\"\n}}\n");
        write(&dir.join("steamapps").join(format!("appmanifest_{id}.acf")), &text);
    }

    fn setup() -> (tempfile::TempDir, HostEnv, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let steam = dir.path().join("steam");
        let lib2 = dir.path().join("lib2");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        fs::create_dir_all(lib2.join("steamapps")).unwrap();
        let env = HostEnv::new(dir.path().join("data"), &home, Some(steam.clone()));
        (dir, env, steam, lib2)
    }

    #[test]
    fn modern_libraryfolders_are_read_and_deduplicated() {
        let (_dir, env, steam, lib2) = setup();
        let vdf = format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"2\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            vdf_path(&steam),
            vdf_path(&lib2),
            vdf_path(&lib2)
        );
        write(&steam.join("steamapps").join("libraryfolders.vdf"), &vdf);
        let roots = library_roots(&env);
        assert_eq!(roots, vec![steam.clone(), lib2.clone()]);
    }

    #[test]
    fn old_libraryfolders_format_is_read() {
        let (_dir, env, steam, lib2) = setup();
        let vdf = format!("\"LibraryFolders\"\n{{\n\t\"0\"\t\t\"{}\"\n\t\"1\"\t\t\"{}\"\n}}\n", vdf_path(&steam), vdf_path(&lib2));
        write(&steam.join("steamapps").join("libraryfolders.vdf"), &vdf);
        assert_eq!(library_roots(&env), vec![steam, lib2]);
    }

    #[test]
    fn configured_steam_dir_is_the_only_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let real = home.join(".local").join("share").join("Steam");
        fs::create_dir_all(real.join("steamapps")).unwrap();
        let missing = dir.path().join("missing");
        let env = HostEnv::new(dir.path().join("data"), &home, Some(missing));
        assert!(steam_root(&env).is_none());
        assert!(library_roots(&env).is_empty());
    }

    #[test]
    fn installed_games_filter_tools_and_keep_first_duplicate() {
        let (_dir, env, steam, lib2) = setup();
        app_manifest(&steam, "10", "Game One", "Game One");
        app_manifest(&steam, "20", "Proton 9.0", "Proton 9.0");
        app_manifest(&steam, "21", "Steam Linux Runtime 3.0", "SteamLinuxRuntime");
        app_manifest(&steam, "22", "Steamworks Common Redistributables", "Steamworks Shared");
        app_manifest(&steam, "23", "", "NoName");
        app_manifest(&steam, "24", "No Install Dir", "   ");
        app_manifest(&lib2, "10", "Game One Duplicate", "Other Dir");
        app_manifest(&lib2, "11", "Game Two", "Game Two");

        let vdf = format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            vdf_path(&steam),
            vdf_path(&lib2)
        );
        write(&steam.join("steamapps").join("libraryfolders.vdf"), &vdf);

        let games = installed_games(&env);
        let ids: Vec<&str> = games.iter().map(|game| game.app_id.as_str()).collect();
        assert_eq!(ids, vec!["10", "11"]);
        assert_eq!(games[0].name, "Game One");
        assert_eq!(games[0].install_dir, steam.join("steamapps").join("common").join("Game One"));
        assert_eq!(games[0].library_root, steam);
        assert_eq!(games[1].install_dir, lib2.join("steamapps").join("common").join("Game Two"));
    }

    #[test]
    fn steam_data_reports_install_userdata_and_roots() {
        let (_dir, env, steam, lib2) = setup();
        app_manifest(&steam, "10", "Game One", "Game One");
        let vdf = format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            vdf_path(&steam),
            vdf_path(&lib2)
        );
        write(&steam.join("steamapps").join("libraryfolders.vdf"), &vdf);

        let data = steam_data(&env, "10");
        assert_eq!(data.install, Some(steam.join("steamapps").join("common").join("Game One").to_string_lossy().into_owned()));
        assert_eq!(data.userdata, None);
        assert_eq!(data.library_roots, vec![steam.to_string_lossy().into_owned(), lib2.to_string_lossy().into_owned()]);

        fs::create_dir_all(steam.join("userdata")).unwrap();
        let data = steam_data(&env, "10");
        assert_eq!(data.userdata, Some(steam.join("userdata").to_string_lossy().into_owned()));

        let missing = steam_data(&env, "999");
        assert_eq!(missing.install, None);
        assert_eq!(missing.library_roots.len(), 2);
    }
}
