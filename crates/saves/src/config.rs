//! Save settings stored in the host's settings file.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub type Extra = Map<String, Value>;

fn is_true(v: &bool) -> bool {
    *v
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn default_true() -> bool {
    true
}

/// The host's key for a game: `"runner:appName"`.
pub fn game_key(runner: &str, app_name: &str) -> String {
    format!("{runner}:{app_name}")
}

/// The three states of the save backup engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SavesMode {
    /// Back up automatically after play (and while playing when an interval is set).
    #[default]
    Auto,
    /// Only backups the user asks for.
    Manual,
    /// No new backups; old ones stay listed and restorable.
    Off,
}

impl SavesMode {
    pub fn parse(value: &str) -> Self {
        match value {
            "manual" => Self::Manual,
            "off" => Self::Off,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
            Self::Off => "off",
        }
    }
}

/// A place a game keeps saves, inside a root resolved for the game.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavesPath {
    /// `prefix`, `install`, `userdata`, `home` or `absolute`.
    #[serde(default)]
    pub root: String,
    /// Subpath inside the root (empty = the whole root), or the full path for `absolute`.
    #[serde(default)]
    pub path: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// The latest successful backup recorded for one game.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameLastBackup {
    /// ISO time of the backup.
    #[serde(default)]
    pub at: String,
    /// Game title when it was backed up.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub game: String,
    /// Folder of the backup.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// A registry key holding saves, in a hive (`HKCU` or `HKLM`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavesRegistryPath {
    /// `HKCU` or `HKLM` (the long hive names are accepted too).
    #[serde(default)]
    pub hive: String,
    /// Key path below the hive root.
    #[serde(default)]
    pub path: String,
    #[serde(flatten)]
    pub extra: Extra,
}

/// The configured save locations of one game.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavesGamePaths {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<SavesPath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry: Vec<SavesRegistryPath>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// A save location learned from the files a game changed while it ran.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearnedSavePath {
    /// `prefix`, `install`, `userdata`, `home` or `absolute`.
    #[serde(default)]
    pub root: String,
    /// Subpath inside the root (a folder or a file), or the full path for `absolute`.
    #[serde(default)]
    pub path: String,
    /// Sessions whose snapshot diff changed files under this location.
    #[serde(default)]
    pub sessions: u32,
    /// ISO time of the last session that changed files here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    /// An engine feature (Unity, Unreal, ...) proved this location.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub verified: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

/// The save backup engine's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SavesSettings {
    /// `auto` | `manual` | `off`.
    pub mode: String,
    /// Backup folder; empty = the old Ludusavi config's, then `<data>/saves`.
    pub backup_path: String,
    /// Games whose automatic backups are turned off (`runner:appName`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub auto_backup_off: Vec<String>,
    /// Games backed up automatically even in `manual` mode.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub auto_backup_on: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub notify_only_on_failure: bool,
    /// Minutes between backups while a game runs; `None` = off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_minutes: Option<u32>,
    /// Backups kept per game after each new one; `0` = keep every backup.
    /// Locked backups are never removed and do not count toward the limit.
    #[serde(skip_serializing_if = "is_zero")]
    pub keep_backups: u32,
    /// Total size of the unlocked backups kept per game (the file sizes
    /// recorded in their manifests), in bytes; `0` = no limit. When exceeded,
    /// the oldest unlocked backups are removed first. The backup just written
    /// and locked backups are never removed.
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub max_backup_bytes: u64,
    /// Gzip-compress each stored save file when that makes it smaller.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub compress_backups: bool,
    /// Extra folders searched read-only for backups (old formats included).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub restore_paths: Vec<String>,
    /// Watch the game's folders in real time while it runs to learn save
    /// locations (inotify); off = only the before/after snapshot is compared.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub realtime_learning: bool,
    /// Per-game save locations (`runner:appName` -> paths).
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub game_paths: IndexMap<String, SavesGamePaths>,
    /// Per-game save locations learned from snapshot diffs (`runner:appName` -> paths).
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub learned: IndexMap<String, Vec<LearnedSavePath>>,
    /// Latest successful backup of each game (`runner:appName`).
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub last_backups: IndexMap<String, GameLastBackup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_backup_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_backup_game: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_backup_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for SavesSettings {
    fn default() -> Self {
        Self {
            mode: "auto".into(),
            backup_path: String::new(),
            auto_backup_off: Vec::new(),
            auto_backup_on: Vec::new(),
            notify_only_on_failure: false,
            interval_minutes: None,
            keep_backups: 0,
            max_backup_bytes: 0,
            compress_backups: true,
            restore_paths: Vec::new(),
            realtime_learning: true,
            game_paths: IndexMap::new(),
            learned: IndexMap::new(),
            last_backups: IndexMap::new(),
            last_backup_at: None,
            last_backup_game: None,
            last_backup_path: None,
            last_error: None,
            extra: Extra::new(),
        }
    }
}

impl SavesSettings {
    pub fn mode(&self) -> SavesMode {
        SavesMode::parse(&self.mode)
    }

    /// This game's own automatic-backup override: `Some(true)` = always on,
    /// `Some(false)` = always off, `None` = follow `mode`.
    pub fn auto_backup_override(&self, runner: &str, app_name: &str) -> Option<bool> {
        let key = game_key(runner, app_name);
        if self.auto_backup_off.contains(&key) {
            Some(false)
        } else if self.auto_backup_on.contains(&key) {
            Some(true)
        } else {
            None
        }
    }

    /// Whether a session of this game ends with a backup.
    pub fn auto_backup_for(&self, runner: &str, app_name: &str) -> bool {
        match self.mode() {
            SavesMode::Off => false,
            SavesMode::Auto => self.auto_backup_override(runner, app_name).unwrap_or(true),
            SavesMode::Manual => self.auto_backup_override(runner, app_name) == Some(true),
        }
    }

    /// Whether automatic backups can run for at least one game.
    pub fn any_auto_backup(&self) -> bool {
        match self.mode() {
            SavesMode::Off => false,
            SavesMode::Auto => true,
            SavesMode::Manual => !self.auto_backup_on.is_empty(),
        }
    }

    /// Whether manual backups are allowed at all.
    pub fn manual_backup_allowed(&self) -> bool {
        self.mode() != SavesMode::Off
    }

    /// Time between backups while this game runs, when it gets any.
    pub fn periodic_interval_for(&self, runner: &str, app_name: &str) -> Option<std::time::Duration> {
        let minutes = self.interval_minutes.filter(|m| *m > 0)?;
        self.auto_backup_for(runner, app_name).then(|| std::time::Duration::from_secs(u64::from(minutes) * 60))
    }

    /// The save locations configured for a game, if any.
    pub fn game_paths_for(&self, runner: &str, app_name: &str) -> Option<&SavesGamePaths> {
        self.game_paths.get(&game_key(runner, app_name))
    }

    /// The save locations learned for a game.
    pub fn learned_for(&self, runner: &str, app_name: &str) -> &[LearnedSavePath] {
        self.learned.get(&game_key(runner, app_name)).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The latest successful backup recorded for a game.
    pub fn last_backup_for(&self, runner: &str, app_name: &str) -> Option<&GameLastBackup> {
        self.last_backups.get(&game_key(runner, app_name))
    }

    /// A learned location is used automatically after two sessions or when an
    /// engine feature proved it.
    pub fn learned_active(entry: &LearnedSavePath) -> bool {
        entry.sessions >= 2 || entry.verified
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn learned(sessions: u32, verified: bool) -> LearnedSavePath {
        LearnedSavePath { sessions, verified, ..Default::default() }
    }

    #[test]
    fn learned_locations_need_two_sessions_or_verification() {
        assert!(!SavesSettings::learned_active(&learned(0, false)));
        assert!(!SavesSettings::learned_active(&learned(1, false)));
        assert!(SavesSettings::learned_active(&learned(2, false)));
        assert!(SavesSettings::learned_active(&learned(10, false)));
        assert!(SavesSettings::learned_active(&learned(0, true)));
        assert!(SavesSettings::learned_active(&learned(1, true)));
    }

    #[test]
    fn auto_backup_for_respects_mode_and_per_game_overrides() {
        let mut s = SavesSettings::default();
        assert_eq!(s.mode(), SavesMode::Auto);
        assert!(s.auto_backup_for("sideload", "g"));
        assert!(s.manual_backup_allowed());
        assert!(s.any_auto_backup());

        s.auto_backup_off.push("sideload:g".into());
        assert!(!s.auto_backup_for("sideload", "g"));
        assert!(s.auto_backup_for("sideload", "other"));
        assert!(s.manual_backup_allowed());
        assert!(s.any_auto_backup());
        assert_eq!(s.auto_backup_override("sideload", "g"), Some(false));
        assert_eq!(s.auto_backup_override("sideload", "other"), None);

        let off = SavesSettings { mode: "off".into(), auto_backup_on: vec!["sideload:g".into()], ..Default::default() };
        assert!(!off.auto_backup_for("sideload", "g"));
        assert!(!off.manual_backup_allowed());
        assert!(!off.any_auto_backup());
        assert_eq!(off.auto_backup_override("sideload", "g"), Some(true));

        let mut manual = SavesSettings { mode: "manual".into(), ..Default::default() };
        assert!(!manual.auto_backup_for("sideload", "g"));
        assert!(manual.manual_backup_allowed());
        assert!(!manual.any_auto_backup());
        manual.auto_backup_on.push("sideload:g".into());
        assert!(manual.auto_backup_for("sideload", "g"));
        assert!(!manual.auto_backup_for("sideload", "other"));
        assert!(manual.any_auto_backup());

        let both =
            SavesSettings { auto_backup_on: vec!["sideload:g".into()], auto_backup_off: vec!["sideload:g".into()], ..Default::default() };
        assert_eq!(both.auto_backup_override("sideload", "g"), Some(false));
        assert!(!both.auto_backup_for("sideload", "g"));
    }

    #[test]
    fn periodic_interval_is_in_whole_minutes_and_follows_auto_backup() {
        let mut s = SavesSettings::default();
        assert_eq!(s.periodic_interval_for("sideload", "g"), None);
        s.interval_minutes = Some(0);
        assert_eq!(s.periodic_interval_for("sideload", "g"), None);
        s.interval_minutes = Some(5);
        assert_eq!(s.periodic_interval_for("sideload", "g"), Some(Duration::from_secs(300)));
        s.interval_minutes = Some(24 * 60);
        assert_eq!(s.periodic_interval_for("sideload", "g"), Some(Duration::from_secs(86_400)));
        s.auto_backup_off.push("sideload:g".into());
        assert_eq!(s.periodic_interval_for("sideload", "g"), None);
        s.mode = "off".into();
        assert_eq!(s.periodic_interval_for("sideload", "other"), None);
    }

    #[test]
    fn game_lookups_and_serde_defaults() {
        let s = SavesSettings::default();
        assert_eq!(s.mode(), SavesMode::Auto);
        assert!(s.realtime_learning);
        assert!(s.game_paths_for("sideload", "g").is_none());
        assert!(s.learned_for("sideload", "g").is_empty());
        assert!(s.last_backup_for("sideload", "g").is_none());

        let parsed: SavesSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed, SavesSettings::default());
        assert!(parsed.realtime_learning);
        assert_eq!(parsed.mode, "auto");

        let mut with_last = SavesSettings::default();
        with_last.last_backups.insert(
            "sideload:g".into(),
            GameLastBackup { at: "2026-01-01T00:00:00.000Z".into(), game: "Game".into(), path: "/backups/g".into(), ..Default::default() },
        );
        let value = serde_json::to_value(&with_last).unwrap();
        assert_eq!(value["lastBackups"]["sideload:g"]["at"], "2026-01-01T00:00:00.000Z");
        assert_eq!(value["lastBackups"]["sideload:g"]["game"], "Game");
        assert_eq!(value["lastBackups"]["sideload:g"]["path"], "/backups/g");
        let back: SavesSettings = serde_json::from_value(value).unwrap();
        assert_eq!(back, with_last);
        assert_eq!(back.last_backup_for("sideload", "g").map(|b| b.game.as_str()), Some("Game"));

        let custom = SavesSettings {
            realtime_learning: false,
            mode: "manual".into(),
            interval_minutes: Some(10),
            keep_backups: 10,
            max_backup_bytes: 500_000_000,
            compress_backups: false,
            ..Default::default()
        };
        let value = serde_json::to_value(&custom).unwrap();
        assert_eq!(value["realtimeLearning"], serde_json::json!(false));
        assert_eq!(value["mode"], "manual");
        assert_eq!(value["intervalMinutes"], 10);
        assert_eq!(value["keepBackups"], 10);
        assert_eq!(value["maxBackupBytes"], 500_000_000);
        assert_eq!(value["compressBackups"], serde_json::json!(false));
        let back: SavesSettings = serde_json::from_value(value).unwrap();
        assert_eq!(back, custom);

        let value = serde_json::to_value(SavesSettings::default()).unwrap();
        assert!(value.get("realtimeLearning").is_none());
        assert!(value.get("intervalMinutes").is_none());
        assert!(value.get("keepBackups").is_none());
        assert!(value.get("maxBackupBytes").is_none());
        assert!(value.get("compressBackups").is_none());
        assert!(value.get("lastBackups").is_none());
        assert_eq!(value["mode"], "auto");
        assert_eq!(SavesSettings::default().keep_backups, 0);
        assert_eq!(SavesSettings::default().max_backup_bytes, 0);
        assert!(SavesSettings::default().compress_backups);

        let learned: LearnedSavePath = serde_json::from_str("{}").unwrap();
        assert_eq!(learned, LearnedSavePath::default());
        assert_eq!(learned.sessions, 0);
        assert!(!learned.verified);
        assert!(learned.last_seen.is_none());

        assert_eq!(SavesMode::parse("manual"), SavesMode::Manual);
        assert_eq!(SavesMode::parse("off"), SavesMode::Off);
        assert_eq!(SavesMode::parse("auto"), SavesMode::Auto);
        assert_eq!(SavesMode::parse("bogus"), SavesMode::Auto);
        assert_eq!(SavesMode::Manual.as_str(), "manual");
    }

    #[test]
    fn registry_paths_default_empty_and_keep_unknown_fields() {
        let empty: SavesGamePaths = serde_json::from_str("{}").unwrap();
        assert!(empty.paths.is_empty());
        assert!(empty.registry.is_empty());
        let value = serde_json::to_value(&empty).unwrap();
        assert!(value.get("paths").is_none());
        assert!(value.get("registry").is_none());

        let parsed: SavesGamePaths = serde_json::from_str(r#"{"registry":[{"hive":"HKCU","path":"Software\\Game","keep":1}]}"#).unwrap();
        assert_eq!(parsed.registry.len(), 1);
        assert_eq!(parsed.registry[0].hive, "HKCU");
        assert_eq!(parsed.registry[0].path, r"Software\Game");
        assert_eq!(parsed.registry[0].extra["keep"], 1);
        let round: SavesGamePaths = serde_json::from_value(serde_json::to_value(&parsed).unwrap()).unwrap();
        assert_eq!(round, parsed);
    }
}
