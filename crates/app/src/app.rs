//! Keepsake application state and the background work loop.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use keepsake_host::detail::{self, GameRootsSummary};
use keepsake_host::discover;
use keepsake_host::library::{self, ManualGame};
use keepsake_host::manifest::{ManifestRefreshOutcome, ManifestStatus, RefreshState};
use keepsake_host::settings;
use keepsake_host::KeepsakeHost;
use keepsake_saves::config::{game_key, LearnedSavePath, SavesGamePaths, SavesMode, SavesPath, SavesSettings};
use keepsake_saves::engine::backup::{backup_for_game, BackupReason, SavesBackupResult, SavesGame};
use keepsake_saves::engine::list::{list_backups, BackupEntry};
use keepsake_saves::engine::manage;
use keepsake_saves::engine::manifest::game_folder;
use keepsake_saves::engine::restore::undo::{self, UndoRecord};
use keepsake_saves::engine::restore::{apply_restore, plan_restore, RestoreOutcome, RestorePlan};
use keepsake_saves::engine::scan::ScannedFile;

use crate::format;
use crate::session::{self, SessionEvent};
use crate::ui::strings;
use crate::ui::theme;

pub const ROOT_OPTIONS: [&str; 5] = ["prefix", "install", "userdata", "home", "absolute"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Games,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Error,
}

#[derive(Debug, Clone)]
pub struct StatusMessage {
    pub text: String,
    pub kind: StatusKind,
}

/// What the detail panel of the selected game shows.
#[derive(Debug, Clone, Default)]
pub struct GameDetail {
    pub key: String,
    pub roots: GameRootsSummary,
    pub scan: Vec<ScannedFile>,
    pub learned: Vec<LearnedSavePath>,
    pub backups: Vec<BackupEntry>,
    pub undo: Option<UndoRecord>,
}

/// Where a game launched from the app is in its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhase {
    Launching,
    Running,
    WaitingAfterExit,
}

/// A game launched from the app whose session is still being tracked.
#[derive(Debug, Clone)]
pub struct ActiveSession {
    pub phase: SessionPhase,
    pub started_at: Option<Instant>,
}

/// One editable row of the custom save locations editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomRow {
    pub root: String,
    pub path: String,
}

/// The settings page form, bound to the text fields before validation.
#[derive(Debug, Clone)]
pub struct SettingsForm {
    pub backup_path: String,
    /// `"auto"` | `"manual"` | `"off"`.
    pub mode: String,
    pub interval_minutes: String,
    pub realtime_learning: bool,
    pub notify_only_on_failure: bool,
    pub keep_backups: String,
    pub max_mb: String,
    pub compress_backups: bool,
    pub restore_paths: Vec<String>,
    pub library_roots: Vec<String>,
}

impl SettingsForm {
    pub fn from_settings(settings: &SavesSettings, library_roots: &[String]) -> Self {
        let mode = match settings.mode() {
            SavesMode::Auto => "auto",
            SavesMode::Manual => "manual",
            SavesMode::Off => "off",
        };
        Self {
            backup_path: settings.backup_path.clone(),
            mode: mode.to_string(),
            interval_minutes: settings.interval_minutes.map(|minutes| minutes.to_string()).unwrap_or_default(),
            realtime_learning: settings.realtime_learning,
            notify_only_on_failure: settings.notify_only_on_failure,
            keep_backups: settings.keep_backups.to_string(),
            max_mb: (settings.max_backup_bytes / (1024 * 1024)).to_string(),
            compress_backups: settings.compress_backups,
            restore_paths: settings.restore_paths.clone(),
            library_roots: library_roots.to_vec(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenameDialog {
    pub key: String,
    pub entry: BackupEntry,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct DeleteDialog {
    pub key: String,
    pub entry: BackupEntry,
}

#[derive(Debug, Clone)]
pub struct UndoDialog {
    pub key: String,
    pub record: UndoRecord,
}

/// The add/edit form of a manual game.
#[derive(Debug, Clone)]
pub struct ManualForm {
    pub editing: bool,
    pub app_name: String,
    pub title: String,
    pub install_path: String,
    pub executable: String,
    /// `""` | `"windows"` | `"linux"`.
    pub platform: String,
    pub wine_prefix: String,
    pub error: Option<String>,
}

impl ManualForm {
    pub fn blank() -> Self {
        Self {
            editing: false,
            app_name: String::new(),
            title: String::new(),
            install_path: String::new(),
            executable: String::new(),
            platform: String::new(),
            wine_prefix: String::new(),
            error: None,
        }
    }

    pub fn from_manual(game: &ManualGame) -> Self {
        Self {
            editing: true,
            app_name: game.app_name.clone(),
            title: game.title.clone(),
            install_path: game.install_path.clone().unwrap_or_default(),
            executable: game.executable.clone().unwrap_or_default(),
            platform: game.platform.clone().unwrap_or_default(),
            wine_prefix: game.wine_prefix.clone().unwrap_or_default(),
            error: None,
        }
    }

    pub fn to_manual(&self) -> ManualGame {
        ManualGame {
            app_name: self.app_name.clone(),
            title: self.title.trim().to_string(),
            install_path: normalize_optional(&self.install_path),
            executable: normalize_optional(&self.executable),
            platform: normalize_optional(&self.platform),
            wine_prefix: normalize_optional(&self.wine_prefix),
            discovered: false,
        }
    }
}

fn normalize_optional(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// The restore preview dialog: planning, then the editable plan.
pub enum RestoreDialog {
    Planning { key: String, game: SavesGame, entry: BackupEntry },
    Ready { key: String, game: SavesGame, plan: Box<RestorePlan>, running: bool },
}

/// Message sent from a worker thread back to the UI loop.
pub enum BgMsg {
    Games(Result<Vec<SavesGame>, String>),
    ManualList(Result<Vec<ManualGame>, String>),
    SettingsLoaded {
        result: Result<(SavesSettings, Vec<String>), String>,
        reset_form: bool,
    },
    Detail {
        key: String,
        roots: GameRootsSummary,
        scan: Vec<ScannedFile>,
        learned: Vec<LearnedSavePath>,
        backups: Vec<BackupEntry>,
        undo: Option<UndoRecord>,
    },
    Session(SessionEvent),
    Plan {
        key: String,
        backup_id: String,
        result: Result<(RestorePlan, bool), String>,
    },
    BackupDone {
        key: String,
        title: String,
        result: SavesBackupResult,
    },
    AutoBackupSaved {
        key: String,
        result: Result<(), String>,
    },
    RestoreDone {
        key: String,
        result: Result<RestoreOutcome, String>,
    },
    UndoDone {
        key: String,
        result: Result<usize, String>,
    },
    DeleteDone {
        key: String,
        result: Result<(), String>,
    },
    RenameDone {
        key: String,
        result: Result<(), String>,
    },
    LockDone {
        key: String,
        result: Result<(), String>,
    },
    CustomSaved {
        key: String,
        result: Result<(), String>,
    },
    SettingsSaved(Result<(), String>),
    ManifestDone {
        result: Result<ManifestRefreshOutcome, String>,
        forced: bool,
    },
    ManualSaved(Result<(), String>),
    ManualDeleted(Result<(), String>),
}

pub fn game_key_of(game: &SavesGame) -> String {
    game_key(&game.runner, &game.app_name)
}

impl KeepsakeApp {
    /// Source label shown for a game: auto-discovered games read `目录`.
    pub fn game_source_label(&self, game: &SavesGame) -> String {
        let discovered =
            game.runner == "manual" && self.manual_games.iter().any(|entry| entry.app_name == game.app_name && entry.discovered);
        format::source_label_for(&game.runner, discovered)
    }
}

pub fn custom_rows_from_settings(settings: &SavesSettings, game: &SavesGame) -> Vec<CustomRow> {
    settings
        .game_paths_for(&game.runner, &game.app_name)
        .map(|paths| paths.paths.iter().map(|path| CustomRow { root: path.root.clone(), path: path.path.clone() }).collect())
        .unwrap_or_default()
}

fn apply_custom_paths(settings: &mut SavesSettings, game: &SavesGame, rows: &[CustomRow]) {
    let key = game_key(&game.runner, &game.app_name);
    if rows.is_empty() {
        if let Some(existing) = settings.game_paths.get_mut(&key) {
            existing.paths.clear();
        }
        let remove = settings
            .game_paths
            .get(&key)
            .map(|existing| existing.paths.is_empty() && existing.registry.is_empty() && existing.extra.is_empty())
            .unwrap_or(false);
        if remove {
            settings.game_paths.shift_remove(&key);
        }
        return;
    }
    let paths: Vec<SavesPath> = rows
        .iter()
        .map(|row| SavesPath { root: row.root.trim().to_string(), path: row.path.trim().to_string(), extra: Default::default() })
        .collect();
    match settings.game_paths.get_mut(&key) {
        Some(existing) => existing.paths = paths,
        None => {
            settings.game_paths.insert(key, SavesGamePaths { paths, registry: Vec::new(), extra: Default::default() });
        }
    }
}

fn load_detail_data(host: &KeepsakeHost, game: &SavesGame) -> GameDetail {
    let key = game_key_of(game);
    let roots = host.roots_summary(game);
    let scan = detail::scan_preview(host, game);
    let learned = settings::load(host.env()).map(|s| s.learned_for(&game.runner, &game.app_name).to_vec()).unwrap_or_default();
    let backups = list_backups(host, game);
    let undo = undo::latest(&detail::undo_root(host), &game.app_name);
    GameDetail { key, roots, scan, learned, backups, undo }
}

pub struct KeepsakeApp {
    pub host: Arc<KeepsakeHost>,
    tx: Sender<BgMsg>,
    rx: Receiver<BgMsg>,
    pub tab: Tab,
    boot_active: bool,
    boot_started: Instant,
    pub settings: SavesSettings,
    pub settings_error: Option<String>,
    pub settings_form: SettingsForm,
    pub manual_games: Vec<ManualGame>,
    pub manual_error: Option<String>,
    pub games: Vec<SavesGame>,
    pub games_loading: bool,
    /// Set when a refresh is requested while `games_loading` is still true.
    games_pending: bool,
    pub games_error: Option<String>,
    pub search: String,
    pub selected: Option<String>,
    pub detail: Option<GameDetail>,
    pub detail_loading: bool,
    pub sessions: HashMap<String, ActiveSession>,
    pub custom_rows: Vec<CustomRow>,
    pub busy: Option<&'static str>,
    pub status: Option<StatusMessage>,
    pub manifest_status: ManifestStatus,
    pub manifest_refreshing: bool,
    pub manifest_message: Option<StatusMessage>,
    pub restore: Option<RestoreDialog>,
    pub restore_result: Option<RestoreOutcome>,
    pub rename: Option<RenameDialog>,
    pub delete: Option<DeleteDialog>,
    pub undo_confirm: Option<UndoDialog>,
    pub manual_delete: Option<ManualGame>,
    pub manual_form: Option<ManualForm>,
}

impl KeepsakeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, host: Arc<KeepsakeHost>) -> Self {
        theme::apply(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();
        let loaded = settings::load(host.env()).and_then(|settings| {
            let roots = discover::load_roots(host.env())?;
            Ok((settings, roots))
        });
        let (settings, library_roots, settings_error) = match loaded {
            Ok((settings, roots)) => (settings, roots, None),
            Err(error) => (settings::default_settings(), Vec::new(), Some(format!("{error:#}"))),
        };
        let (manual_games, manual_error) = match library::load_manual(host.env()) {
            Ok(games) => (games, None),
            Err(error) => (Vec::new(), Some(format!("{error:#}"))),
        };
        let manifest_status = host.manifest_status();
        let mut app = Self {
            host,
            tx,
            rx,
            tab: Tab::Games,
            boot_active: true,
            boot_started: Instant::now(),
            settings_form: SettingsForm::from_settings(&settings, &library_roots),
            settings,
            settings_error,
            manual_games,
            manual_error,
            games: Vec::new(),
            games_loading: false,
            games_pending: false,
            games_error: None,
            search: String::new(),
            selected: None,
            detail: None,
            detail_loading: false,
            sessions: HashMap::new(),
            custom_rows: Vec::new(),
            busy: None,
            status: None,
            manifest_status,
            manifest_refreshing: false,
            manifest_message: None,
            restore: None,
            restore_result: None,
            rename: None,
            delete: None,
            undo_confirm: None,
            manual_delete: None,
            manual_form: None,
        };
        app.spawn_games(&cc.egui_ctx);
        app.spawn_manifest_refresh(&cc.egui_ctx, false);
        app
    }

    pub fn set_info(&mut self, text: impl Into<String>) {
        self.status = Some(StatusMessage { text: text.into(), kind: StatusKind::Info });
    }

    pub fn set_error(&mut self, text: impl Into<String>) {
        self.status = Some(StatusMessage { text: text.into(), kind: StatusKind::Error });
    }

    pub fn selected_game(&self) -> Option<SavesGame> {
        let key = self.selected.as_deref()?;
        self.games.iter().find(|game| game_key_of(game) == key).cloned()
    }

    fn spawn_task<F>(&self, ctx: &egui::Context, task: F)
    where
        F: FnOnce() -> BgMsg + Send + 'static,
    {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let message = task();
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    pub fn spawn_games(&mut self, ctx: &egui::Context) {
        if self.games_loading {
            self.games_pending = true;
            return;
        }
        self.games_loading = true;
        let host = self.host.clone();
        self.spawn_task(ctx, move || {
            let result = host.list_games().map_err(|error| format!("{error:#}"));
            BgMsg::Games(result)
        });
    }

    pub fn spawn_manual_list(&mut self, ctx: &egui::Context) {
        let host = self.host.clone();
        self.spawn_task(ctx, move || {
            let result = library::load_manual(host.env()).map_err(|error| format!("{error:#}"));
            BgMsg::ManualList(result)
        });
    }

    pub fn spawn_settings_reload(&mut self, ctx: &egui::Context, reset_form: bool) {
        let host = self.host.clone();
        self.spawn_task(ctx, move || {
            let result = settings::load(host.env())
                .and_then(|settings| {
                    let roots = discover::load_roots(host.env())?;
                    Ok((settings, roots))
                })
                .map_err(|error| format!("{error:#}"));
            BgMsg::SettingsLoaded { result, reset_form }
        });
    }

    pub fn spawn_manifest_refresh(&mut self, ctx: &egui::Context, force: bool) {
        if self.manifest_refreshing {
            return;
        }
        self.manifest_refreshing = true;
        if force {
            self.manifest_message = None;
        }
        let host = self.host.clone();
        self.spawn_task(ctx, move || {
            let result = host.refresh_manifest(force).map_err(|error| format!("{error:#}"));
            BgMsg::ManifestDone { result, forced: force }
        });
    }

    pub fn spawn_detail(&mut self, ctx: &egui::Context, game: SavesGame) {
        let key = game_key_of(&game);
        self.detail_loading = true;
        let host = self.host.clone();
        self.spawn_task(ctx, move || {
            let detail = load_detail_data(&host, &game);
            BgMsg::Detail {
                key,
                roots: detail.roots,
                scan: detail.scan,
                learned: detail.learned,
                backups: detail.backups,
                undo: detail.undo,
            }
        });
    }

    pub fn select_game(&mut self, game: &SavesGame, ctx: &egui::Context) {
        let key = game_key_of(game);
        let changed = self.selected.as_deref() != Some(key.as_str());
        if changed {
            self.selected = Some(key);
            self.detail = None;
            self.custom_rows = custom_rows_from_settings(&self.settings, game);
        }
        self.spawn_detail(ctx, game.clone());
    }

    fn refresh_selected_detail(&mut self, ctx: &egui::Context) {
        if let Some(game) = self.selected_game() {
            self.spawn_detail(ctx, game);
        }
    }

    fn refresh_detail_for(&mut self, ctx: &egui::Context, key: &str) {
        if self.selected.as_deref() == Some(key) {
            self.refresh_selected_detail(ctx);
        }
    }

    pub fn start_launch(&mut self, ctx: &egui::Context, game: SavesGame) {
        let key = game_key_of(&game);
        if self.sessions.contains_key(&key) {
            self.set_info(strings::GAME_RUNNING);
            return;
        }
        match session::spawn(self.host.clone(), game, self.tx.clone(), ctx.clone()) {
            Ok(()) => {
                self.sessions.insert(key, ActiveSession { phase: SessionPhase::Launching, started_at: None });
                self.status = None;
            }
            Err(error) => self.set_error(format!("{}：{error}", strings::LAUNCH_FAILED)),
        }
    }

    pub fn start_set_auto_backup(&mut self, ctx: &egui::Context, game: SavesGame, enabled: bool) {
        if self.busy.is_some() {
            return;
        }
        if self.settings_error.is_some() {
            self.set_error(strings::SETTINGS_FILE_INVALID);
            return;
        }
        let key = game_key_of(&game);
        let host = self.host.clone();
        self.busy = Some(strings::SETTINGS_SAVING);
        self.status = None;
        self.spawn_task(ctx, move || {
            let env = host.env().clone();
            let result = settings::update(&env, move |settings| {
                let entry_key = game_key(&game.runner, &game.app_name);
                settings.auto_backup_off.retain(|entry| entry != &entry_key);
                settings.auto_backup_on.retain(|entry| entry != &entry_key);
                if !enabled {
                    settings.auto_backup_off.push(entry_key);
                } else if settings.mode() == SavesMode::Manual {
                    settings.auto_backup_on.push(entry_key);
                }
                Ok(())
            })
            .map(|_| ())
            .map_err(|error| format!("{error:#}"));
            BgMsg::AutoBackupSaved { key, result }
        });
    }

    pub fn start_backup(&mut self, ctx: &egui::Context, game: SavesGame) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(strings::BACKUP_RUNNING);
        self.status = None;
        let key = game_key_of(&game);
        let title = game.title.clone();
        let host = self.host.clone();
        self.spawn_task(ctx, move || {
            let result = backup_for_game(host.as_ref(), &game, BackupReason::Manual);
            BgMsg::BackupDone { key, title, result }
        });
    }

    pub fn start_restore_plan(&mut self, ctx: &egui::Context, game: SavesGame, entry: BackupEntry) {
        let key = game_key_of(&game);
        let backup_id = entry.id.clone();
        self.restore = Some(RestoreDialog::Planning { key: key.clone(), game: game.clone(), entry: entry.clone() });
        let host = self.host.clone();
        self.spawn_task(ctx, move || {
            let result = plan_restore(host.as_ref(), &game, &entry).map(|plan| {
                let running = game.steam_app_id.as_deref().map(detail::steam_game_running).unwrap_or(false);
                (plan, running)
            });
            BgMsg::Plan { key, backup_id, result }
        });
    }

    pub fn start_restore(&mut self, ctx: &egui::Context, key: String, game: SavesGame, plan: Box<RestorePlan>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(strings::RESTORE_RUNNING);
        self.status = None;
        self.restore = None;
        let host = self.host.clone();
        let app_name = game.app_name.clone();
        let title = game.title.clone();
        self.spawn_task(ctx, move || {
            let undo_root = detail::undo_root(host.as_ref());
            let backup_root = detail::backup_root_path(host.as_ref());
            let pre_restore_dir = backup_root.join(game_folder(&title, &app_name));
            let result =
                apply_restore(&plan, &undo_root, &app_name, Some(&pre_restore_dir)).map_err(|error| format::restore_error_message(&error));
            BgMsg::RestoreDone { key, result }
        });
    }

    pub fn start_undo(&mut self, ctx: &egui::Context, key: String, record: UndoRecord) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(strings::UNDO_RUNNING);
        self.status = None;
        self.undo_confirm = None;
        self.spawn_task(ctx, move || {
            let result = undo::undo(&record).map_err(|error| format!("{error:#}"));
            BgMsg::UndoDone { key, result }
        });
    }

    pub fn start_delete(&mut self, ctx: &egui::Context, key: String, entry: BackupEntry) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(strings::DELETE_RUNNING);
        self.status = None;
        self.delete = None;
        self.spawn_task(ctx, move || {
            let result = manage::delete_backup(&entry).map_err(|error| format::manage_error_message(&error));
            BgMsg::DeleteDone { key, result }
        });
    }

    pub fn start_rename(&mut self, ctx: &egui::Context, key: String, entry: BackupEntry, text: String) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(strings::RENAME_RUNNING);
        self.status = None;
        self.rename = None;
        self.spawn_task(ctx, move || {
            let result = manage::set_name(&entry, &text).map_err(|error| format::manage_error_message(&error));
            BgMsg::RenameDone { key, result }
        });
    }

    pub fn start_toggle_lock(&mut self, ctx: &egui::Context, key: String, entry: BackupEntry) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(strings::LOCK_RUNNING);
        self.status = None;
        let locked = !entry.locked;
        self.spawn_task(ctx, move || {
            let result = manage::set_locked(&entry, locked).map_err(|error| format::manage_error_message(&error));
            BgMsg::LockDone { key, result }
        });
    }

    pub fn start_save_custom(&mut self, ctx: &egui::Context, game: SavesGame) {
        if self.busy.is_some() {
            return;
        }
        if self.settings_error.is_some() {
            self.set_error(strings::SETTINGS_FILE_INVALID);
            return;
        }
        for (index, row) in self.custom_rows.iter().enumerate() {
            if let Err(error) = format::validate_path_entry(&row.root, &row.path) {
                self.set_error(strings::row_error(index, error.message()));
                return;
            }
        }
        let rows = self.custom_rows.clone();
        let key = game_key_of(&game);
        let host = self.host.clone();
        self.busy = Some(strings::CUSTOM_PATHS_SAVING);
        self.status = None;
        self.spawn_task(ctx, move || {
            let env = host.env().clone();
            let result = settings::update(&env, |settings| {
                apply_custom_paths(settings, &game, &rows);
                Ok(())
            })
            .map_err(|error| format!("{error:#}"));
            BgMsg::CustomSaved { key, result }
        });
    }

    pub fn start_save_settings(&mut self, ctx: &egui::Context) {
        if self.busy.is_some() {
            return;
        }
        if self.settings_error.is_some() {
            self.set_error(strings::SETTINGS_FILE_INVALID);
            return;
        }
        let keep: u32 = match self.settings_form.keep_backups.trim().parse() {
            Ok(value) => value,
            Err(_) => {
                self.set_error(strings::number_error(strings::SETTINGS_KEEP_BACKUPS_FIELD));
                return;
            }
        };
        let max_mb: u64 = match self.settings_form.max_mb.trim().parse() {
            Ok(value) => value,
            Err(_) => {
                self.set_error(strings::number_error(strings::SETTINGS_MAX_MB_FIELD));
                return;
            }
        };
        let Some(max_bytes) = max_mb.checked_mul(1024 * 1024) else {
            self.set_error(strings::number_error(strings::SETTINGS_MAX_MB_FIELD));
            return;
        };
        let interval_minutes = match self.settings_form.interval_minutes.trim() {
            "" => None,
            text => match text.parse::<u32>() {
                Ok(value) => (value > 0).then_some(value),
                Err(_) => {
                    self.set_error(strings::number_error(strings::SETTINGS_INTERVAL_FIELD));
                    return;
                }
            },
        };
        let form = self.settings_form.clone();
        let mode = match form.mode.as_str() {
            "auto" | "manual" | "off" => form.mode.clone(),
            _ => "manual".to_string(),
        };
        let realtime_learning = form.realtime_learning;
        let notify_only_on_failure = form.notify_only_on_failure;
        let restore_paths: Vec<String> =
            form.restore_paths.iter().map(|path| path.trim().to_string()).filter(|path| !path.is_empty()).collect();
        let library_roots = form.library_roots.clone();
        let host = self.host.clone();
        self.busy = Some(strings::SETTINGS_SAVING);
        self.status = None;
        self.spawn_task(ctx, move || {
            let env = host.env().clone();
            let result = discover::save_roots(&env, &library_roots)
                .and_then(|_| {
                    settings::update(&env, move |settings| {
                        settings.backup_path = form.backup_path.trim().to_string();
                        settings.mode = mode;
                        settings.interval_minutes = interval_minutes;
                        settings.realtime_learning = realtime_learning;
                        settings.notify_only_on_failure = notify_only_on_failure;
                        settings.keep_backups = keep;
                        settings.max_backup_bytes = max_bytes;
                        settings.compress_backups = form.compress_backups;
                        settings.restore_paths = restore_paths;
                        Ok(())
                    })
                })
                .map(|_| ())
                .map_err(|error| format!("{error:#}"));
            BgMsg::SettingsSaved(result)
        });
    }

    pub fn start_manual_save(&mut self, ctx: &egui::Context, form: ManualForm, editing: bool) {
        if self.busy.is_some() {
            return;
        }
        let game = form.to_manual();
        if game.title.is_empty() {
            if let Some(open) = &mut self.manual_form {
                open.error = Some(strings::MANUAL_TITLE_REQUIRED.into());
            }
            return;
        }
        if let Some(open) = &mut self.manual_form {
            open.error = None;
        }
        let host = self.host.clone();
        self.busy = Some(strings::MANUAL_SAVING);
        self.status = None;
        self.spawn_task(ctx, move || {
            let env = host.env();
            let result = if editing { library::update_manual(env, game) } else { library::add_manual(env, game).map(|_| ()) }
                .map_err(|error| format!("{error:#}"));
            BgMsg::ManualSaved(result)
        });
    }

    pub fn start_manual_delete(&mut self, ctx: &egui::Context, game: ManualGame) {
        if self.busy.is_some() {
            return;
        }
        let host = self.host.clone();
        self.busy = Some(strings::DELETE_RUNNING);
        self.status = None;
        self.manual_delete = None;
        let app_name = game.app_name.clone();
        self.spawn_task(ctx, move || {
            let result = library::remove_manual(host.env(), &app_name).map(|_| ()).map_err(|error| format!("{error:#}"));
            BgMsg::ManualDeleted(result)
        });
    }

    fn report_auto_backup(&mut self, title: &str, result: &SavesBackupResult, notify_only_on_failure: bool) {
        if let Some(error) = &result.error {
            self.set_error(format!("{}（{title}）：{error}", strings::AUTO_BACKUP_FAILED));
        } else if let Some(reason) = &result.skipped_reason {
            if !notify_only_on_failure {
                self.set_info(strings::auto_backup_skipped(title, &format::skipped_reason_label(reason)));
            }
        } else if !result.warnings.is_empty() {
            let saved = result.files.unwrap_or(0) as usize;
            self.set_error(format!("{title}：{}", strings::backup_partial(saved, result.warnings.len())));
        } else if !notify_only_on_failure {
            let files = result.files.unwrap_or(0);
            let size = format::format_size(result.bytes.unwrap_or(0));
            self.set_info(strings::auto_backup_success(title, files, &size));
        }
    }

    fn handle_messages(&mut self, ctx: &egui::Context) {
        while let Ok(message) = self.rx.try_recv() {
            self.handle_message(ctx, message);
        }
    }

    fn handle_message(&mut self, ctx: &egui::Context, message: BgMsg) {
        match message {
            BgMsg::Games(result) => {
                self.games_loading = false;
                match result {
                    Ok(games) => {
                        self.games = games;
                        self.games_error = None;
                        let still_there =
                            self.selected.as_ref().map(|key| self.games.iter().any(|game| game_key_of(game) == *key)).unwrap_or(true);
                        if !still_there {
                            self.selected = None;
                            self.detail = None;
                            self.custom_rows.clear();
                        }
                        // Listing games may have added or removed discovered entries.
                        self.spawn_manual_list(ctx);
                    }
                    Err(error) => {
                        self.games_error = Some(error.clone());
                        self.set_error(error);
                    }
                }
                if self.games_pending {
                    self.games_pending = false;
                    self.spawn_games(ctx);
                }
            }
            BgMsg::ManualList(result) => match result {
                Ok(games) => {
                    self.manual_games = games;
                    self.manual_error = None;
                }
                Err(error) => {
                    self.manual_error = Some(error.clone());
                    self.set_error(error);
                }
            },
            BgMsg::SettingsLoaded { result, reset_form } => match result {
                Ok((settings, library_roots)) => {
                    self.settings = settings;
                    self.settings_error = None;
                    if reset_form {
                        self.settings_form = SettingsForm::from_settings(&self.settings, &library_roots);
                    }
                }
                Err(error) => {
                    if reset_form {
                        self.settings_error = Some(error);
                    }
                }
            },
            BgMsg::Detail { key, roots, scan, learned, backups, undo } => {
                if self.selected.as_deref() == Some(key.as_str()) {
                    self.detail_loading = false;
                    self.detail = Some(GameDetail { key, roots, scan, learned, backups, undo });
                }
            }
            BgMsg::Session(event) => match event {
                SessionEvent::Failed { key, title, error } => {
                    let _ = self.sessions.remove(&key);
                    self.set_error(format!("{}（{title}）：{error}", strings::LAUNCH_FAILED));
                    self.refresh_detail_for(ctx, &key);
                }
                SessionEvent::Running { key } => {
                    if let Some(session) = self.sessions.get_mut(&key) {
                        session.phase = SessionPhase::Running;
                        session.started_at = Some(Instant::now());
                    }
                }
                SessionEvent::Exited { key } => {
                    if let Some(session) = self.sessions.get_mut(&key) {
                        session.phase = SessionPhase::WaitingAfterExit;
                    }
                }
                SessionEvent::PeriodicBackup { key, title, result } => {
                    let notify_only = self.settings.notify_only_on_failure;
                    self.report_auto_backup(&title, &result, notify_only);
                    if result.ran || result.error.is_some() || !result.warnings.is_empty() {
                        self.spawn_settings_reload(ctx, false);
                        self.refresh_detail_for(ctx, &key);
                    }
                }
                SessionEvent::Finished { key, title, learned, backup } => {
                    let _ = self.sessions.remove(&key);
                    if learned > 0 {
                        self.set_info(strings::learned_count(&title, learned));
                    }
                    if let Some(result) = &backup {
                        let notify_only = self.settings.notify_only_on_failure;
                        self.report_auto_backup(&title, result, notify_only);
                    }
                    self.spawn_settings_reload(ctx, false);
                    self.refresh_detail_for(ctx, &key);
                }
            },
            BgMsg::Plan { key, backup_id, result } => {
                let applies = matches!(
                    &self.restore,
                    Some(RestoreDialog::Planning { key: plan_key, entry, .. }) if plan_key == &key && entry.id == backup_id
                );
                if applies {
                    match result {
                        Ok((plan, running)) => {
                            if let Some(RestoreDialog::Planning { key, game, .. }) = self.restore.take() {
                                self.restore = Some(RestoreDialog::Ready { key, game, plan: Box::new(plan), running });
                            }
                        }
                        Err(error) => {
                            self.restore = None;
                            self.set_error(format!("{}：{error}", strings::RESTORE_PLAN_FAILED));
                        }
                    }
                }
            }
            BgMsg::BackupDone { key, title, result } => {
                self.busy = None;
                if let Some(error) = &result.error {
                    self.set_error(format!("{}（{title}）：{error}", strings::BACKUP_FAILED));
                } else if let Some(reason) = &result.skipped_reason {
                    self.set_info(format!("{title}：{}", format::skipped_reason_label(reason)));
                } else if !result.warnings.is_empty() {
                    let saved = result.files.unwrap_or(0) as usize;
                    self.set_error(format!("{title}：{}", strings::backup_partial(saved, result.warnings.len())));
                } else {
                    let files = result.files.unwrap_or(0);
                    let size = format::format_size(result.bytes.unwrap_or(0));
                    self.set_info(format!("{title}：{}", strings::backup_success(files, &size)));
                }
                self.spawn_settings_reload(ctx, false);
                self.refresh_detail_for(ctx, &key);
            }
            BgMsg::AutoBackupSaved { key, result } => {
                self.busy = None;
                match result {
                    Ok(()) => self.set_info(strings::SETTINGS_SAVED),
                    Err(error) => self.set_error(format!("{}：{error}", strings::SETTINGS_SAVE_FAILED)),
                }
                self.spawn_settings_reload(ctx, false);
                self.refresh_detail_for(ctx, &key);
            }
            BgMsg::RestoreDone { key, result } => {
                self.busy = None;
                match result {
                    Ok(outcome) => {
                        if outcome.failed.is_empty() {
                            self.set_info(strings::RESTORE_DONE);
                        } else {
                            self.set_error(format!("{}：{}", strings::RESTORE_DONE, strings::restore_failed_count(outcome.failed.len())));
                        }
                        self.restore_result = Some(outcome);
                    }
                    Err(error) => self.set_error(format!("{}：{error}", strings::RESTORE_FAILED)),
                }
                self.spawn_settings_reload(ctx, false);
                self.refresh_detail_for(ctx, &key);
            }
            BgMsg::UndoDone { key, result } => {
                self.busy = None;
                match result {
                    Ok(files) => self.set_info(strings::undo_success(files)),
                    Err(error) => self.set_error(format!("{}：{error}", strings::UNDO_FAILED)),
                }
                self.refresh_detail_for(ctx, &key);
            }
            BgMsg::DeleteDone { key, result } => {
                self.busy = None;
                match result {
                    Ok(()) => self.set_info(strings::DELETE_DONE),
                    Err(error) => self.set_error(format!("{}：{error}", strings::DELETE_FAILED)),
                }
                self.refresh_detail_for(ctx, &key);
            }
            BgMsg::RenameDone { key, result } => {
                self.busy = None;
                match result {
                    Ok(()) => self.set_info(strings::RENAME_DONE),
                    Err(error) => self.set_error(format!("{}：{error}", strings::RENAME_FAILED)),
                }
                self.refresh_detail_for(ctx, &key);
            }
            BgMsg::LockDone { key, result } => {
                self.busy = None;
                match result {
                    Ok(()) => self.set_info(strings::LOCK_DONE),
                    Err(error) => self.set_error(format!("{}：{error}", strings::LOCK_FAILED)),
                }
                self.refresh_detail_for(ctx, &key);
            }
            BgMsg::CustomSaved { key, result } => {
                self.busy = None;
                match result {
                    Ok(()) => {
                        self.set_info(strings::CUSTOM_PATHS_SAVED);
                        self.spawn_settings_reload(ctx, false);
                    }
                    Err(error) => self.set_error(format!("{}：{error}", strings::SETTINGS_SAVE_FAILED)),
                }
                self.refresh_detail_for(ctx, &key);
            }
            BgMsg::SettingsSaved(result) => {
                self.busy = None;
                match result {
                    Ok(()) => {
                        self.set_info(strings::SETTINGS_SAVED);
                        self.spawn_settings_reload(ctx, true);
                        self.spawn_games(ctx);
                        self.spawn_manual_list(ctx);
                    }
                    Err(error) => self.set_error(format!("{}：{error}", strings::SETTINGS_SAVE_FAILED)),
                }
                self.refresh_selected_detail(ctx);
            }
            BgMsg::ManifestDone { result, forced } => {
                self.manifest_refreshing = false;
                let refreshed = result.is_ok();
                self.manifest_status = self.host.manifest_status();
                if forced {
                    self.manifest_message = Some(match result {
                        Ok(outcome) => {
                            let state = RefreshState::of(outcome.source);
                            StatusMessage { text: format::manifest_refresh_text(state, outcome.entries), kind: StatusKind::Info }
                        }
                        Err(error) => StatusMessage { text: format!("{}：{error}", strings::REFRESH_FAILED), kind: StatusKind::Error },
                    });
                }
                if refreshed {
                    // Library games discovered before a cached manifest existed
                    // can now be matched against it.
                    self.spawn_games(ctx);
                }
                if self.selected.is_some() {
                    self.refresh_selected_detail(ctx);
                }
            }
            BgMsg::ManualSaved(result) => {
                self.busy = None;
                match result {
                    Ok(()) => {
                        self.set_info(strings::MANUAL_SAVED);
                        self.manual_form = None;
                    }
                    Err(error) => {
                        self.set_error(format!("{}：{error}", strings::MANUAL_SAVE_FAILED));
                        if let Some(open) = &mut self.manual_form {
                            open.error = Some(error);
                        }
                    }
                }
                self.spawn_games(ctx);
                self.spawn_manual_list(ctx);
            }
            BgMsg::ManualDeleted(result) => {
                self.busy = None;
                match result {
                    Ok(()) => self.set_info(strings::MANUAL_DELETED),
                    Err(error) => self.set_error(format!("{}：{error}", strings::MANUAL_DELETE_FAILED)),
                }
                self.spawn_games(ctx);
                self.spawn_manual_list(ctx);
            }
        }
    }
}

impl eframe::App for KeepsakeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_messages(&ctx);
        if self.boot_active {
            let elapsed = self.boot_started.elapsed().as_secs_f32();
            let skip = ctx.input(|input| {
                input.pointer.any_click() || input.events.iter().any(|event| matches!(event, egui::Event::Key { pressed: true, .. }))
            });
            if !crate::ui::boot::render(ui, &ctx, elapsed, skip) {
                return;
            }
            self.boot_active = false;
        }
        self.render_banners(ui, &ctx);
        self.render_top_panel(ui);
        self.render_status(ui);
        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Games => self.render_games_tab(ui, &ctx),
            Tab::Settings => self.render_settings_tab(ui, &ctx),
        });
        self.render_dialogs(&ctx);
        theme::crt_overlay(&ctx);
    }
}
