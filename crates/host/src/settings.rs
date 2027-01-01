//! Reading and writing `settings.json` (the engine's `SavesSettings`).

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use keepsake_saves::config::{game_key, GameLastBackup, LearnedSavePath, SavesSettings};
use keepsake_saves::engine::manifest::now_iso;
use keepsake_saves::engine::scan::learned_path_is_noise;
use keepsake_saves::host::{BackupRecord, LearnedObservation};
use keepsake_saves::util::fs::write_atomic;

use crate::paths::HostEnv;

const LEARNED_ROOTS: &[&str] = &["prefix", "install", "userdata", "home", "absolute"];

/// `settings.json` inside the host's data folder.
pub fn settings_path(env: &HostEnv) -> PathBuf {
    env.data_root.join("settings.json")
}

/// The settings used when no file exists yet: the engine defaults with manual
/// backups selected.
pub fn default_settings() -> SavesSettings {
    let mut settings = SavesSettings::default();
    settings.mode = "manual".into();
    settings
}

/// Reads `settings.json`. A missing file gives [`default_settings`]; unreadable
/// or invalid JSON is an error and the file is left untouched.
pub fn load(env: &HostEnv) -> Result<SavesSettings> {
    let path = settings_path(env);
    if !path.exists() {
        return Ok(default_settings());
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Writes `settings.json` atomically.
pub fn save(env: &HostEnv, settings: &SavesSettings) -> Result<()> {
    let path = settings_path(env);
    let bytes = serde_json::to_vec_pretty(settings).context("encoding settings")?;
    write_atomic(&path, &bytes).with_context(|| format!("writing {}", path.display()))
}

/// Loads, changes and atomically writes the settings, returning `f`'s value.
pub fn update<T>(env: &HostEnv, f: impl FnOnce(&mut SavesSettings) -> Result<T>) -> Result<T> {
    let mut settings = load(env)?;
    let out = f(&mut settings)?;
    save(env, &settings)?;
    Ok(out)
}

/// Records a backup attempt: a success updates the last-backup fields and
/// clears `lastError`; a failure only writes `lastError`.
pub fn record_backup(env: &HostEnv, record: &BackupRecord) -> Result<()> {
    update(env, |settings| {
        if let Some(error) = &record.error {
            settings.last_error = Some(error.clone());
            return Ok(());
        }
        if let Some(key) = record.key.as_deref().filter(|key| !key.is_empty()) {
            let last = settings.last_backups.entry(key.to_string()).or_insert_with(GameLastBackup::default);
            if let Some(at) = &record.at {
                last.at = at.clone();
            }
            if let Some(game) = &record.game {
                last.game = game.clone();
            }
            if let Some(path) = &record.path {
                last.path = path.clone();
            }
        }
        if let Some(at) = &record.at {
            settings.last_backup_at = Some(at.clone());
        }
        if let Some(game) = &record.game {
            settings.last_backup_game = Some(game.clone());
        }
        if let Some(path) = &record.path {
            settings.last_backup_path = Some(path.clone());
        }
        settings.last_error = None;
        Ok(())
    })
}

fn later(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(a), Some(b)) => Some(if b > a { b } else { a }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Whether `entries[index]` is a parent of another entry with the same root.
fn covered_by_child(entries: &[LearnedSavePath], index: usize) -> bool {
    let parent = &entries[index];
    let parent_path = parent.path.trim_end_matches(['/', '\\']);
    if parent_path.is_empty() {
        return false;
    }
    entries.iter().enumerate().any(|(other_index, other)| {
        if other_index == index || !other.root.eq_ignore_ascii_case(&parent.root) {
            return false;
        }
        let child = other.path.trim_end_matches(['/', '\\']);
        child.len() > parent_path.len()
            && child.starts_with(parent_path)
            && matches!(child.as_bytes().get(parent_path.len()), Some(b'/') | Some(b'\\'))
    })
}

/// Records learned save locations. With `import` the new or updated entries
/// are marked `verified`. Returns how many distinct locations were added or
/// changed. Noise paths and unknown roots are ignored; parents covered by a
/// deeper location with the same root are dropped.
pub fn record_learned(env: &HostEnv, runner: &str, app_name: &str, observations: &[LearnedObservation], import: bool) -> Result<usize> {
    if observations.is_empty() {
        return Ok(0);
    }
    let now = now_iso();
    let mut settings = load(env)?;
    let key = game_key(runner, app_name);
    let entries = settings.learned.entry(key.clone()).or_default();
    let mut touched: BTreeSet<(String, String)> = BTreeSet::new();

    for obs in observations {
        let root = obs.root.trim().to_ascii_lowercase();
        let path = obs.path.trim();
        if path.is_empty() || !LEARNED_ROOTS.contains(&root.as_str()) || learned_path_is_noise(path) {
            continue;
        }
        let at = obs.at.clone().unwrap_or_else(|| now.clone());
        if let Some(existing) = entries.iter_mut().find(|entry| entry.root.eq_ignore_ascii_case(&root) && entry.path == path) {
            existing.sessions = existing.sessions.saturating_add(1);
            existing.last_seen = later(existing.last_seen.take(), Some(at));
            existing.verified = if import { true } else { existing.verified || obs.verified };
        } else {
            entries.push(LearnedSavePath {
                root: root.clone(),
                path: path.to_string(),
                sessions: 1,
                last_seen: Some(at),
                verified: import || obs.verified,
                extra: Default::default(),
            });
        }
        touched.insert((root, path.to_string()));
    }

    if touched.is_empty() {
        return Ok(0);
    }
    let mut index = 0;
    while index < entries.len() {
        if covered_by_child(entries, index) {
            entries.remove(index);
        } else {
            index += 1;
        }
    }
    save(env, &settings)?;
    Ok(touched.len())
}

/// Removes learned locations matching the current noise rules. Returns how
/// many were removed; writes nothing when none matched.
pub fn cleanup_learned_noise(env: &HostEnv) -> Result<usize> {
    let mut settings = load(env)?;
    if settings.learned.is_empty() {
        return Ok(0);
    }
    let mut removed = 0;
    for entries in settings.learned.values_mut() {
        let before = entries.len();
        entries.retain(|entry| !learned_path_is_noise(&entry.path));
        removed += before - entries.len();
    }
    if removed > 0 {
        save(env, &settings)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::HostEnv;
    use keepsake_saves::config::{SavesGamePaths, SavesPath};

    fn env() -> (tempfile::TempDir, HostEnv) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let host_env = HostEnv::new(dir.path().join("data"), home, None);
        (dir, host_env)
    }

    #[test]
    fn missing_file_gives_manual_defaults_and_invalid_json_is_an_error() {
        let (_dir, env) = env();
        let settings = load(&env).unwrap();
        assert_eq!(settings.mode, "manual");
        assert!(!settings_path(&env).exists());

        let path = settings_path(&env);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{ not json").unwrap();
        let error = load(&env).unwrap_err().to_string();
        assert!(error.contains("settings.json"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), b"{ not json");
    }

    #[test]
    fn unknown_keys_survive_a_round_trip() {
        let (_dir, env) = env();
        let path = settings_path(&env);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut settings = SavesSettings::default();
        settings.mode = "manual".into();
        settings.extra.insert("customTop".into(), serde_json::json!({"a": 1}));
        settings.game_paths.insert(
            "steam:10".into(),
            SavesGamePaths {
                paths: vec![SavesPath {
                    root: "home".into(),
                    path: "saves".into(),
                    extra: [("customPath".to_string(), serde_json::json!(true))].into_iter().collect(),
                }],
                registry: Vec::new(),
                extra: [("customGroup".to_string(), serde_json::json!(5))].into_iter().collect(),
            },
        );
        save(&env, &settings).unwrap();

        let loaded = load(&env).unwrap();
        assert_eq!(loaded, settings);
        save(&env, &loaded).unwrap();
        let value: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["customTop"]["a"], 1);
        assert_eq!(value["gamePaths"]["steam:10"]["customGroup"], 5);
        assert_eq!(value["gamePaths"]["steam:10"]["paths"][0]["customPath"], true);
    }

    #[test]
    fn record_backup_success_updates_fields_and_failure_keeps_last_success() {
        let (_dir, env) = env();
        record_backup(
            &env,
            &BackupRecord {
                key: Some("steam:10".into()),
                at: Some("2026-01-01T00:00:00.000Z".into()),
                game: Some("Game".into()),
                path: Some("/backups/Game".into()),
                error: None,
            },
        )
        .unwrap();
        let settings = load(&env).unwrap();
        assert_eq!(settings.last_backups["steam:10"].at, "2026-01-01T00:00:00.000Z");
        assert_eq!(settings.last_backups["steam:10"].path, "/backups/Game");
        assert_eq!(settings.last_backup_at.as_deref(), Some("2026-01-01T00:00:00.000Z"));
        assert_eq!(settings.last_backup_game.as_deref(), Some("Game"));
        assert_eq!(settings.last_backup_path.as_deref(), Some("/backups/Game"));
        assert_eq!(settings.last_error, None);

        record_backup(&env, &BackupRecord { error: Some("disk full".into()), ..Default::default() }).unwrap();
        let settings = load(&env).unwrap();
        assert_eq!(settings.last_error.as_deref(), Some("disk full"));
        assert_eq!(settings.last_backups["steam:10"].at, "2026-01-01T00:00:00.000Z");
        assert_eq!(settings.last_backup_at.as_deref(), Some("2026-01-01T00:00:00.000Z"));

        record_backup(
            &env,
            &BackupRecord {
                key: Some("steam:10".into()),
                at: Some("2026-01-02T00:00:00.000Z".into()),
                game: Some("Game".into()),
                path: Some("/backups/Game2".into()),
                error: None,
            },
        )
        .unwrap();
        assert_eq!(load(&env).unwrap().last_error, None);
    }

    fn obs(root: &str, path: &str) -> LearnedObservation {
        LearnedObservation { root: root.into(), path: path.into(), verified: false, at: None }
    }

    #[test]
    fn learned_sessions_accumulate_and_inputs_are_filtered() {
        let (_dir, env) = env();
        let count = record_learned(
            &env,
            "steam",
            "10",
            &[obs("home", ".config/Game/save.dat"), obs("home", "AppData/Local/Temp/foo"), obs("unknown", "x/y"), obs("home", "  ")],
            false,
        )
        .unwrap();
        assert_eq!(count, 1);
        let settings = load(&env).unwrap();
        let entries = settings.learned_for("steam", "10");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].root, "home");
        assert_eq!(entries[0].path, ".config/Game/save.dat");
        assert_eq!(entries[0].sessions, 1);
        assert!(!entries[0].verified);
        assert!(entries[0].last_seen.is_some());

        record_learned(
            &env,
            "steam",
            "10",
            &[LearnedObservation { verified: true, at: Some("2030-01-01T00:00:00.000Z".into()), ..obs("home", ".config/Game/save.dat") }],
            false,
        )
        .unwrap();
        let settings = load(&env).unwrap();
        let entry = &settings.learned_for("steam", "10")[0];
        assert_eq!(entry.sessions, 2);
        assert!(entry.verified);
        assert_eq!(entry.last_seen.as_deref(), Some("2030-01-01T00:00:00.000Z"));
    }

    #[test]
    fn deeper_learned_location_drops_its_parent() {
        let (_dir, env) = env();
        record_learned(&env, "manual", "g", &[obs("home", "Documents/Game")], false).unwrap();
        record_learned(&env, "manual", "g", &[obs("home", "Documents/Game/saves")], false).unwrap();
        let settings = load(&env).unwrap();
        let entries = settings.learned_for("manual", "g");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "Documents/Game/saves");

        record_learned(&env, "manual", "g", &[obs("prefix", "Documents/Other")], false).unwrap();
        let settings = load(&env).unwrap();
        assert_eq!(settings.learned_for("manual", "g").len(), 2);
    }

    #[test]
    fn import_marks_entries_verified_and_counts_changes() {
        let (_dir, env) = env();
        let count = record_learned(&env, "steam", "10", &[obs("home", ".config/Game/a"), obs("home", ".config/Game/b")], true).unwrap();
        assert_eq!(count, 2);
        let settings = load(&env).unwrap();
        assert!(settings.learned_for("steam", "10").iter().all(|entry| entry.verified));
    }

    #[test]
    fn cleanup_removes_noise_and_does_not_write_when_nothing_changed() {
        let (_dir, env) = env();
        let raw = r#"{"mode":"manual"}"#;
        let path = settings_path(&env);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, raw).unwrap();
        assert_eq!(cleanup_learned_noise(&env).unwrap(), 0);
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);

        let mut settings = default_settings();
        settings.learned.insert(
            "steam:10".into(),
            vec![
                LearnedSavePath { root: "home".into(), path: "clean/path".into(), ..Default::default() },
                LearnedSavePath { root: "prefix".into(), path: "drive_c/users/u/AppData/Local/Temp/junk".into(), ..Default::default() },
            ],
        );
        save(&env, &settings).unwrap();
        assert_eq!(cleanup_learned_noise(&env).unwrap(), 1);
        let after = load(&env).unwrap();
        assert_eq!(after.learned_for("steam", "10").len(), 1);
        assert_eq!(after.learned_for("steam", "10")[0].path, "clean/path");
    }
}
