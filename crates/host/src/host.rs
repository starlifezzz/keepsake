//! The `SavesHost` implementation backed by the desktop data folder.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use keepsake_saves::config::{game_key, SavesSettings};
use keepsake_saves::engine::backup::SavesGame;
use keepsake_saves::engine::registry::RegistryBackend;
use keepsake_saves::engine::roots;
use keepsake_saves::host::{BackupRecord, LearnedObservation, LocalMetaInfo, SavesHost, SideloadInfo, SteamData};
use keepsake_saves::model::Manifest;

#[cfg(not(windows))]
use keepsake_saves::engine::registry::WineRegistry;

use crate::detail::{roots_summary, GameRootsSummary};
use crate::discover;
use crate::legendary;
use crate::library::{self, ManualGame};
use crate::manifest::{ManifestCache, ManifestRefreshOutcome, ManifestStatus};
use crate::paths::HostEnv;
use crate::settings;
use crate::steam;
#[cfg(windows)]
use crate::windows_registry::WindowsRegistry;

/// The desktop host: paths, settings, manual games, Steam detection and the
/// manifest cache.
pub struct KeepsakeHost {
    env: HostEnv,
    manifest: ManifestCache,
}

impl KeepsakeHost {
    pub fn new(env: HostEnv) -> Self {
        let manifest = ManifestCache::new(&env.data_root);
        Self { env, manifest }
    }

    pub fn env(&self) -> &HostEnv {
        &self.env
    }

    /// Steam games plus manual games (games found in configured library
    /// folders are merged into the manual list first), sorted for display.
    pub fn list_games(&self) -> Result<Vec<SavesGame>> {
        let manifest = &self.manifest;
        discover::refresh_library_games(&self.env, || manifest.cached())?;
        library::list_games(&self.env)
    }

    /// The cached manifest status for the settings page.
    pub fn manifest_status(&self) -> ManifestStatus {
        self.manifest.status()
    }

    /// Refreshes the manifest over the network (blocking; call from a worker).
    pub fn refresh_manifest(&self, force: bool) -> Result<ManifestRefreshOutcome> {
        self.manifest.refresh(force)
    }

    /// Refreshes the manifest with a custom fetcher (tests).
    pub fn refresh_manifest_with(
        &self,
        fetcher: &dyn keepsake_saves::resolver::manifest::ManifestFetcher,
        now: chrono::DateTime<chrono::Utc>,
        force: bool,
    ) -> Result<ManifestRefreshOutcome> {
        self.manifest.refresh_with(fetcher, now, force)
    }

    /// Resolved folder summary of a game.
    pub fn roots_summary(&self, game: &SavesGame) -> GameRootsSummary {
        roots_summary(self, game)
    }
}

fn normalize_prefix(value: &str) -> String {
    let trimmed = value.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() && !value.is_empty() {
        value.to_string()
    } else {
        trimmed.to_string()
    }
}

impl SavesHost for KeepsakeHost {
    fn home(&self) -> String {
        self.env.home.to_string_lossy().into_owned()
    }

    fn exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }

    fn data_root(&self) -> PathBuf {
        self.env.data_root.clone()
    }

    fn load_saves_settings(&self) -> Result<SavesSettings> {
        settings::load(&self.env)
    }

    fn local_meta(&self, app_name: &str) -> LocalMetaInfo {
        let trimmed = app_name.trim();
        if !trimmed.is_empty()
            && trimmed.bytes().all(|byte| byte.is_ascii_digit())
            && steam::steam_data(&self.env, trimmed).install.is_some()
        {
            return LocalMetaInfo { steam_app_id: Some(trimmed.to_string()), ..Default::default() };
        }
        LocalMetaInfo::default()
    }

    fn sideload(&self, game: &SavesGame) -> Option<SideloadInfo> {
        if game.runner != "manual" {
            return None;
        }
        let manual = library::find_manual(&self.env, &game.app_name).ok().flatten()?;
        Some(sideload_info(&manual))
    }

    fn legendary_install_path(&self, game: &SavesGame) -> Option<String> {
        legendary::install_path(&self.env, &game.runner, &game.app_name)
    }

    fn steam_data(&self, steam_app_id: &str) -> SteamData {
        steam::steam_data(&self.env, steam_app_id)
    }

    fn configured_wine_prefix(&self, app_name: &str) -> Option<String> {
        let manual = library::find_manual(&self.env, app_name).ok().flatten()?;
        manual.wine_prefix.map(|value| value.trim().to_string()).filter(|value| !value.is_empty())
    }

    fn shared_wine_prefixes(&self, home: &str) -> Vec<String> {
        let mut out = vec![Path::new(home).join(".wine").to_string_lossy().into_owned()];
        let Ok(games) = library::load_manual(&self.env) else { return out };
        let mut counted: Vec<(String, usize)> = Vec::new();
        for game in &games {
            let Some(raw) = game.wine_prefix.as_deref().map(str::trim).filter(|value| !value.is_empty()) else { continue };
            let Some(expanded) = roots::expand_home(raw, home) else { continue };
            let normalized = normalize_prefix(&expanded);
            if let Some((_, count)) = counted.iter_mut().find(|(path, _)| *path == normalized) {
                *count += 1;
            } else {
                counted.push((normalized, 1));
            }
        }
        for (path, count) in counted {
            if count >= 2 && !out.contains(&path) {
                out.push(path);
            }
        }
        out
    }

    fn epic_save_path(&self, app_name: &str) -> Option<String> {
        legendary::save_path(&self.env, app_name)
    }

    fn game_config_save_locations(&self, app_name: &str, home: &str) -> Vec<String> {
        legendary::game_config_save_locations(&self.env, app_name, home)
    }

    fn record_saves_backup(&self, record: &BackupRecord) -> Result<()> {
        settings::record_backup(&self.env, record)
    }

    fn cleanup_learned_noise(&self) -> Result<usize> {
        settings::cleanup_learned_noise(&self.env)
    }

    fn record_learned_saves(&self, runner: &str, app_name: &str, observations: &[LearnedObservation]) -> Result<()> {
        settings::record_learned(&self.env, runner, app_name, observations, false).map(|_| ())
    }

    fn import_learned_saves(&self, runner: &str, app_name: &str, observations: &[LearnedObservation]) -> Result<usize> {
        settings::record_learned(&self.env, runner, app_name, observations, true)
    }

    #[cfg(not(windows))]
    fn registry_backend(&self, game: &SavesGame) -> Option<Arc<dyn RegistryBackend>> {
        let roots = roots::game_roots(self, game);
        let prefix = roots.prefix?;
        if !Path::new(&prefix).exists() {
            return None;
        }
        Some(Arc::new(WineRegistry::new(prefix)))
    }

    #[cfg(windows)]
    fn registry_backend(&self, _game: &SavesGame) -> Option<Arc<dyn RegistryBackend>> {
        Some(Arc::new(WindowsRegistry::new()))
    }

    fn save_manifest(&self) -> Option<Arc<Manifest>> {
        self.manifest.cached()
    }
}

fn sideload_info(manual: &ManualGame) -> SideloadInfo {
    let folder_name = manual
        .install_path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| Path::new(value).file_name())
        .map(|name| name.to_string_lossy().into_owned());
    SideloadInfo {
        install_path: manual.install_path.clone(),
        folder_name,
        executable: manual.executable.clone(),
        platform: manual.platform.clone(),
    }
}

/// The key used for a game in `settings.json`.
pub fn key_of(game: &SavesGame) -> String {
    game_key(&game.runner, &game.app_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use keepsake_saves::engine::backup::SavesGame;
    use keepsake_saves::host::SavesHost;
    use std::fs;

    fn host() -> (tempfile::TempDir, KeepsakeHost) {
        let dir = tempfile::tempdir().unwrap();
        let env = HostEnv::new(dir.path().join("data"), dir.path().join("home"), None);
        (dir, KeepsakeHost::new(env))
    }

    fn steam_game() -> SavesGame {
        SavesGame { app_name: "10".into(), title: "Game".into(), runner: "steam".into(), steam_app_id: Some("10".into()) }
    }

    #[test]
    fn sideload_and_wine_prefix_follow_manual_games() {
        let (dir, host) = host();
        let install = dir.path().join("games").join("Demo");
        fs::create_dir_all(&install).unwrap();
        let prefix = dir.path().join("prefixes").join("demo");
        fs::create_dir_all(prefix.join("drive_c")).unwrap();

        let manual = library::add_manual(
            &host.env,
            ManualGame {
                title: "Demo".into(),
                install_path: Some(install.to_string_lossy().into_owned()),
                executable: Some("demo.exe".into()),
                platform: Some("windows".into()),
                wine_prefix: Some(prefix.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        let game = library::manual_to_saves(&manual);

        let info = host.sideload(&game).expect("sideload info");
        assert_eq!(info.install_path.as_deref(), Some(install.to_string_lossy().as_ref()));
        assert_eq!(info.folder_name.as_deref(), Some("Demo"));
        assert_eq!(info.platform.as_deref(), Some("windows"));
        assert!(host.sideload(&steam_game()).is_none());
        assert_eq!(host.configured_wine_prefix(&manual.app_name).as_deref(), Some(prefix.to_string_lossy().as_ref()));
        assert_eq!(host.configured_wine_prefix("missing"), None);
        assert_eq!(host.local_meta("any"), LocalMetaInfo::default());
        assert_eq!(host.legendary_install_path(&game), None);
        assert_eq!(host.epic_save_path("any"), None);
        assert!(host.game_config_save_locations("any", &host.home()).is_empty());
    }

    #[test]
    fn shared_prefixes_include_default_wine_and_prefixes_used_twice() {
        let (dir, host) = host();
        let home = host.home();
        let shared_prefix = dir.path().join("prefixes").join("shared");
        let shared = shared_prefix.to_string_lossy().into_owned();
        let once = dir.path().join("prefixes").join("once").to_string_lossy().into_owned();

        assert_eq!(host.shared_wine_prefixes(&home), vec![Path::new(&home).join(".wine").to_string_lossy().into_owned()]);

        library::add_manual(&host.env, ManualGame { title: "A".into(), wine_prefix: Some(shared.clone()), ..Default::default() }).unwrap();
        library::add_manual(&host.env, ManualGame { title: "B".into(), wine_prefix: Some(format!("{shared}/")), ..Default::default() })
            .unwrap();
        library::add_manual(&host.env, ManualGame { title: "C".into(), wine_prefix: Some(once.clone()), ..Default::default() }).unwrap();

        let shared_list = host.shared_wine_prefixes(&home);
        assert_eq!(shared_list.len(), 2, "{shared_list:?}");
        assert_eq!(shared_list[1], shared);
        assert!(!shared_list.contains(&once));
    }

    #[cfg(not(windows))]
    #[test]
    fn registry_backend_exists_only_when_the_prefix_exists() {
        let (dir, host) = host();
        let prefix = dir.path().join("prefixes").join("demo");
        fs::create_dir_all(prefix.join("drive_c")).unwrap();
        let manual = library::add_manual(
            &host.env,
            ManualGame { title: "Demo".into(), wine_prefix: Some(prefix.to_string_lossy().into_owned()), ..Default::default() },
        )
        .unwrap();
        let game = library::manual_to_saves(&manual);
        assert!(host.registry_backend(&game).is_some());

        let missing = directory_without_prefix(dir.path());
        let other = library::add_manual(
            &host.env,
            ManualGame { title: "Other".into(), wine_prefix: Some(missing.to_string_lossy().into_owned()), ..Default::default() },
        )
        .unwrap();
        assert!(host.registry_backend(&library::manual_to_saves(&other)).is_none());
    }

    #[cfg(not(windows))]
    fn directory_without_prefix(dir: &Path) -> PathBuf {
        let path = dir.join("missing-prefix");
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[cfg(windows)]
    #[test]
    fn registry_backend_uses_the_windows_registry() {
        let (_dir, host) = host();
        assert!(host.registry_backend(&steam_game()).is_some());
    }

    #[test]
    fn legendary_and_heroic_metadata_are_read_through_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let config = dir.path().join("config");
        fs::create_dir_all(&home).unwrap();
        let mut env = HostEnv::new(dir.path().join("data"), &home, None);
        env.config_home = Some(config.clone());
        let host = KeepsakeHost::new(env);

        let heroic = config.join("heroic");
        fs::create_dir_all(heroic.join("legendaryConfig").join("legendary")).unwrap();
        fs::write(
            heroic.join("legendaryConfig").join("legendary").join("installed.json"),
            r#"{"EpicGame": {"app_name": "EpicGame", "install_path": "/games/EpicGame", "save_path": "/saves/EpicGame"}}"#,
        )
        .unwrap();
        fs::create_dir_all(heroic.join("GamesConfig")).unwrap();
        fs::write(
            heroic.join("GamesConfig").join("EpicGame.json"),
            r#"{"EpicGame": {"savesPath": "/config/save", "gogSaves": [{"location": "/config/gog"}]}, "version": "v0"}"#,
        )
        .unwrap();

        let legendary =
            SavesGame { app_name: "EpicGame".into(), title: "Epic Game".into(), runner: "legendary".into(), steam_app_id: None };
        assert_eq!(host.legendary_install_path(&legendary).as_deref(), Some("/games/EpicGame"));
        assert_eq!(host.legendary_install_path(&steam_game()), None);
        assert_eq!(host.epic_save_path("EpicGame").as_deref(), Some("/saves/EpicGame"));
        assert_eq!(host.epic_save_path("other"), None);
        assert_eq!(host.game_config_save_locations("EpicGame", &host.home()), vec!["/config/save".to_string(), "/config/gog".to_string()]);
        assert!(host.game_config_save_locations("other", &host.home()).is_empty());
    }

    #[test]
    fn save_manifest_changes_with_the_cache_files() {
        let (_dir, host) = host();
        assert!(host.save_manifest().is_none());

        let mini = "\"Test Game\":\n  steam:\n    id: 1\n  files:\n    \"<home>/saves\":\n      tags:\n        - save\n";
        let mini_two = "\"Test Game\":\n  steam:\n    id: 1\n  files:\n    \"<home>/saves\":\n\"Second Game\":\n  steam:\n    id: 2\n";
        let dir = host.manifest.store().dir().to_path_buf();
        write_manifest_files(&dir, mini);

        assert_eq!(host.save_manifest().unwrap().len(), 1);
        write_manifest_files(&dir, mini_two);
        assert_eq!(host.save_manifest().unwrap().len(), 2);
    }

    fn write_manifest_files(dir: &Path, yaml: &str) {
        use sha2::{Digest, Sha256};
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("manifest.yaml"), yaml).unwrap();
        let digest = Sha256::digest(yaml.as_bytes());
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let meta = serde_json::json!({
            "url": keepsake_saves::resolver::manifest::MANIFEST_URL,
            "etag": null,
            "fetched_at": "2026-01-01T00:00:00Z",
            "sha256": hex,
        });
        fs::write(dir.join("manifest.meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
    }

    #[test]
    fn backup_recording_round_trips_through_settings() {
        let (_dir, host) = host();
        let game = steam_game();
        host.record_saves_backup(&BackupRecord {
            key: Some(key_of(&game)),
            at: Some("2026-01-01T00:00:00.000Z".into()),
            game: Some(game.title.clone()),
            path: Some("/tmp/backup".into()),
            error: None,
        })
        .unwrap();
        let settings = host.load_saves_settings().unwrap();
        assert_eq!(settings.last_backups[&key_of(&game)].at, "2026-01-01T00:00:00.000Z");
        assert_eq!(settings.mode, "manual");
    }
}
