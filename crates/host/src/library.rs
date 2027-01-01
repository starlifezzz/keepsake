//! The game list: Steam games discovered on disk plus the user's manual games
//! stored in `games.json`.

use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use keepsake_saves::engine::backup::SavesGame;
use keepsake_saves::engine::manifest::sanitize_component;
use keepsake_saves::util::fs::write_atomic;
use serde::{Deserialize, Serialize};

use crate::paths::HostEnv;
use crate::steam;

/// One user-added game in `games.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualGame {
    pub app_name: String,
    pub title: String,
    #[serde(default)]
    pub install_path: Option<String>,
    #[serde(default)]
    pub executable: Option<String>,
    /// `"windows"` | `"linux"` | `None`.
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub wine_prefix: Option<String>,
    /// Found by scanning a game library folder; rescans refresh or remove it
    /// until the user edits it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discovered: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct GamesFile {
    #[serde(default)]
    games: Vec<ManualGame>,
}

/// `games.json` inside the host's data folder.
pub fn games_path(env: &HostEnv) -> PathBuf {
    env.data_root.join("games.json")
}

/// Reads the manual games. A missing file is an empty list; invalid JSON or a
/// read failure is an error and the file is left untouched.
pub fn load_manual(env: &HostEnv) -> Result<Vec<ManualGame>> {
    let path = games_path(env);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let file: GamesFile = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(file.games)
}

/// Writes the manual games atomically.
pub fn save_manual(env: &HostEnv, games: &[ManualGame]) -> Result<()> {
    let path = games_path(env);
    let file = GamesFile { games: games.to_vec() };
    let bytes = serde_json::to_vec_pretty(&file).context("encoding manual games")?;
    write_atomic(&path, &bytes).with_context(|| format!("writing {}", path.display()))
}

fn slug(title: &str) -> String {
    let cleaned = sanitize_component(title, "game").to_ascii_lowercase();
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in cleaned.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch);
        } else {
            pending_dash = true;
        }
    }
    let out: String = out.chars().take(24).collect();
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "game".into()
    } else {
        out
    }
}

fn random_hex6() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    format!("{:06x}", hasher.finish() & 0xFF_FFFF)
}

/// A fresh `manual-<slug>-<6hex>` app name that does not clash with `existing`.
pub fn app_name_for(title: &str, existing: &[ManualGame]) -> String {
    let slug = slug(title);
    for _ in 0..1000 {
        let candidate = format!("manual-{slug}-{}", random_hex6());
        if !existing.iter().any(|game| game.app_name == candidate) {
            return candidate;
        }
    }
    let mut suffix = 0u32;
    loop {
        let candidate = format!("manual-{slug}-{suffix:06x}");
        if !existing.iter().any(|game| game.app_name == candidate) {
            return candidate;
        }
        suffix = suffix.wrapping_add(1);
    }
}

/// Converts a manual game to the engine's game type.
pub fn manual_to_saves(game: &ManualGame) -> SavesGame {
    SavesGame { app_name: game.app_name.clone(), title: game.title.clone(), runner: "manual".into(), steam_app_id: None }
}

/// Finds one manual game by its app name.
pub fn find_manual(env: &HostEnv, app_name: &str) -> Result<Option<ManualGame>> {
    Ok(load_manual(env)?.into_iter().find(|game| game.app_name == app_name))
}

/// Adds a manual game, generating its app name and trimming its title.
pub fn add_manual(env: &HostEnv, mut game: ManualGame) -> Result<ManualGame> {
    game.title = game.title.trim().to_string();
    if game.title.is_empty() {
        bail!("the game title cannot be empty");
    }
    game.discovered = false;
    let mut games = load_manual(env)?;
    game.app_name = app_name_for(&game.title, &games);
    games.push(game.clone());
    save_manual(env, &games)?;
    Ok(game)
}

/// Replaces an existing manual game (matched by `app_name`); the app name is
/// never changed. An edited auto-discovered game becomes a regular manual
/// game that later library scans no longer touch.
pub fn update_manual(env: &HostEnv, mut game: ManualGame) -> Result<()> {
    game.title = game.title.trim().to_string();
    if game.title.is_empty() {
        bail!("the game title cannot be empty");
    }
    game.discovered = false;
    let mut games = load_manual(env)?;
    let Some(existing) = games.iter_mut().find(|existing| existing.app_name == game.app_name) else {
        bail!("no manual game named {}", game.app_name);
    };
    *existing = game;
    save_manual(env, &games)
}

/// Removes a manual game. Returns whether one was removed; backups and
/// settings are not touched.
pub fn remove_manual(env: &HostEnv, app_name: &str) -> Result<bool> {
    let mut games = load_manual(env)?;
    let before = games.len();
    games.retain(|game| game.app_name != app_name);
    if games.len() == before {
        return Ok(false);
    }
    save_manual(env, &games)?;
    Ok(true)
}

/// Steam games sorted by title (case-insensitive).
pub fn steam_games(env: &HostEnv) -> Vec<SavesGame> {
    let mut games: Vec<SavesGame> = steam::installed_games(env)
        .into_iter()
        .map(|game| SavesGame { app_name: game.app_id.clone(), title: game.name, runner: "steam".into(), steam_app_id: Some(game.app_id) })
        .collect();
    games.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()).then_with(|| a.app_name.cmp(&b.app_name)));
    games
}

/// The full game list: Steam games first, then manual games, each sorted by
/// title (case-insensitive).
pub fn list_games(env: &HostEnv) -> Result<Vec<SavesGame>> {
    let mut games = steam_games(env);
    let mut manual: Vec<SavesGame> = load_manual(env)?.iter().map(manual_to_saves).collect();
    manual.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()).then_with(|| a.app_name.cmp(&b.app_name)));
    games.extend(manual);
    Ok(games)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> (tempfile::TempDir, HostEnv) {
        let dir = tempfile::tempdir().unwrap();
        let host_env = HostEnv::new(dir.path().join("data"), dir.path().join("home"), None);
        (dir, host_env)
    }

    #[test]
    fn add_update_and_remove_manual_games() {
        let (_dir, env) = env();
        assert!(load_manual(&env).unwrap().is_empty());

        let added = add_manual(&env, ManualGame { title: "  My Game: Part 2  ".into(), ..Default::default() }).unwrap();
        assert_eq!(added.title, "My Game: Part 2");
        assert!(added.app_name.starts_with("manual-my-game-part-2-"), "{}", added.app_name);
        assert_eq!(added.app_name.len(), "manual-my-game-part-2-".len() + 6);

        let second = add_manual(&env, ManualGame { title: "My Game: Part 2".into(), ..Default::default() }).unwrap();
        assert_ne!(added.app_name, second.app_name);

        let mut updated = added.clone();
        updated.title = "Renamed".into();
        updated.install_path = Some("/games/renamed".into());
        update_manual(&env, updated.clone()).unwrap();
        let games = load_manual(&env).unwrap();
        assert_eq!(games.len(), 2);
        let stored = games.iter().find(|game| game.app_name == added.app_name).unwrap();
        assert_eq!(stored.title, "Renamed");
        assert_eq!(stored.install_path.as_deref(), Some("/games/renamed"));

        assert!(remove_manual(&env, &added.app_name).unwrap());
        assert!(!remove_manual(&env, &added.app_name).unwrap());
        assert_eq!(load_manual(&env).unwrap().len(), 1);
    }

    #[test]
    fn non_ascii_title_falls_back_to_game_slug() {
        let existing = Vec::new();
        let name = app_name_for("存档测试", &existing);
        assert!(name.starts_with("manual-game-"), "{name}");
    }

    #[test]
    fn empty_title_is_rejected() {
        let (_dir, env) = env();
        assert!(add_manual(&env, ManualGame { title: "   ".into(), ..Default::default() }).is_err());
        assert!(!games_path(&env).exists());
    }

    #[test]
    fn invalid_games_json_is_not_overwritten() {
        let (_dir, env) = env();
        let path = games_path(&env);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"[broken").unwrap();
        assert!(load_manual(&env).is_err());
        assert!(add_manual(&env, ManualGame { title: "Game".into(), ..Default::default() }).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"[broken");
    }

    #[test]
    fn list_orders_steam_then_manual_by_title() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let steam = dir.path().join("steam");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        let write_app = |id: &str, name: &str| {
            let text = format!("\"AppState\"\n{{\n\t\"appid\" \"{id}\"\n\t\"name\" \"{name}\"\n\t\"installdir\" \"{name}\"\n}}\n");
            fs::write(steam.join("steamapps").join(format!("appmanifest_{id}.acf")), text).unwrap();
        };
        write_app("2", "zeta");
        write_app("1", "Alpha");
        let env = HostEnv::new(dir.path().join("data"), &home, Some(steam));
        add_manual(&env, ManualGame { title: "bravo".into(), ..Default::default() }).unwrap();
        add_manual(&env, ManualGame { title: "Charlie".into(), ..Default::default() }).unwrap();

        let games = list_games(&env).unwrap();
        let titles: Vec<&str> = games.iter().map(|game| game.title.as_str()).collect();
        assert_eq!(titles, vec!["Alpha", "zeta", "bravo", "Charlie"]);
        assert_eq!(games[0].runner, "steam");
        assert_eq!(games[0].steam_app_id.as_deref(), Some("1"));
        assert_eq!(games[2].runner, "manual");
        assert!(games[2].steam_app_id.is_none());
    }
}
