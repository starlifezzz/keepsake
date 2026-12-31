//! Backing up one game: scan its saves, copy them into a dated backup
//! folder with a `manifest.json`, record the last backup.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::manifest::{self, Manifest, ManifestFile, ManifestRegistry};
use super::registry::{self, RegistryHive, RegistrySnapshot};
use super::retention;
use super::roots::{self, GameRoots};
use super::scan;
use crate::config::{game_key, SavesMode, SavesSettings};
use crate::host::{BackupRecord, SavesHost};

pub const SKIP_SESSION_SECONDS: u64 = 5;

/// How long the after-play backup waits for one already running.
pub const AFTER_PLAY_WAIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupReason {
    /// After a play session: waits up to [`AFTER_PLAY_WAIT`] for a backup
    /// already running.
    Auto,
    /// While the game runs (`intervalMinutes`): skipped when another backup
    /// is running; the next one comes an interval later.
    Periodic,
    Manual,
}

impl BackupReason {
    fn automatic(self) -> bool {
        self != BackupReason::Manual
    }

    fn mode_str(self) -> &'static str {
        match self {
            BackupReason::Auto => "auto",
            BackupReason::Periodic => "periodic",
            BackupReason::Manual => "manual",
        }
    }
}

/// The game to back up / restore.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavesGame {
    pub app_name: String,
    pub title: String,
    pub runner: String,
    #[serde(default)]
    pub steam_app_id: Option<String>,
}

impl SavesGame {
    /// A launched game, with the Steam id kept in its overlay meta.
    pub fn of_session(host: &dyn SavesHost, app_name: &str, title: &str, runner: &str) -> Self {
        SavesGame {
            app_name: app_name.to_owned(),
            title: title.to_owned(),
            runner: runner.to_owned(),
            steam_app_id: host.local_meta(app_name).steam_app_id,
        }
    }
}

/// `SavesBackupResult`: what one backup attempt did.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavesBackupResult {
    pub ran: bool,
    /// 'disabled' | 'off-for-game' | 'already-running' | 'no-saves' | 'unchanged'
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Save files that could not be copied while the rest of the backup
    /// succeeded (`path: error` lines); empty when every file was saved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

static IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Process-wide backup/restore guard.
pub struct InFlight;

impl InFlight {
    pub fn acquire() -> Option<Self> {
        IN_FLIGHT.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).ok().map(|_| InFlight)
    }

    pub fn acquire_within(wait: Duration) -> Option<Self> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(g) = Self::acquire() {
                return Some(g);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

fn record_error(host: &dyn SavesHost, error: &str) {
    if let Err(e) = host.record_saves_backup(&BackupRecord { error: Some(error.to_string()), ..Default::default() }) {
        log::error!("could not record saves backup error: {e:#}");
    }
}

pub(crate) fn used_roots(roots: &GameRoots) -> indexmap::IndexMap<String, String> {
    let mut map = indexmap::IndexMap::new();
    if let Some(p) = &roots.prefix {
        map.insert("prefix".into(), p.clone());
    }
    if let Some(p) = &roots.install {
        map.insert("install".into(), p.clone());
    }
    if let Some(p) = &roots.userdata {
        map.insert("userdata".into(), p.clone());
    }
    if !roots.home.is_empty() {
        map.insert("home".into(), roots.home.clone());
    }
    map
}

/// `backupForGame`.
pub fn backup_for_game(host: &dyn SavesHost, game: &SavesGame, reason: BackupReason) -> SavesBackupResult {
    backup_for_game_within(host, game, reason, AFTER_PLAY_WAIT)
}

pub fn backup_for_game_within(host: &dyn SavesHost, game: &SavesGame, reason: BackupReason, wait: Duration) -> SavesBackupResult {
    log::info!("Saves {reason:?} backup requested for {}", game.title);
    let guard = match reason {
        BackupReason::Auto => InFlight::acquire_within(wait),
        BackupReason::Periodic | BackupReason::Manual => InFlight::acquire(),
    };
    let Some(_guard) = guard else {
        log::info!("Saves {reason:?} backup of {} skipped: another backup is running", game.title);
        return SavesBackupResult { skipped_reason: Some("already-running".into()), ..Default::default() };
    };
    match backup_inner(host, game, reason) {
        Ok(r) => r,
        Err(e) => {
            let message = format!("{e:#}");
            record_error(host, &message);
            log::error!("Saves backup failed: {message}");
            SavesBackupResult { error: Some(message), ..Default::default() }
        }
    }
}

fn backup_inner(host: &dyn SavesHost, game: &SavesGame, reason: BackupReason) -> Result<SavesBackupResult> {
    let cfg = host.load_saves_settings()?;
    if !reason.automatic() && !cfg.manual_backup_allowed() {
        return Ok(SavesBackupResult { skipped_reason: Some("disabled".into()), ..Default::default() });
    }
    if reason.automatic() && !cfg.auto_backup_for(&game.runner, &game.app_name) {
        let skipped = if cfg.mode() == SavesMode::Off { "disabled" } else { "off-for-game" };
        log::info!("Saves auto backup is off for {} ({skipped})", game.title);
        return Ok(SavesBackupResult { skipped_reason: Some(skipped.into()), ..Default::default() });
    }

    let home = host.home();
    let roots = roots::game_roots(host, game);
    let files = scan::scan_game(host, game, &roots, &cfg);
    let (registry_snapshots, mut registry_failed) = collect_registry_snapshots(host, game, &cfg);
    if files.is_empty() && registry_snapshots.is_empty() {
        if !registry_failed.is_empty() {
            anyhow::bail!("could not back up the registry keys of {}: {}", game.title, registry_failed.join("; "));
        }
        log::info!("Saves backup of {} skipped: no save files found", game.title);
        return Ok(SavesBackupResult { skipped_reason: Some("no-saves".into()), ..Default::default() });
    }

    let backup_root = roots::backup_root(&host.data_root(), &cfg, &home);
    let game_dir = backup_root.join(manifest::game_folder(&game.title, &game.app_name));
    retention::remove_incomplete_backups(&game_dir);
    let mode = reason.mode_str();
    // A file with the same path, size and mtime as in the newest earlier
    // backup is taken as unchanged: its sha256 is reused instead of hashing it.
    let previous = newest_own_backup(&game_dir, None);
    if reason.automatic() && unchanged_with_registry(previous.as_ref(), &files, &registry_snapshots) {
        log::info!("Saves backup of {} skipped: no save files changed since the newest backup", game.title);
        return Ok(SavesBackupResult { skipped_reason: Some("unchanged".into()), ..Default::default() });
    }
    let stamp = manifest::backup_stamp();
    let dir = manifest::unique_backup_dir(&game_dir, mode, &stamp);
    fs::create_dir_all(&dir)?;

    let index = content_index(&game_dir, &dir);
    let written = write_backup(
        &dir,
        game,
        &roots,
        &files,
        mode,
        previous.as_ref(),
        WriteOptions { compress: cfg.compress_backups, index, registry: registry_snapshots },
    );
    let WrittenBackup { manifest, failed } = match written {
        Ok(w) => w,
        Err(e) => {
            let _ = manifest::remove_dir_all_if_exists(&dir);
            let _ = fs::remove_dir(&game_dir);
            return Err(e);
        }
    };
    if manifest.files.is_empty() && manifest.registry.is_empty() {
        let _ = manifest::remove_dir_all_if_exists(&dir);
        let _ = fs::remove_dir(&game_dir);
        if registry_failed.is_empty() {
            return Ok(SavesBackupResult { skipped_reason: Some("no-saves".into()), ..Default::default() });
        }
        anyhow::bail!("could not back up the registry keys of {}: {}", game.title, registry_failed.join("; "));
    }
    let mut failed = failed;
    failed.append(&mut registry_failed);

    let path_string = dir.to_string_lossy().into_owned();
    if let Err(e) = host.record_saves_backup(&BackupRecord {
        key: Some(game_key(&game.runner, &game.app_name)),
        at: Some(manifest.created.clone()),
        game: Some(game.title.clone()),
        path: Some(path_string.clone()),
        error: None,
    }) {
        log::error!("saved backup of {} at {path_string}, but recording it failed: {e:#}", game.title);
    }
    if failed.is_empty() {
        log::info!("Saved {} files and {} registry keys of {} to {path_string}", manifest.files.len(), manifest.registry.len(), game.title);
    } else {
        log::warn!(
            "Saved {} files and {} registry keys of {} to {path_string}, but {} file(s) could not be copied: {}",
            manifest.files.len(),
            manifest.registry.len(),
            game.title,
            failed.len(),
            failed.join("; ")
        );
    }
    let pruned = retention::prune_game_backups(&game_dir, cfg.keep_backups, cfg.max_backup_bytes, Some(&dir));
    if !pruned.removed.is_empty() {
        log::info!("Removed {} old backup(s) of {} ({} bytes)", pruned.removed.len(), game.title, pruned.freed_bytes);
    }
    Ok(SavesBackupResult {
        ran: true,
        backup_path: Some(path_string),
        files: Some(manifest.files.len() as u64),
        bytes: Some(manifest.total_bytes()),
        warnings: failed,
        ..Default::default()
    })
}

/// Reads the registry keys configured for the game and named by the Ludusavi
/// manifest into snapshots. Keys that do not exist are skipped; unreadable
/// configured keys become warnings. Manifest entries the engine cannot
/// express as one key (wildcards, unsupported placeholders) are logged and
/// skipped.
fn collect_registry_snapshots(host: &dyn SavesHost, game: &SavesGame, cfg: &SavesSettings) -> (Vec<RegistrySnapshot>, Vec<String>) {
    let mut snapshots: Vec<RegistrySnapshot> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut configured: Vec<(RegistryHive, String)> = Vec::new();
    if let Some(paths) = cfg.game_paths_for(&game.runner, &game.app_name) {
        for entry in &paths.registry {
            let Some(hive) = RegistryHive::parse(&entry.hive) else {
                failed.push(format!("{}\\{}: unknown registry hive", entry.hive, entry.path));
                continue;
            };
            let Some(path) = registry::normalize_key_path(&entry.path) else {
                failed.push(format!("{}\\{}: invalid registry key path", entry.hive, entry.path));
                continue;
            };
            configured.push((hive, path));
        }
    }
    let mut from_manifest: Vec<(RegistryHive, String)> = Vec::new();
    if let Some(manifest) = host.save_manifest() {
        let steam_app_id =
            game.steam_app_id.clone().filter(|id| !id.trim().is_empty()).or_else(|| host.local_meta(&game.app_name).steam_app_id);
        let (keys, warnings) = super::manifest_scan::registry_keys(&manifest, game, steam_app_id.as_deref());
        for warning in warnings {
            log::warn!("saves manifest registry entry of {} skipped: {warning}", game.title);
        }
        from_manifest.extend(keys.into_iter().map(|key| (key.hive, key.path)));
    }
    let Some(backend) = host.registry_backend(game) else {
        for (hive, path) in configured {
            let message = format!("{}: the game's prefix does not exist yet", hive.display_path(&path));
            if !failed.contains(&message) {
                failed.push(message);
            }
        }
        return (snapshots, failed);
    };
    let mut seen: BTreeSet<(RegistryHive, String)> = BTreeSet::new();
    for (hive, path) in configured.into_iter().chain(from_manifest) {
        if !seen.insert((hive, path.to_ascii_lowercase())) {
            continue;
        }
        match registry::collect_snapshot(backend.as_ref(), hive, &path) {
            Ok(Some(snapshot)) => snapshots.push(snapshot),
            Ok(None) => {}
            Err(e) => failed.push(format!("{}: {e}", hive.display_path(&path))),
        }
    }
    (snapshots, failed)
}

/// Whether an automatic backup would only duplicate `previous`, comparing
/// both the scanned files and the registry snapshots.
fn unchanged_with_registry(previous: Option<&(PathBuf, Manifest)>, files: &[scan::ScannedFile], registry: &[RegistrySnapshot]) -> bool {
    let Some((prev_dir, manifest)) = previous else { return false };
    if !registry_matches(prev_dir, manifest, registry) {
        return false;
    }
    if files.is_empty() {
        return !registry.is_empty();
    }
    unchanged_from_previous(previous, files)
}

fn registry_matches(prev_dir: &Path, manifest: &Manifest, registry: &[RegistrySnapshot]) -> bool {
    if manifest.registry.len() != registry.len() {
        return false;
    }
    for snapshot in registry {
        let Ok(sha) = registry::snapshot_sha256(snapshot) else { return false };
        let Some(hive) = snapshot.hive() else { return false };
        let Some(path) = snapshot.normalized_path() else { return false };
        let found = manifest.registry.iter().any(|entry| {
            let Some(stored) = manifest::registry_stored_rel(&entry.stored) else { return false };
            let stored_path = prev_dir.join(stored);
            entry.hive.eq_ignore_ascii_case(hive.as_str())
                && registry::normalize_key_path(&entry.path).is_some_and(|p| p.eq_ignore_ascii_case(&path))
                && entry.sha256 == sha
                && stored_path.is_file()
                && manifest::sha256_file(&stored_path).ok().is_some_and(|got| got.eq_ignore_ascii_case(&entry.sha256))
        });
        if !found {
            return false;
        }
    }
    true
}

pub fn newest_own_backup(game_dir: &Path, exclude: Option<&Path>) -> Option<(PathBuf, Manifest)> {
    let entries = fs::read_dir(game_dir).ok()?;
    let mut best: Option<(PathBuf, Manifest)> = None;
    for entry in entries.filter_map(Result::ok) {
        let dir = entry.path();
        if exclude == Some(dir.as_path()) || !dir.is_dir() {
            continue;
        }
        let Some(m) = manifest::read_manifest(&dir) else { continue };
        if !m.is_own() {
            continue;
        }
        if best.as_ref().is_none_or(|(_, b)| m.created > b.created) {
            best = Some((dir, m));
        }
    }
    best
}

/// Whether the current scan has exactly the files of `previous`, so an
/// automatic backup would only duplicate it. Same path/size/mtime counts as
/// unchanged; a touched file with a new mtime is hashed and counts as
/// unchanged when its bytes still match. Entries the current noise rules no
/// longer keep (for example Unreal's `Saved/Config`) are ignored in `previous`.
pub fn unchanged_from_previous(previous: Option<&(PathBuf, Manifest)>, files: &[scan::ScannedFile]) -> bool {
    let Some((prev_dir, manifest)) = previous else { return false };
    let mut old: BTreeMap<(String, String), (u64, u64, &str)> = BTreeMap::new();
    for f in &manifest.files {
        if scan::is_ignored_manifest_rel(&f.rel) {
            continue;
        }
        let Some(rel) = manifest::stored_rel(&f.root, &f.rel) else { continue };
        if !prev_dir.join(rel).is_file() {
            return false;
        }
        old.insert((f.root.clone(), f.rel.clone()), (f.size, f.mtime_ns, f.sha256.as_str()));
    }
    let mut seen = 0usize;
    for f in files {
        if manifest::stored_rel(&f.root, &f.rel).is_none() {
            return false;
        }
        seen += 1;
        let Some((old_size, old_mtime, old_sha)) = old.get(&(f.root.clone(), f.rel.clone())) else {
            return false;
        };
        let Ok(meta) = fs::metadata(&f.path) else { return false };
        if meta.len() != *old_size {
            return false;
        }
        if manifest::mtime_ns(&meta) != *old_mtime {
            if old_sha.is_empty() {
                return false;
            }
            let Ok(sha) = manifest::sha256_file(&f.path) else { return false };
            if sha != *old_sha {
                return false;
            }
        }
    }
    seen > 0 && seen == old.len()
}

/// One stored copy of a file, possibly compressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCopy {
    pub path: PathBuf,
    /// [`manifest::COMPRESSION_GZIP`] or empty for plain storage.
    pub compression: String,
}

/// Stored copies of a game's files by content SHA-256, so the same content is
/// hard-linked instead of copied again. Every backup folder still holds its
/// own path for each file, so it stays complete on its own.
#[derive(Debug, Clone, Default)]
pub struct ContentIndex(HashMap<String, StoredCopy>);

impl ContentIndex {
    fn copy_for(&self, sha256: &str) -> Option<&StoredCopy> {
        self.0.get(sha256)
    }

    fn remove(&mut self, sha256: &str) {
        self.0.remove(sha256);
    }

    fn remember(&mut self, sha256: &str, copy: StoredCopy) {
        self.0.insert(sha256.to_owned(), copy);
    }
}

/// Stored copies found in the own backups of `game_dir` (excluding
/// `exclude`), newest backup first. A file in a backup folder that is missing
/// is skipped; a damaged copy is caught when it is about to be reused.
pub fn content_index(game_dir: &Path, exclude: &Path) -> ContentIndex {
    let mut backups: Vec<(String, PathBuf, Manifest)> = Vec::new();
    if let Ok(entries) = fs::read_dir(game_dir) {
        for entry in entries.filter_map(Result::ok) {
            let dir = entry.path();
            if dir.as_path() == exclude || !dir.is_dir() {
                continue;
            }
            let Some(m) = manifest::read_manifest(&dir) else { continue };
            if !m.is_own() {
                continue;
            }
            backups.push((m.created.clone(), dir, m));
        }
    }
    backups.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut index = ContentIndex::default();
    for (_, dir, m) in backups {
        for f in &m.files {
            if f.sha256.is_empty() || index.copy_for(&f.sha256).is_some() {
                continue;
            }
            let Some(rel) = manifest::stored_rel(&f.root, &f.rel) else { continue };
            let path = dir.join(rel);
            if path.is_file() {
                index.remember(&f.sha256, StoredCopy { path, compression: f.compression.clone() });
            }
        }
    }
    index
}

/// Options of [`write_backup`].
#[derive(Debug, Clone, Default)]
pub struct WriteOptions {
    /// Gzip-compress stored files when that makes them smaller.
    pub compress: bool,
    /// Copies stored by earlier backups, for hard-link deduplication.
    pub index: ContentIndex,
    /// Registry key snapshots to store alongside the files.
    pub registry: Vec<RegistrySnapshot>,
}

/// Hard-links `src` to `dst` (a new file), falling back to a byte copy where
/// hard links are unavailable (for example exFAT). Both keep the stored
/// representation, compressed or plain, unchanged.
fn link_or_copy_stored(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::hard_link(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => manifest::copy_file_hashing(src, dst).map(|_| ()),
    }
}

/// Replaces `dst` with a hard link to `existing`. Returns false (leaving `dst`
/// as it was) when hard links are unavailable.
fn dedup_replace(existing: &Path, dst: &Path) -> bool {
    let tmp = crate::util::fs::temp_sibling(dst);
    if fs::hard_link(existing, &tmp).is_err() {
        return false;
    }
    if crate::util::fs::replace_file(&tmp, dst).is_ok() {
        true
    } else {
        let _ = fs::remove_file(&tmp);
        false
    }
}

/// One written backup folder: the manifest and the files that could not be
/// copied while the rest succeeded. A backup where every file failed returns
/// an error instead and writes no manifest.
#[derive(Debug, Clone)]
pub struct WrittenBackup {
    pub manifest: Manifest,
    /// `path: error` lines of the files that could not be copied.
    pub failed: Vec<String>,
}

pub fn write_backup(
    dir: &Path,
    game: &SavesGame,
    roots: &GameRoots,
    files: &[scan::ScannedFile],
    mode: &str,
    previous: Option<&(PathBuf, Manifest)>,
    options: WriteOptions,
) -> Result<WrittenBackup> {
    let mut manifest = Manifest {
        format: manifest::FORMAT,
        app: game.app_name.clone(),
        title: game.title.clone(),
        created: manifest::now_iso(),
        mode: mode.to_owned(),
        roots: used_roots(roots),
        files: Vec::new(),
        registry: Vec::new(),
        writer: manifest::WRITER.to_owned(),
        comment: String::new(),
        locked: false,
    };
    let mut prev_files: HashMap<(String, String), &ManifestFile> = HashMap::new();
    if let Some((_, prev_manifest)) = previous {
        for pf in &prev_manifest.files {
            if !pf.sha256.is_empty() {
                prev_files.entry((pf.root.clone(), pf.rel.clone())).or_insert(pf);
            }
        }
    }
    let WriteOptions { compress, mut index, registry: snapshots } = options;
    let mut failed: Vec<String> = Vec::new();
    for f in files {
        let Some(rel) = manifest::stored_rel(&f.root, &f.rel) else {
            log::warn!("refusing unsafe save path {}:{}", f.root, f.rel);
            failed.push(format!("{}:{} (unsafe path)", f.root, f.rel));
            continue;
        };
        let dst = dir.join(&rel);
        // Same path, size and mtime as in the previous backup: verify its
        // stored copy and hard-link it. Other unchanged content is caught by
        // the content index after copying.
        let reused: Option<(u64, String, u64, String)> = (|| {
            let (prev_dir, _) = previous?;
            let pf = prev_files.get(&(f.root.clone(), f.rel.clone()))?;
            let src_meta = fs::metadata(&f.path).ok()?;
            if (src_meta.len(), manifest::mtime_ns(&src_meta)) != (pf.size, pf.mtime_ns) {
                return None;
            }
            let prev_path = prev_dir.join(&rel);
            if !prev_path.is_file() {
                return None;
            }
            match manifest::sha256_stored(&prev_path, &pf.compression) {
                Ok(sha) if sha == pf.sha256 => {}
                Ok(_) => {
                    log::warn!("previous backup copy of {} does not match its manifest; copying the save again", f.path.display());
                    return None;
                }
                Err(e) => {
                    log::warn!("could not verify the previous backup copy of {}: {e}; copying the save again", f.path.display());
                    return None;
                }
            }
            link_or_copy_stored(&prev_path, &dst).ok()?;
            Some((pf.size, pf.sha256.clone(), pf.mtime_ns, pf.compression.clone()))
        })();
        if let Some((size, sha256, mtime_ns, compression)) = reused {
            index.remember(&sha256, StoredCopy { path: dst, compression: compression.clone() });
            manifest.files.push(ManifestFile { root: f.root.clone(), rel: f.rel.clone(), size, mtime_ns, sha256, compression });
            continue;
        }
        match manifest::copy_file_hashing_compressed(&f.path, &dst, compress) {
            Ok((size, sha256, mtime_ns, mut compression)) => {
                if let Some(existing) = index.copy_for(&sha256).cloned() {
                    if existing.path != dst && existing.path.is_file() {
                        match manifest::sha256_stored(&existing.path, &existing.compression) {
                            Ok(sha) if sha == sha256 => {
                                if dedup_replace(&existing.path, &dst) {
                                    compression = existing.compression;
                                }
                            }
                            _ => index.remove(&sha256),
                        }
                    }
                }
                index.remember(&sha256, StoredCopy { path: dst, compression: compression.clone() });
                manifest.files.push(ManifestFile { root: f.root.clone(), rel: f.rel.clone(), size, mtime_ns, sha256, compression });
            }
            Err(e) => {
                log::warn!("saving {}: could not copy {}: {e}", game.title, f.path.display());
                let _ = fs::remove_file(&dst);
                failed.push(format!("{}: {e}", f.path.display()));
            }
        }
    }
    for (index, snapshot) in snapshots.iter().enumerate() {
        let validated = match registry::validated_snapshot(snapshot) {
            Ok(v) => v,
            Err(e) => {
                log::warn!("saving {}: invalid registry snapshot: {e}", game.title);
                failed.push(format!("registry: {e}"));
                continue;
            }
        };
        let bytes = match registry::snapshot_bytes(&validated) {
            Ok(bytes) => bytes,
            Err(e) => {
                log::warn!("saving {}: {e}", game.title);
                failed.push(format!("registry: {e}"));
                continue;
            }
        };
        let stored = format!("{index}.json");
        let Some(rel) = manifest::registry_stored_rel(&stored) else {
            failed.push(format!("registry: unsafe snapshot name '{stored}'"));
            continue;
        };
        let dst = dir.join(&rel);
        let written = (|| -> std::io::Result<()> {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            manifest::write_bytes_atomic(&dst, &bytes)
        })();
        if let Err(e) = written {
            log::warn!("saving {}: could not write the registry snapshot of {}: {e}", game.title, validated.hive);
            let _ = fs::remove_file(&dst);
            failed.push(format!("{} {}: {e}", validated.hive, validated.path));
            continue;
        }
        manifest.registry.push(ManifestRegistry {
            hive: validated.hive,
            path: validated.path,
            stored,
            size: bytes.len() as u64,
            sha256: manifest::sha256_bytes(&bytes),
        });
    }
    if manifest.files.is_empty() && manifest.registry.is_empty() {
        if !failed.is_empty() {
            anyhow::bail!("{} of {} save file(s) could not be backed up: {}", failed.len(), files.len(), failed.join("; "));
        }
        return Ok(WrittenBackup { manifest, failed });
    }
    manifest::write_manifest(dir, &manifest)?;
    Ok(WrittenBackup { manifest, failed })
}

/// Arguments of `backupAfterPlay`.
#[derive(Debug, Clone)]
pub struct AfterPlay {
    pub app_name: String,
    pub title: String,
    pub runner: String,
    pub elapsed_seconds: u64,
}

/// `backupAfterPlay`: skips sessions shorter than [`SKIP_SESSION_SECONDS`]
/// (returns `None`), otherwise runs an automatic backup.
pub fn backup_after_play(host: &dyn SavesHost, play: &AfterPlay) -> Option<SavesBackupResult> {
    if play.elapsed_seconds < SKIP_SESSION_SECONDS {
        log::info!("Skipping saves auto backup; session was only {}s", play.elapsed_seconds);
        return None;
    }
    let game = SavesGame::of_session(host, &play.app_name, &play.title, &play.runner);
    let result = backup_for_game(host, &game, BackupReason::Auto);
    if !result.ran {
        if let Some(e) = &result.error {
            log::error!("Saves backup after play failed: {e}");
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::config::{SavesGamePaths, SavesPath, SavesRegistryPath, SavesSettings};
    use crate::engine::registry::{MemoryRegistry, RegistryBackend, RegistryData, RegistryKey, RegistryValue, WineRegistry};
    use crate::engine::IN_FLIGHT_TEST_LOCK;
    use crate::host::{LearnedObservation, LocalMetaInfo, SideloadInfo, SteamData};

    struct StubHost {
        home: String,
        data: PathBuf,
        cfg: SavesSettings,
        fail_record: bool,
        recorded: std::cell::Cell<usize>,
        registry: Option<std::sync::Arc<dyn RegistryBackend>>,
        manifest: Option<std::sync::Arc<crate::model::Manifest>>,
    }

    impl SavesHost for StubHost {
        fn home(&self) -> String {
            self.home.clone()
        }

        fn exists(&self, path: &str) -> bool {
            Path::new(path).exists()
        }

        fn data_root(&self) -> PathBuf {
            self.data.clone()
        }

        fn load_saves_settings(&self) -> anyhow::Result<SavesSettings> {
            Ok(self.cfg.clone())
        }

        fn local_meta(&self, _app_name: &str) -> LocalMetaInfo {
            LocalMetaInfo::default()
        }

        fn sideload(&self, _game: &SavesGame) -> Option<SideloadInfo> {
            None
        }

        fn legendary_install_path(&self, _game: &SavesGame) -> Option<String> {
            None
        }

        fn steam_data(&self, _steam_app_id: &str) -> SteamData {
            SteamData::default()
        }

        fn configured_wine_prefix(&self, _app_name: &str) -> Option<String> {
            None
        }

        fn shared_wine_prefixes(&self, _home: &str) -> Vec<String> {
            Vec::new()
        }

        fn epic_save_path(&self, _app_name: &str) -> Option<String> {
            None
        }

        fn game_config_save_locations(&self, _app_name: &str, _home: &str) -> Vec<String> {
            Vec::new()
        }

        fn record_saves_backup(&self, _record: &BackupRecord) -> anyhow::Result<()> {
            self.recorded.set(self.recorded.get() + 1);
            if self.fail_record {
                anyhow::bail!("settings are read-only");
            }
            Ok(())
        }

        fn cleanup_learned_noise(&self) -> anyhow::Result<usize> {
            Ok(0)
        }

        fn record_learned_saves(&self, _runner: &str, _app_name: &str, _observations: &[LearnedObservation]) -> anyhow::Result<()> {
            Ok(())
        }

        fn import_learned_saves(&self, _runner: &str, _app_name: &str, _observations: &[LearnedObservation]) -> anyhow::Result<usize> {
            Ok(0)
        }

        fn registry_backend(&self, _game: &SavesGame) -> Option<std::sync::Arc<dyn RegistryBackend>> {
            self.registry.clone()
        }

        fn save_manifest(&self) -> Option<std::sync::Arc<crate::model::Manifest>> {
            self.manifest.clone()
        }
    }

    fn roots(home: &Path) -> GameRoots {
        GameRoots {
            prefix: None,
            install: None,
            userdata: None,
            home: home.to_string_lossy().into_owned(),
            steam_app_id: None,
            dedicated_prefix: false,
            windows_game: false,
        }
    }

    fn scanned(path: &Path) -> scan::ScannedFile {
        scan::ScannedFile { root: "home".into(), rel: "save.sav".into(), path: path.to_path_buf(), source: scan::SaveSource::UserConfig }
    }

    #[test]
    fn unchanged_file_reuses_verified_previous_copy_and_change_rehashes() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("save.sav");
        fs::write(&src, b"hello").unwrap();
        let roots = roots(dir.path());
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };

        let b1 = dir.path().join("b1");
        fs::create_dir_all(&b1).unwrap();
        let m1 = write_backup(&b1, &game, &roots, &[scanned(&src)], "manual", None, WriteOptions::default()).unwrap().manifest;

        let b2 = dir.path().join("b2");
        fs::create_dir_all(&b2).unwrap();
        let prev1 = (b1.clone(), m1.clone());
        let m2 = write_backup(&b2, &game, &roots, &[scanned(&src)], "manual", Some(&prev1), WriteOptions::default()).unwrap().manifest;
        assert_eq!(m1.files.len(), 1);
        assert_eq!(m2.files.len(), 1);
        assert_eq!(m1.files[0].sha256, m2.files[0].sha256);
        assert!(b2.join("home/save.sav").is_file());

        // Same path, different content: the mtime changes and it hashes anew.
        std::thread::sleep(Duration::from_millis(10));
        fs::write(&src, b"world").unwrap();
        let b3 = dir.path().join("b3");
        fs::create_dir_all(&b3).unwrap();
        let prev2 = (b2.clone(), m2.clone());
        let m3 = write_backup(&b3, &game, &roots, &[scanned(&src)], "manual", Some(&prev2), WriteOptions::default()).unwrap().manifest;
        assert_ne!(m1.files[0].sha256, m3.files[0].sha256);
        assert_eq!(m3.files[0].sha256, manifest::sha256_bytes(b"world"));
    }

    #[test]
    fn a_corrupted_previous_backup_copy_is_not_reused() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("save.sav");
        fs::write(&src, b"hello").unwrap();
        let roots = roots(dir.path());
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let b1 = dir.path().join("b1");
        fs::create_dir_all(&b1).unwrap();
        let m1 = write_backup(&b1, &game, &roots, &[scanned(&src)], "manual", None, WriteOptions::default()).unwrap().manifest;
        // The stored copy is corrupted while the manifest still carries its hash.
        fs::write(b1.join("home/save.sav"), b"bad").unwrap();

        let b2 = dir.path().join("b2");
        fs::create_dir_all(&b2).unwrap();
        let prev = (b1, m1.clone());
        let m2 = write_backup(&b2, &game, &roots, &[scanned(&src)], "manual", Some(&prev), WriteOptions::default()).unwrap().manifest;
        assert_eq!(fs::read(b2.join("home/save.sav")).unwrap(), b"hello");
        assert_eq!(m2.files[0].sha256, m1.files[0].sha256);
    }

    #[test]
    fn newest_own_backup_skips_legacy_and_the_new_folder() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("legacy");
        fs::create_dir_all(&legacy).unwrap();
        let mut old = Manifest { format: manifest::FORMAT, created: "2025-01-01".into(), ..Default::default() };
        old.writer = "old-script".into();
        manifest::write_manifest(&legacy, &old).unwrap();
        let own = dir.path().join("own");
        fs::create_dir_all(&own).unwrap();
        let mut m = Manifest { format: manifest::FORMAT, created: "2026-01-01".into(), ..Default::default() };
        m.writer = manifest::WRITER.into();
        manifest::write_manifest(&own, &m).unwrap();
        let new = dir.path().join("new");
        fs::create_dir_all(&new).unwrap();
        let found = newest_own_backup(dir.path(), Some(&new)).unwrap();
        assert_eq!(found.0, own);
    }

    #[test]
    fn unchanged_scan_matches_previous_backup_until_a_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("save.sav");
        fs::write(&src, b"hello").unwrap();
        let roots = roots(dir.path());
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let b1 = dir.path().join("b1");
        fs::create_dir_all(&b1).unwrap();
        let m1 = write_backup(&b1, &game, &roots, &[scanned(&src)], "auto", None, WriteOptions::default()).unwrap().manifest;
        let prev = (b1.clone(), m1.clone());

        assert!(unchanged_from_previous(Some(&prev), &[scanned(&src)]));

        // An unsafe path is never treated as already backed up.
        let mut unsafe_scanned = scanned(&src);
        unsafe_scanned.rel = "../escape.sav".into();
        assert!(!unchanged_from_previous(Some(&prev), &[unsafe_scanned]));

        // Touched but same bytes: still unchanged.
        std::thread::sleep(Duration::from_millis(10));
        fs::write(&src, b"hello").unwrap();
        assert!(unchanged_from_previous(Some(&prev), &[scanned(&src)]));

        // Same size, different bytes: changed.
        std::thread::sleep(Duration::from_millis(10));
        fs::write(&src, b"world").unwrap();
        assert!(!unchanged_from_previous(Some(&prev), &[scanned(&src)]));

        // An extra or missing file is a change too.
        let extra = dir.path().join("extra.sav");
        fs::write(&extra, b"x").unwrap();
        let mut extra_scanned = scanned(&extra);
        extra_scanned.rel = "extra.sav".into();
        assert!(!unchanged_from_previous(Some(&prev), &[scanned(&src), extra_scanned]));
        assert!(!unchanged_from_previous(Some(&prev), &[]));
        assert!(!unchanged_from_previous(None, &[scanned(&src)]));
    }

    #[test]
    fn previous_noise_entries_are_ignored_when_matching() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("save.sav");
        fs::write(&src, b"save").unwrap();
        let noise = dir.path().join("Engine.ini");
        fs::write(&noise, b"cfg").unwrap();
        let mut noise_scanned = scanned(&noise);
        noise_scanned.root = "prefix".into();
        noise_scanned.rel = "drive_c/users/steamuser/AppData/Local/SB/Saved/Config/WindowsNoEditor/Engine.ini".into();
        let crash = dir.path().join("CrashContext.runtime-xml");
        fs::write(&crash, b"crash").unwrap();
        let mut crash_scanned = scanned(&crash);
        crash_scanned.root = "prefix".into();
        crash_scanned.rel = "drive_c/users/steamuser/AppData/Local/SB/Saved/Crashes/cc/CrashContext.runtime-xml".into();
        let roots = roots(dir.path());
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let b1 = dir.path().join("b1");
        fs::create_dir_all(&b1).unwrap();
        let m1 = write_backup(&b1, &game, &roots, &[scanned(&src), noise_scanned, crash_scanned], "auto", None, WriteOptions::default())
            .unwrap()
            .manifest;
        assert_eq!(m1.files.len(), 3);
        assert!(unchanged_from_previous(Some(&(b1, m1)), &[scanned(&src)]));
    }

    #[test]
    fn in_flight_acquire_within_waits_for_the_running_backup_to_finish() {
        let _serial = IN_FLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let held = InFlight::acquire().unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            drop(held);
        });
        let acquired = InFlight::acquire_within(Duration::from_secs(2));
        assert!(acquired.is_some());
        drop(acquired);
        releaser.join().unwrap();
    }

    #[test]
    fn write_backup_refuses_unsafe_paths_and_unreadable_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("save.sav");
        fs::write(&src, b"save").unwrap();
        let missing = dir.path().join("missing.sav");
        let roots = roots(dir.path());
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let mut unsafe_file = scanned(&src);
        unsafe_file.rel = "../escape.sav".into();

        let out = dir.path().join("out-unsafe");
        fs::create_dir_all(&out).unwrap();
        let err = write_backup(&out, &game, &roots, &[unsafe_file], "manual", None, WriteOptions::default()).unwrap_err();
        assert!(err.to_string().contains("unsafe path"), "{err}");
        assert!(!out.join("manifest.json").exists(), "a refused backup gets no manifest");
        assert!(!out.parent().unwrap().join("escape.sav").exists());

        let mut missing_file = scanned(&missing);
        missing_file.rel = "missing.sav".into();
        let out = dir.path().join("out-partial");
        fs::create_dir_all(&out).unwrap();
        let written = write_backup(&out, &game, &roots, &[scanned(&src), missing_file], "manual", None, WriteOptions::default()).unwrap();
        assert_eq!(written.manifest.files.len(), 1, "the file that could be copied is kept");
        assert_eq!(written.failed.len(), 1);
        assert!(written.failed[0].contains("missing.sav"), "{:?}", written.failed);
        assert!(out.join("manifest.json").is_file(), "the partial backup keeps its manifest");
        assert!(out.join("home/save.sav").is_file());
    }

    #[test]
    fn backups_compress_stored_files_when_smaller() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("save.sav");
        let body = b"compressible save data ".repeat(64);
        fs::write(&src, &body).unwrap();
        let roots = roots(dir.path());
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let compress = WriteOptions { compress: true, index: ContentIndex::default(), registry: Vec::new() };
        let b = dir.path().join("b");
        fs::create_dir_all(&b).unwrap();
        let m = write_backup(&b, &game, &roots, &[scanned(&src)], "manual", None, compress.clone()).unwrap().manifest;
        assert_eq!(m.files.len(), 1);
        assert_eq!(m.files[0].compression, manifest::COMPRESSION_GZIP);
        assert_eq!(m.files[0].sha256, manifest::sha256_bytes(&body));
        assert_eq!(m.files[0].size, body.len() as u64);
        let stored = b.join("home/save.sav");
        assert!(fs::metadata(&stored).unwrap().len() < body.len() as u64, "compressed when smaller");
        assert_eq!(manifest::sha256_stored(&stored, &m.files[0].compression).unwrap(), m.files[0].sha256);

        // An unchanged copy of the previous backup keeps its compression.
        let b2 = dir.path().join("b2");
        fs::create_dir_all(&b2).unwrap();
        let prev = (b.clone(), m.clone());
        let reused = write_backup(&b2, &game, &roots, &[scanned(&src)], "manual", Some(&prev), compress).unwrap().manifest;
        assert_eq!(reused.files[0].compression, manifest::COMPRESSION_GZIP);
        assert_eq!(reused.files[0].sha256, m.files[0].sha256);
        assert!(b2.join("home/save.sav").is_file());
        assert_eq!(manifest::sha256_stored(&b2.join("home/save.sav"), &reused.files[0].compression).unwrap(), m.files[0].sha256);

        // Turning compression off reuses the previous compressed copy unchanged.
        let b3 = dir.path().join("b3");
        fs::create_dir_all(&b3).unwrap();
        let plain = WriteOptions { compress: false, index: ContentIndex::default(), registry: Vec::new() };
        let reused = write_backup(&b3, &game, &roots, &[scanned(&src)], "manual", Some(&prev), plain).unwrap().manifest;
        assert_eq!(reused.files[0].compression, manifest::COMPRESSION_GZIP);
        assert_eq!(manifest::sha256_stored(&b3.join("home/save.sav"), &reused.files[0].compression).unwrap(), m.files[0].sha256);
    }

    #[cfg(unix)]
    #[test]
    fn identical_content_is_hard_linked_across_backups_and_paths() {
        use std::os::unix::fs::MetadataExt;

        let dir = tempfile::tempdir().unwrap();
        let game_dir = dir.path().join("Game [g]");
        fs::create_dir_all(&game_dir).unwrap();
        let src = dir.path().join("save.sav");
        let body = b"compressible save data ".repeat(64);
        fs::write(&src, &body).unwrap();
        let roots = roots(dir.path());
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };

        let b1 = game_dir.join("20260101T000000Z");
        fs::create_dir_all(&b1).unwrap();
        let compress = WriteOptions { compress: true, index: ContentIndex::default(), registry: Vec::new() };
        let m1 = write_backup(&b1, &game, &roots, &[scanned(&src)], "manual", None, compress.clone()).unwrap().manifest;
        assert_eq!(m1.files[0].compression, manifest::COMPRESSION_GZIP);

        // A different path with the same bytes in a new backup is hard-linked
        // to the stored file of the earlier backup.
        let other = dir.path().join("other.sav");
        fs::write(&other, &body).unwrap();
        let mut other_scanned = scanned(&other);
        other_scanned.rel = "other.sav".into();
        let b2 = game_dir.join("20260102T000000Z");
        fs::create_dir_all(&b2).unwrap();
        let index = content_index(&game_dir, &b2);
        let m2 = write_backup(
            &b2,
            &game,
            &roots,
            &[other_scanned],
            "manual",
            None,
            WriteOptions { compress: true, index, registry: Vec::new() },
        )
        .unwrap()
        .manifest;
        assert_eq!(m2.files[0].compression, manifest::COMPRESSION_GZIP);
        assert_eq!(m2.files[0].sha256, m1.files[0].sha256);
        let p1 = b1.join("home/save.sav");
        let p2 = b2.join("home/other.sav");
        assert_eq!(fs::metadata(&p1).unwrap().ino(), fs::metadata(&p2).unwrap().ino(), "same content is hard-linked");
        assert_eq!(fs::metadata(&p1).unwrap().nlink(), 2);

        // Deleting the first backup keeps the second copy intact.
        fs::remove_dir_all(&b1).unwrap();
        assert_eq!(manifest::sha256_stored(&p2, &m2.files[0].compression).unwrap(), m2.files[0].sha256);
        let decoded = dir.path().join("decoded.sav");
        assert_eq!(manifest::decode_stored_file(&p2, &m2.files[0].compression, &decoded).unwrap().1, m2.files[0].sha256);
        assert_eq!(fs::read(&decoded).unwrap(), body);
    }

    #[test]
    fn a_failed_record_keeps_the_backup_and_still_prunes() {
        let _serial = IN_FLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("save.sav"), b"hello").unwrap();
        let backups = dir.path().join("backups");
        let mut cfg = SavesSettings {
            mode: "manual".into(),
            backup_path: backups.to_string_lossy().into_owned(),
            keep_backups: 1,
            ..Default::default()
        };
        cfg.game_paths.insert(
            "sideload:g".into(),
            SavesGamePaths {
                paths: vec![SavesPath { root: "home".into(), path: "save.sav".into(), extra: Default::default() }],
                registry: Vec::new(),
                extra: Default::default(),
            },
        );
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let game_dir = backups.join(manifest::game_folder(&game.title, &game.app_name));
        let old = game_dir.join("manual-20200101T000000Z");
        fs::create_dir_all(&old).unwrap();
        let old_manifest = Manifest {
            format: manifest::FORMAT,
            app: game.app_name.clone(),
            title: game.title.clone(),
            created: "2020-01-01T00:00:00.000Z".into(),
            mode: "manual".into(),
            writer: manifest::WRITER.into(),
            ..Default::default()
        };
        manifest::write_manifest(&old, &old_manifest).unwrap();
        let host = StubHost {
            home: home.to_string_lossy().into_owned(),
            data: dir.path().join("data"),
            cfg,
            fail_record: true,
            recorded: std::cell::Cell::new(0),
            registry: None,
            manifest: None,
        };

        let result = backup_for_game(&host, &game, BackupReason::Manual);
        assert!(result.ran, "the saved backup is kept when recording it fails: {result:?}");
        assert_eq!(result.error, None);
        let path = PathBuf::from(result.backup_path.expect("the backup path is reported"));
        assert!(path.join("manifest.json").is_file());
        assert!(path.join("home/save.sav").is_file());
        assert!(!old.exists(), "retention still prunes old backups");
        assert_eq!(host.recorded.get(), 1, "the record failure is not turned into an error record");
    }

    fn registry_cfg(hive: &str, path: &str, mode: &str, backups: &Path) -> SavesSettings {
        let mut cfg = SavesSettings { mode: mode.into(), backup_path: backups.to_string_lossy().into_owned(), ..Default::default() };
        cfg.game_paths.insert(
            "sideload:g".into(),
            SavesGamePaths {
                paths: Vec::new(),
                registry: vec![SavesRegistryPath { hive: hive.into(), path: path.into(), extra: Default::default() }],
                extra: Default::default(),
            },
        );
        cfg
    }

    #[test]
    fn registry_only_backup_snapshots_keys_and_skips_unchanged() {
        let _serial = IN_FLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let backups = dir.path().join("backups");
        let memory = std::sync::Arc::new(MemoryRegistry::new());
        memory
            .upsert(
                RegistryHive::CurrentUser,
                RegistryKey {
                    path: r"Software\Game".into(),
                    values: vec![RegistryValue { name: "Save".into(), data: RegistryData::Sz("hero".into()) }],
                },
            )
            .unwrap();
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let cfg = registry_cfg("HKCU", r"Software\Game", "auto", &backups);
        let host = StubHost {
            home: home.to_string_lossy().into_owned(),
            data: dir.path().join("data"),
            cfg,
            fail_record: false,
            recorded: std::cell::Cell::new(0),
            registry: Some(memory.clone()),
            manifest: None,
        };

        let first = backup_for_game(&host, &game, BackupReason::Auto);
        assert!(first.ran, "{first:?}");
        assert_eq!(first.skipped_reason, None);
        assert_eq!(first.files, Some(0));
        let first_dir = PathBuf::from(first.backup_path.clone().unwrap());
        let m1 = manifest::read_manifest(&first_dir).unwrap();
        assert_eq!(m1.files.len(), 0);
        assert_eq!(m1.registry.len(), 1);
        assert_eq!(m1.registry[0].hive, "HKCU");
        assert_eq!(m1.registry[0].path, r"Software\Game");
        assert_eq!(m1.registry[0].stored, "0.json");
        assert!(m1.total_bytes() > 0);
        let stored = first_dir.join("registry/0.json");
        let snapshot_bytes = fs::read(&stored).unwrap();
        assert_eq!(snapshot_bytes.len() as u64, m1.registry[0].size);
        assert_eq!(manifest::sha256_bytes(&snapshot_bytes), m1.registry[0].sha256);
        let snapshot: RegistrySnapshot = serde_json::from_slice(&snapshot_bytes).unwrap();
        assert_eq!(snapshot.hive, "HKCU");
        assert_eq!(snapshot.path, r"Software\Game");
        assert_eq!(snapshot.keys.len(), 1);
        assert_eq!(snapshot.keys[0].values[0].data, RegistryData::Sz("hero".into()));

        let second = backup_for_game(&host, &game, BackupReason::Auto);
        assert!(!second.ran);
        assert_eq!(second.skipped_reason.as_deref(), Some("unchanged"));

        // A damaged snapshot copy in the previous backup no longer stands in
        // for the registry, so the next automatic backup is taken again.
        fs::write(&stored, b"{}").unwrap();
        let repaired = backup_for_game(&host, &game, BackupReason::Auto);
        assert!(repaired.ran, "a damaged registry snapshot triggers a new backup: {repaired:?}");
        assert_eq!(repaired.skipped_reason, None);
        assert!(repaired.warnings.is_empty(), "{:?}", repaired.warnings);
        let repaired_dir = PathBuf::from(repaired.backup_path.unwrap());
        let mr = manifest::read_manifest(&repaired_dir).unwrap();
        let repaired_bytes = fs::read(repaired_dir.join("registry/0.json")).unwrap();
        assert_eq!(manifest::sha256_bytes(&repaired_bytes), mr.registry[0].sha256);
        assert_eq!(repaired_bytes, snapshot_bytes);

        memory
            .upsert(
                RegistryHive::CurrentUser,
                RegistryKey {
                    path: r"Software\Game".into(),
                    values: vec![RegistryValue { name: "Save".into(), data: RegistryData::Sz("villain".into()) }],
                },
            )
            .unwrap();
        let third = backup_for_game(&host, &game, BackupReason::Auto);
        assert!(third.ran, "a changed registry value makes a new backup: {third:?}");
        let third_dir = PathBuf::from(third.backup_path.unwrap());
        let m3 = manifest::read_manifest(&third_dir).unwrap();
        assert_ne!(m3.registry[0].sha256, m1.registry[0].sha256);
        assert_ne!(third_dir, first_dir);
    }

    #[test]
    fn wine_registry_backup_reports_unreadable_files_and_fails_registry_only() {
        let _serial = IN_FLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("save.sav"), b"hello").unwrap();
        let prefix = dir.path().join("prefix");
        fs::create_dir_all(&prefix).unwrap();
        fs::write(prefix.join("user.reg"), b"not a wine registry file\n").unwrap();
        let backups = dir.path().join("backups");
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let mut cfg = registry_cfg("HKCU", r"Software\Game", "manual", &backups);
        cfg.game_paths.get_mut("sideload:g").unwrap().paths.push(SavesPath {
            root: "home".into(),
            path: "save.sav".into(),
            extra: Default::default(),
        });
        let host = StubHost {
            home: home.to_string_lossy().into_owned(),
            data: dir.path().join("data"),
            cfg,
            fail_record: false,
            recorded: std::cell::Cell::new(0),
            registry: Some(std::sync::Arc::new(WineRegistry::new(&prefix))),
            manifest: None,
        };

        let result = backup_for_game(&host, &game, BackupReason::Manual);
        assert!(result.ran, "the files are still backed up: {result:?}");
        assert_eq!(result.files, Some(1));
        assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
        assert!(result.warnings[0].contains("not a Wine registry file"), "{:?}", result.warnings);
        let backup_dir = PathBuf::from(result.backup_path.unwrap());
        let m = manifest::read_manifest(&backup_dir).unwrap();
        assert!(m.registry.is_empty());
        assert_eq!(m.files.len(), 1);

        // No save files and only a broken registry file: an error, no backup.
        fs::remove_file(home.join("save.sav")).unwrap();
        let failed = backup_for_game(&host, &game, BackupReason::Manual);
        assert!(!failed.ran);
        let error = failed.error.expect("the registry failure is reported");
        assert!(error.contains("not a Wine registry file"), "{error}");
    }

    #[test]
    fn missing_registry_backend_is_reported_as_a_warning() {
        let _serial = IN_FLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("save.sav"), b"hello").unwrap();
        let backups = dir.path().join("backups");
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let mut cfg = registry_cfg("HKCU", r"Software\Game", "manual", &backups);
        cfg.game_paths.get_mut("sideload:g").unwrap().paths.push(SavesPath {
            root: "home".into(),
            path: "save.sav".into(),
            extra: Default::default(),
        });
        let host = StubHost {
            home: home.to_string_lossy().into_owned(),
            data: dir.path().join("data"),
            cfg,
            fail_record: false,
            recorded: std::cell::Cell::new(0),
            registry: None,
            manifest: None,
        };

        let result = backup_for_game(&host, &game, BackupReason::Manual);
        assert!(result.ran, "the save file is still backed up: {result:?}");
        assert_eq!(result.files, Some(1));
        assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
        assert!(result.warnings[0].contains("prefix does not exist"), "{:?}", result.warnings);

        fs::remove_file(home.join("save.sav")).unwrap();
        let failed = backup_for_game(&host, &game, BackupReason::Manual);
        assert!(!failed.ran);
        assert!(failed.error.expect("the missing registry backend is reported").contains("prefix does not exist"));
    }

    #[test]
    fn wine_registry_fixture_backup_writes_a_snapshot() {
        let _serial = IN_FLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let prefix = dir.path().join("prefix");
        fs::create_dir_all(&prefix).unwrap();
        let fixture = "WINE REGISTRY Version 2\n;; All keys relative to \\\\User\\\\S-1-5-21-0-0-0-1000\n\n[Software\\\\Game] 1700000000\n#time=1d2e3f\n\"Save\"=\"hero\"\n";
        fs::write(prefix.join("user.reg"), fixture).unwrap();
        let backups = dir.path().join("backups");
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let cfg = registry_cfg("HKCU", r"Software\Game", "manual", &backups);
        let host = StubHost {
            home: home.to_string_lossy().into_owned(),
            data: dir.path().join("data"),
            cfg,
            fail_record: false,
            recorded: std::cell::Cell::new(0),
            registry: Some(std::sync::Arc::new(WineRegistry::new(&prefix))),
            manifest: None,
        };
        let result = backup_for_game(&host, &game, BackupReason::Manual);
        assert!(result.ran, "{result:?}");
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        let backup_dir = PathBuf::from(result.backup_path.unwrap());
        let m = manifest::read_manifest(&backup_dir).unwrap();
        assert_eq!(m.registry.len(), 1);
        assert_eq!(m.registry[0].hive, "HKCU");
        assert_eq!(m.registry[0].path, r"Software\Game");
        let snapshot: RegistrySnapshot = serde_json::from_slice(&fs::read(backup_dir.join("registry/0.json")).unwrap()).unwrap();
        assert_eq!(snapshot.keys.len(), 1);
        assert_eq!(snapshot.keys[0].values[0].name, "Save");
        assert_eq!(snapshot.keys[0].values[0].data, RegistryData::Sz("hero".into()));
    }

    fn manifest_registry(entries: &[&str]) -> std::sync::Arc<crate::model::Manifest> {
        let mut registry = BTreeMap::new();
        for entry in entries {
            registry.insert((*entry).to_string(), crate::model::RegistryEntry::default());
        }
        let game_entry = crate::model::GameEntry { registry, ..Default::default() };
        std::sync::Arc::new(crate::model::Manifest::new(BTreeMap::from([("Game".to_string(), game_entry)])))
    }

    #[test]
    fn manifest_registry_keys_merge_with_configured_keys_and_skip_unsupported_entries() {
        let _serial = IN_FLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("save.sav"), b"hello").unwrap();
        let backups = dir.path().join("backups");
        let memory = std::sync::Arc::new(MemoryRegistry::new());
        memory
            .upsert(
                RegistryHive::CurrentUser,
                RegistryKey {
                    path: r"Software\Game".into(),
                    values: vec![RegistryValue { name: "Save".into(), data: RegistryData::Sz("hero".into()) }],
                },
            )
            .unwrap();
        memory
            .upsert(
                RegistryHive::LocalMachine,
                RegistryKey {
                    path: r"SOFTWARE\ManifestGame\Save".into(),
                    values: vec![RegistryValue { name: "Saved".into(), data: RegistryData::Sz("1".into()) }],
                },
            )
            .unwrap();
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let mut cfg = registry_cfg("HKCU", r"Software\Game", "manual", &backups);
        cfg.game_paths.get_mut("sideload:g").unwrap().paths.push(SavesPath {
            root: "home".into(),
            path: "save.sav".into(),
            extra: Default::default(),
        });
        let host = StubHost {
            home: home.to_string_lossy().into_owned(),
            data: dir.path().join("data"),
            cfg: cfg.clone(),
            fail_record: false,
            recorded: std::cell::Cell::new(0),
            registry: Some(memory.clone()),
            manifest: Some(manifest_registry(&[
                "HKEY_CURRENT_USER/Software/Game",
                "HKEY_LOCAL_MACHINE/SOFTWARE/ManifestGame/Save",
                "HKEY_CURRENT_USER/Software/Wild*/Save",
            ])),
        };

        let result = backup_for_game(&host, &game, BackupReason::Manual);
        assert!(result.ran, "{result:?}");
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        let backup_dir = PathBuf::from(result.backup_path.unwrap());
        let m = manifest::read_manifest(&backup_dir).unwrap();
        assert_eq!(m.registry.len(), 2, "the duplicate configured and manifest key is stored once: {:?}", m.registry);
        assert!(m.registry.iter().any(|r| r.hive == "HKCU" && r.path == r"Software\Game"));
        assert!(m.registry.iter().any(|r| r.hive == "HKLM" && r.path == r"SOFTWARE\ManifestGame\Save"));

        let (snapshots, failed) = collect_registry_snapshots(
            &StubHost {
                home: home.to_string_lossy().into_owned(),
                data: dir.path().join("data"),
                cfg,
                fail_record: false,
                recorded: std::cell::Cell::new(0),
                registry: None,
                manifest: Some(manifest_registry(&["HKEY_LOCAL_MACHINE/SOFTWARE/ManifestGame/Save"])),
            },
            &game,
            &registry_cfg("HKCU", r"Software\Game", "manual", &backups),
        );
        assert!(snapshots.is_empty());
        assert_eq!(failed.len(), 1, "only the configured key reports the missing backend: {failed:?}");
        assert!(failed[0].contains("Software\\Game"), "{failed:?}");
    }

    #[test]
    fn manifest_registry_keys_are_backed_up_without_configured_keys() {
        let _serial = IN_FLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let backups = dir.path().join("backups");
        let memory = std::sync::Arc::new(MemoryRegistry::new());
        memory
            .upsert(
                RegistryHive::LocalMachine,
                RegistryKey {
                    path: r"SOFTWARE\ManifestGame\Save".into(),
                    values: vec![RegistryValue { name: "Saved".into(), data: RegistryData::Sz("1".into()) }],
                },
            )
            .unwrap();
        let game = SavesGame { app_name: "g".into(), title: "Game".into(), runner: "sideload".into(), steam_app_id: None };
        let cfg = SavesSettings { mode: "manual".into(), backup_path: backups.to_string_lossy().into_owned(), ..Default::default() };
        let host = StubHost {
            home: home.to_string_lossy().into_owned(),
            data: dir.path().join("data"),
            cfg,
            fail_record: false,
            recorded: std::cell::Cell::new(0),
            registry: Some(memory),
            manifest: Some(manifest_registry(&["HKEY_LOCAL_MACHINE/SOFTWARE/ManifestGame/Save"])),
        };

        let result = backup_for_game(&host, &game, BackupReason::Manual);
        assert!(result.ran, "{result:?}");
        assert_eq!(result.files, Some(0));
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        let backup_dir = PathBuf::from(result.backup_path.unwrap());
        let m = manifest::read_manifest(&backup_dir).unwrap();
        assert_eq!(m.registry.len(), 1);
        assert_eq!(m.registry[0].hive, "HKLM");
        assert_eq!(m.registry[0].path, r"SOFTWARE\ManifestGame\Save");
    }
}
