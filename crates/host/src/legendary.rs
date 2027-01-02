//! Epic metadata read from Legendary's `installed.json` and Heroic's
//! `GamesConfig` files: install folder, cloud save path and configured save
//! locations. Everything here is read-only.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::paths::HostEnv;

/// Heroic's Flatpak config folder below the home folder (Unix).
const HEROIC_FLATPAK_CONFIG: &str = ".var/app/com.heroicgameslauncher.hgl/config/heroic";

/// The install folder of a Legendary game, or `None` when the game is not
/// installed through Legendary.
pub(crate) fn install_path(env: &HostEnv, runner: &str, app_name: &str) -> Option<String> {
    if runner != "legendary" {
        return None;
    }
    installed_field(env, app_name, "install_path")
}

/// The save path Legendary records for an app in `installed.json`.
pub(crate) fn save_path(env: &HostEnv, app_name: &str) -> Option<String> {
    installed_field(env, app_name, "save_path")
}

/// Save locations recorded in the app's Heroic `GamesConfig` file
/// (`savesPath` and the `location` of every `gogSaves` entry).
pub(crate) fn game_config_save_locations(env: &HostEnv, app_name: &str, home: &str) -> Vec<String> {
    let app_name = app_name.trim();
    if app_name.is_empty() || app_name == "." || app_name == ".." || app_name.contains(['/', '\\', '\0']) {
        return Vec::new();
    }
    let home_path = if home.trim().is_empty() { env.home.clone() } else { PathBuf::from(home) };
    let file_name = format!("{app_name}.json");
    let mut out: Vec<String> = Vec::new();
    for heroic in heroic_config_dirs(env, &home_path) {
        let path = heroic.join("GamesConfig").join(&file_name);
        let Ok(bytes) = fs::read(&path) else { continue };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            log::debug!("ignoring unreadable game config {}", path.display());
            continue;
        };
        let Some(section) = doc.get(app_name) else { continue };
        if let Some(text) = section.get("savesPath").and_then(Value::as_str) {
            push_location(&mut out, text);
        }
        if let Some(list) = section.get("gogSaves").and_then(Value::as_array) {
            for entry in list {
                if let Some(text) = entry.get("location").and_then(Value::as_str) {
                    push_location(&mut out, text);
                }
            }
        }
        if !out.is_empty() {
            break;
        }
    }
    out
}

fn push_location(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
}

fn installed_field(env: &HostEnv, app_name: &str, field: &str) -> Option<String> {
    let app_name = app_name.trim();
    if app_name.is_empty() {
        return None;
    }
    for dir in legendary_config_dirs(env) {
        let path = dir.join("installed.json");
        let Ok(bytes) = fs::read(&path) else { continue };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            log::debug!("ignoring unreadable Legendary installed.json at {}", path.display());
            continue;
        };
        let Some(raw) = doc.get(app_name).and_then(|entry| entry.get(field)).and_then(Value::as_str) else { continue };
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Legendary's config folders, most specific first: `LEGENDARY_CONFIG_PATH`
/// replaces them all; otherwise standalone Legendary's folder, Heroic's
/// bundled Legendary config, and Legendary's `~/.config/legendary` fallback
/// on Windows.
fn legendary_config_dirs(env: &HostEnv) -> Vec<PathBuf> {
    if let Some(dir) = &env.legendary_dir {
        return vec![dir.clone()];
    }
    let home = env.home.as_path();
    let config = config_home_for(env, home);
    let mut dirs: Vec<PathBuf> = Vec::new();
    push_unique(&mut dirs, config.join("legendary"));
    for heroic in heroic_config_dirs(env, home) {
        push_unique(&mut dirs, heroic.join("legendaryConfig").join("legendary"));
    }
    if cfg!(windows) {
        push_unique(&mut dirs, home.join(".config").join("legendary"));
    }
    dirs
}

/// Heroic's config folders: the platform config folder plus (on Unix) the
/// Flatpak config folder.
fn heroic_config_dirs(env: &HostEnv, home: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![config_home_for(env, home).join("heroic")];
    if !cfg!(windows) {
        push_unique(&mut dirs, home.join(HEROIC_FLATPAK_CONFIG));
    }
    dirs
}

fn push_unique(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

fn config_home_for(env: &HostEnv, home: &Path) -> PathBuf {
    if let Some(dir) = env.config_home.as_ref().filter(|_| home == env.home.as_path()) {
        return dir.clone();
    }
    default_config_dir(home)
}

fn default_config_dir(home: &Path) -> PathBuf {
    if cfg!(windows) {
        home.join("AppData").join("Roaming")
    } else {
        home.join(".config")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn env_with_config() -> (tempfile::TempDir, HostEnv, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let config = dir.path().join("config");
        let mut env = HostEnv::new(dir.path().join("data"), &home, None);
        env.config_home = Some(config.clone());
        (dir, env, config)
    }

    #[test]
    fn installed_json_gives_install_and_save_paths_for_legendary_games() {
        let (_dir, env, config) = env_with_config();
        write(
            &config.join("legendary").join("installed.json"),
            r#"{"Standalone": {"install_path": " /games/Standalone ", "save_path": "/saves/Standalone"}}"#,
        );
        write(
            &config.join("heroic").join("legendaryConfig").join("legendary").join("installed.json"),
            r#"{
                "GameOne": {"app_name": "GameOne", "install_path": "/games/One", "save_path": "/saves/One"},
                "GameTwo": {"app_name": "GameTwo", "install_path": "/games/Two", "save_path": null},
                "Blank": {"install_path": "  ", "save_path": ""}
            }"#,
        );

        assert_eq!(install_path(&env, "legendary", "Standalone").as_deref(), Some("/games/Standalone"));
        assert_eq!(save_path(&env, "Standalone").as_deref(), Some("/saves/Standalone"));
        assert_eq!(install_path(&env, "legendary", "GameOne").as_deref(), Some("/games/One"));
        assert_eq!(install_path(&env, "legendary", "GameTwo").as_deref(), Some("/games/Two"));
        assert_eq!(install_path(&env, "legendary", "Blank"), None);
        assert_eq!(install_path(&env, "legendary", "Missing"), None);
        assert_eq!(install_path(&env, "manual", "GameOne"), None);
        assert_eq!(install_path(&env, "steam", "GameOne"), None);
        assert_eq!(save_path(&env, "GameOne").as_deref(), Some("/saves/One"));
        assert_eq!(save_path(&env, "GameTwo"), None);
        assert_eq!(save_path(&env, "Blank"), None);
        assert_eq!(save_path(&env, "Missing"), None);
    }

    #[test]
    fn legendary_dir_override_wins_and_malformed_files_are_ignored() {
        let (_dir, mut env, config) = env_with_config();
        write(&config.join("legendary").join("installed.json"), "{ not json");
        let custom = config.join("custom");
        write(&custom.join("installed.json"), r#"{"Game": {"install_path": "/x", "save_path": "/y"}}"#);
        env.legendary_dir = Some(custom);

        assert_eq!(install_path(&env, "legendary", "Game").as_deref(), Some("/x"));
        assert_eq!(save_path(&env, "Game").as_deref(), Some("/y"));
    }

    #[test]
    fn game_config_reads_epic_and_gog_locations() {
        let (_dir, env, config) = env_with_config();
        let games_config = config.join("heroic").join("GamesConfig");
        write(
            &games_config.join("epic.json"),
            r#"{
                "epic": {
                    "savesPath": " /prefix/drive_c/saves ",
                    "gogSaves": [
                        {"name": "one", "location": "/prefix/drive_c/gog-one"},
                        {"name": "blank", "location": "   "}
                    ],
                    "autoSyncSaves": true
                },
                "version": "v0",
                "explicit": true
            }"#,
        );
        write(&games_config.join("empty.json"), r#"{"empty": {"autoSyncSaves": false}, "version": "v0"}"#);
        write(&games_config.join("broken.json"), "{ not json");

        let home = env.home.to_string_lossy().into_owned();
        assert_eq!(
            game_config_save_locations(&env, "epic", &home),
            vec!["/prefix/drive_c/saves".to_string(), "/prefix/drive_c/gog-one".to_string()]
        );
        assert!(game_config_save_locations(&env, "empty", &home).is_empty());
        assert!(game_config_save_locations(&env, "broken", &home).is_empty());
        assert!(game_config_save_locations(&env, "missing", &home).is_empty());
        assert!(game_config_save_locations(&env, "../epic", &home).is_empty());
        assert!(game_config_save_locations(&env, "a/b", &home).is_empty());
        assert!(game_config_save_locations(&env, "..", &home).is_empty());
    }

    #[test]
    fn config_home_falls_back_to_the_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let config = default_config_dir(&home);
        let env = HostEnv::new(dir.path().join("data"), &home, None);
        write(
            &config.join("heroic").join("legendaryConfig").join("legendary").join("installed.json"),
            r#"{"Fallback": {"install_path": "/fallback"}}"#,
        );
        write(&config.join("heroic").join("GamesConfig").join("Fallback.json"), r#"{"Fallback": {"savesPath": "/saved"}}"#);

        assert_eq!(install_path(&env, "legendary", "Fallback").as_deref(), Some("/fallback"));
        assert_eq!(game_config_save_locations(&env, "Fallback", &env.home.to_string_lossy()), vec!["/saved".to_string()]);
        assert_eq!(game_config_save_locations(&env, "Fallback", ""), vec!["/saved".to_string()]);
    }

    #[cfg(not(windows))]
    #[test]
    fn flatpak_heroic_config_is_read() {
        let (dir, env, _config) = env_with_config();
        let heroic = dir.path().join("home").join(HEROIC_FLATPAK_CONFIG);
        write(&heroic.join("legendaryConfig").join("legendary").join("installed.json"), r#"{"Flat": {"install_path": "/flat"}}"#);
        write(&heroic.join("GamesConfig").join("Flat.json"), r#"{"Flat": {"savesPath": "/saves/flat"}}"#);

        assert_eq!(install_path(&env, "legendary", "Flat").as_deref(), Some("/flat"));
        assert_eq!(game_config_save_locations(&env, "Flat", &env.home.to_string_lossy()), vec!["/saves/flat".to_string()]);
    }
}
