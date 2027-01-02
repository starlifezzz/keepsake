//! Game sessions launched from the app: pre-play snapshot, save watcher,
//! periodic backups while running, learning after exit and the after-play
//! backup.

use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use keepsake_host::launch;
use keepsake_host::KeepsakeHost;
use keepsake_saves::config::{game_key, SavesSettings};
use keepsake_saves::engine::backup::{backup_after_play, AfterPlay, SavesBackupResult, SavesGame};
use keepsake_saves::engine::periodic::{periodic_backup, PeriodicBackups};
use keepsake_saves::engine::roots;
use keepsake_saves::engine::snapshot::{self, Snapshot};
use keepsake_saves::engine::watch::SessionWatcher;
use keepsake_saves::host::SavesHost;

use crate::app::BgMsg;

/// How often a running game's process is checked.
const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// How long a freshly launched game may take to appear as a running process.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

/// Progress of one launched game, sent to the UI thread.
#[derive(Debug, Clone)]
pub enum SessionEvent {
    Failed { key: String, title: String, error: String },
    Running { key: String },
    Exited { key: String },
    PeriodicBackup { key: String, title: String, result: SavesBackupResult },
    Finished { key: String, title: String, learned: usize, backup: Option<SavesBackupResult> },
}

fn send(tx: &Sender<BgMsg>, ctx: &egui::Context, event: SessionEvent) {
    let _ = tx.send(BgMsg::Session(event));
    ctx.request_repaint();
}

/// Starts tracking `game` on a background thread. The launch itself happens
/// after the pre-play snapshot and the watcher are in place.
pub fn spawn(host: Arc<KeepsakeHost>, game: SavesGame, tx: Sender<BgMsg>, ctx: egui::Context) -> Result<(), String> {
    let name = format!("keepsake-session-{}", game.app_name);
    match std::thread::Builder::new().name(name).spawn(move || run(host, game, tx, ctx)) {
        Ok(_) => Ok(()),
        Err(error) => Err(format!("无法启动会话线程：{error}")),
    }
}

fn start_periodic(
    host: &Arc<KeepsakeHost>,
    game: &SavesGame,
    key: &str,
    title: &str,
    cfg: &SavesSettings,
    tx: &Sender<BgMsg>,
    ctx: &egui::Context,
) -> Option<PeriodicBackups> {
    let interval = cfg.periodic_interval_for(&game.runner, &game.app_name)?;
    let name = game.app_name.clone();
    let title_for_log = title.to_string();
    let host = host.clone();
    let game = game.clone();
    let key = key.to_string();
    let title = title.to_string();
    let tx = tx.clone();
    let ctx = ctx.clone();
    let mut current = interval;
    let started = PeriodicBackups::start(&name, interval, move || {
        let tick = periodic_backup(host.as_ref(), &game, current);
        if let Some(next) = tick.next {
            current = next;
        }
        if let Some(result) = tick.result {
            let _ = tx.send(BgMsg::Session(SessionEvent::PeriodicBackup { key: key.clone(), title: title.clone(), result }));
            ctx.request_repaint();
        }
        tick.next
    });
    match started {
        Ok(periodic) => Some(periodic),
        Err(error) => {
            log::warn!("starting periodic saves backups of {title_for_log}: {error}");
            None
        }
    }
}

fn run(host: Arc<KeepsakeHost>, game: SavesGame, tx: Sender<BgMsg>, ctx: egui::Context) {
    let key = game_key(&game.runner, &game.app_name);
    let title = game.title.clone();
    if let Err(error) = launch::launch_spec(host.as_ref(), &game) {
        send(&tx, &ctx, SessionEvent::Failed { key, title, error });
        return;
    }
    let cfg = host.load_saves_settings().unwrap_or_default();
    let roots = roots::game_roots(host.as_ref(), &game);
    let before: Snapshot = snapshot::capture(host.as_ref(), &game, &roots, &cfg);
    let watcher = if cfg.realtime_learning { SessionWatcher::start_for_roots(&roots, &game) } else { None };
    let periodic = start_periodic(&host, &game, &key, &title, &cfg, &tx, &ctx);

    let mut launched = match launch::launch(host.as_ref(), &game) {
        Ok(launched) => launched,
        Err(error) => {
            if let Some(periodic) = periodic {
                periodic.finish();
            }
            drop(watcher);
            send(&tx, &ctx, SessionEvent::Failed { key, title, error });
            return;
        }
    };

    let started = Instant::now();
    let mut observed = false;
    let startup_deadline = Instant::now() + STARTUP_TIMEOUT;
    while Instant::now() < startup_deadline {
        if launched.is_running() {
            observed = true;
            break;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    if !observed {
        if let Some(periodic) = periodic {
            periodic.finish();
        }
        drop(watcher);
        send(&tx, &ctx, SessionEvent::Failed { key, title, error: "游戏启动后未能检测到运行中的进程".to_string() });
        return;
    }

    send(&tx, &ctx, SessionEvent::Running { key: key.clone() });
    while launched.is_running() {
        std::thread::sleep(POLL_INTERVAL);
    }
    let elapsed_seconds = started.elapsed().as_secs();
    if let Some(periodic) = periodic {
        periodic.finish();
    }
    send(&tx, &ctx, SessionEvent::Exited { key: key.clone() });

    let learned = snapshot::finish_session_after(host.as_ref(), &game, Some(before), watcher, snapshot::AFTER_SESSION_GRACE);
    if learned > 0 {
        log::info!("learned {learned} save location(s) after playing {}", game.title);
    }
    let backup = backup_after_play(
        host.as_ref(),
        &AfterPlay { app_name: game.app_name.clone(), title: game.title.clone(), runner: game.runner.clone(), elapsed_seconds },
    );
    send(&tx, &ctx, SessionEvent::Finished { key, title, learned, backup });
}
