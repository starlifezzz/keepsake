//! Game details the UI shows: scan preview, resolved roots and helper paths.

use std::path::PathBuf;

use keepsake_saves::engine::backup::SavesGame;
use keepsake_saves::engine::roots;
use keepsake_saves::engine::scan::{self, ScannedFile};
use keepsake_saves::host::SavesHost;

/// The resolved roots of a game, as shown on its detail panel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameRootsSummary {
    pub install: Option<String>,
    pub prefix: Option<String>,
    pub userdata: Option<String>,
    pub windows_game: bool,
    pub dedicated_prefix: bool,
}

/// The files a backup would currently collect for `game`.
pub fn scan_preview(host: &dyn SavesHost, game: &SavesGame) -> Vec<ScannedFile> {
    let cfg = host.load_saves_settings().unwrap_or_default();
    let roots = roots::game_roots(host, game);
    scan::scan_game(host, game, &roots, &cfg)
}

/// The resolved install, prefix and userdata folders of a game.
pub fn roots_summary(host: &dyn SavesHost, game: &SavesGame) -> GameRootsSummary {
    let roots = roots::game_roots(host, game);
    GameRootsSummary {
        install: roots.install,
        prefix: roots.prefix,
        userdata: roots.userdata,
        windows_game: roots.windows_game,
        dedicated_prefix: roots.dedicated_prefix,
    }
}

/// Where new backups go, including the legacy Ludusavi fallback the engine uses.
pub fn backup_root_path(host: &dyn SavesHost) -> PathBuf {
    let cfg = host.load_saves_settings().unwrap_or_default();
    roots::backup_root(&host.data_root(), &cfg, &host.home())
}

/// Where restore undo copies are kept.
pub fn undo_root(host: &dyn SavesHost) -> PathBuf {
    host.data_root().join("restore-undo")
}

/// Whether a Steam game is running: on Linux the game process carries an
/// `AppId=<app_id>` argument. On Windows this always reports `false` (not
/// checked in this version).
#[cfg(not(windows))]
pub fn steam_game_running(app_id: &str) -> bool {
    let wanted = format!("AppId={app_id}");
    let Ok(entries) = std::fs::read_dir("/proc") else { return false };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path().join("cmdline")) else { continue };
        if bytes.split(|b| *b == 0).any(|arg| arg == wanted.as_bytes()) {
            return true;
        }
    }
    false
}

#[cfg(windows)]
pub fn steam_game_running(_app_id: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{add_manual, ManualGame};
    use crate::paths::HostEnv;
    use crate::KeepsakeHost;
    use keepsake_saves::config::{SavesPath, SavesSettings};
    use keepsake_saves::host::SavesHost;

    #[test]
    fn scan_preview_lists_configured_files_and_roots_follow_the_manual_game() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let install = dir.path().join("games").join("MyGame");
        std::fs::create_dir_all(&install).unwrap();
        let env = HostEnv::new(dir.path().join("data"), &home, None);
        let saved = add_manual(
            &env,
            ManualGame { title: "My Game".into(), install_path: Some(install.to_string_lossy().into_owned()), ..Default::default() },
        )
        .unwrap();

        let mut settings = SavesSettings::default();
        settings.game_paths.insert(
            format!("manual:{}", saved.app_name),
            keepsake_saves::config::SavesGamePaths {
                paths: vec![SavesPath { root: "home".into(), path: "saves/MyGame".into(), ..Default::default() }],
                ..Default::default()
            },
        );
        std::fs::create_dir_all(home.join("saves").join("MyGame")).unwrap();
        let save_file = home.join("saves").join("MyGame").join("slot1.sav");
        std::fs::write(&save_file, b"data").unwrap();
        std::fs::create_dir_all(env.data_root.clone()).unwrap();
        crate::settings::save(&env, &settings).unwrap();

        let host = KeepsakeHost::new(env);
        let game = keepsake_saves::engine::backup::SavesGame {
            app_name: saved.app_name.clone(),
            title: saved.title.clone(),
            runner: "manual".into(),
            steam_app_id: None,
        };

        let summary = roots_summary(&host, &game);
        assert_eq!(summary.install.as_deref(), Some(install.to_string_lossy().as_ref()));
        assert!(!summary.windows_game);

        let files = scan_preview(&host, &game);
        assert!(files.iter().any(|file| file.path == save_file && file.root == "home"), "files: {files:?}");

        assert!(backup_root_path(&host).ends_with("data/saves"));
        assert!(undo_root(&host).ends_with("data/restore-undo"));
    }

    #[test]
    fn unknown_app_id_is_not_running() {
        assert!(!steam_game_running("999999999999999999"));
    }
}
