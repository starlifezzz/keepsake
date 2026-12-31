//! Restoring a backup into the game's folders as they are now: the current
//! prefix / install folder / Steam userdata replace the roots recorded in
//! the manifest (cross-prefix redirect), with an undo copy of what the
//! restore overwrites.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use indexmap::IndexMap;

use super::backup::{InFlight, SavesGame};
use super::legacy;
use super::list::{BackupEntry, BackupFormat};
use super::manifest::{self, Manifest, ManifestFile, ManifestRegistry};
use super::registry::{self, RegistryBackend, RegistryHive, RegistryKey, RegistrySnapshot};
use super::roots::{self, GameRoots};
use crate::host::SavesHost;

pub use super::roots::wine_user;

/// The places a backup is put back into.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreTarget {
    /// The active prefix (the folder holding `drive_c`): Steam's
    /// `compatdata/<id>/pfx` or the game's Wine prefix.
    pub prefix: Option<PathBuf>,
    /// The Wine user inside it (`steamuser` in Proton prefixes).
    pub user: Option<String>,
    /// The game's install folder (saves kept next to the game).
    pub install_dir: Option<PathBuf>,
    /// Steam's `userdata` folder, for Steam games.
    pub steam_userdata: Option<PathBuf>,
    /// The user's home folder.
    pub home: Option<PathBuf>,
    /// The game runs through Wine / Proton.
    pub needs_prefix: bool,
    /// Extra folders where `absolute` entries may be restored: the game's
    /// configured and learned absolute save locations.
    pub extra_absolute: Vec<PathBuf>,
}

impl RestoreTarget {
    /// A Wine / Proton game whose prefix does not exist yet.
    pub fn missing_prefix(&self) -> bool {
        self.needs_prefix && self.prefix.is_none()
    }
}

/// The target folders of `game` as they are now.
pub fn target_for_game(host: &dyn SavesHost, game: &SavesGame) -> RestoreTarget {
    let roots = roots::game_roots(host, game);
    let mut target = target_from_roots(&roots);
    target.extra_absolute = absolute_restore_bases(host, game, &roots);
    target
}

fn target_from_roots(roots: &GameRoots) -> RestoreTarget {
    RestoreTarget {
        prefix: roots.prefix.as_ref().map(PathBuf::from),
        user: roots.prefix.as_deref().and_then(|p| roots::wine_user(Path::new(p), None)),
        install_dir: roots.install.as_ref().map(PathBuf::from),
        steam_userdata: roots.userdata.as_ref().map(PathBuf::from),
        home: (!roots.home.is_empty()).then(|| PathBuf::from(&roots.home)),
        needs_prefix: roots.windows_game,
        extra_absolute: Vec::new(),
    }
}

/// The game's configured and learned absolute save locations: restore may
/// write `absolute` entries inside these folders or the game's roots.
fn absolute_restore_bases(host: &dyn SavesHost, game: &SavesGame, roots: &GameRoots) -> Vec<PathBuf> {
    let cfg = host.load_saves_settings().unwrap_or_default();
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |root: &str, path: &str| {
        if !root.eq_ignore_ascii_case("absolute") {
            return;
        }
        if let Some(expanded) = roots::expand_home(path, &roots.home) {
            let p = PathBuf::from(expanded);
            if p.is_absolute() && !out.iter().any(|x| roots::paths_same(x, &p)) {
                out.push(p);
            }
        }
    };
    if let Some(g) = cfg.game_paths_for(&game.runner, &game.app_name) {
        for e in &g.paths {
            push(&e.root, &e.path);
        }
    }
    for e in cfg.learned_for(&game.runner, &game.app_name) {
        push(&e.root, &e.path);
    }
    out
}

/// How one file of the backup relates to its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreStatus {
    /// The target does not exist yet.
    New,
    /// The target exists with different contents and would be replaced.
    Replaced,
    /// The target already holds this exact file.
    Unchanged,
}

/// Where one file's bytes come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SourceRef {
    /// A file inside the backup folder (`manifest` / old script layout),
    /// and its compression (`""` for plain).
    Stored { path: PathBuf, compression: String },
    /// A file of an old Ludusavi backup (zip entry or unpacked folder).
    Legacy { backup: legacy::LegacyBackup, file: legacy::LegacyFile },
}

/// One file of the previewed restore.
#[derive(Debug, Clone)]
pub struct PlannedFile {
    /// Display path: the original absolute path, or `root:rel` for new backups.
    pub original: String,
    pub target: PathBuf,
    pub size: u64,
    pub sha256: String,
    pub status: RestoreStatus,
    pub selected: bool,
    pub(crate) source: SourceRef,
}

/// A shared registry backend carried by a restore plan.
#[derive(Clone)]
pub(crate) struct SharedRegistry(Arc<dyn RegistryBackend>);

impl std::fmt::Debug for SharedRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RegistryBackend")
    }
}

/// One registry key subtree of the previewed restore.
#[derive(Debug, Clone)]
pub struct PlannedRegistry {
    /// Display path: `HKEY_CURRENT_USER\Software\Game`.
    pub display: String,
    pub hive: RegistryHive,
    /// Key path below the hive root (back slashes).
    pub path: String,
    pub size: u64,
    pub sha256: String,
    /// The verified snapshot to put back.
    pub snapshot: RegistrySnapshot,
    /// What the key holds now; `None` when it does not exist yet.
    pub current: Option<Vec<RegistryKey>>,
    pub status: RestoreStatus,
    pub selected: bool,
}

/// A previewed restore.
#[derive(Debug, Clone)]
pub struct RestorePlan {
    pub backup: BackupEntry,
    pub target: RestoreTarget,
    pub files: Vec<PlannedFile>,
    /// Registry key subtrees of the backup.
    pub registry: Vec<PlannedRegistry>,
    /// Files whose location could not be mapped to the current setup.
    pub unresolved: Vec<(String, String)>,
    pub(crate) registry_backend: Option<SharedRegistry>,
}

impl RestorePlan {
    pub fn selected(&self) -> impl Iterator<Item = &PlannedFile> {
        self.files.iter().filter(|f| f.selected)
    }

    pub fn selected_registry(&self) -> impl Iterator<Item = &PlannedRegistry> {
        self.registry.iter().filter(|r| r.selected)
    }

    /// Files that would replace different ones on disk.
    pub fn overwrites(&self) -> usize {
        self.selected().filter(|f| f.status == RestoreStatus::Replaced).count()
    }

    /// Whether anything is selected to restore.
    pub fn has_selection(&self) -> bool {
        self.selected().next().is_some() || self.selected_registry().next().is_some()
    }
}

/// How a restore went.
#[derive(Debug, Clone)]
pub struct RestoreOutcome {
    /// Files written (new or replaced).
    pub written: usize,
    /// Registry keys written (new or replaced).
    pub registry_written: usize,
    /// Already identical, left alone.
    pub unchanged: usize,
    /// `(path, error)` of files and registry keys that could not be written.
    pub failed: Vec<(String, String)>,
    /// The copy to undo it with (`None` when nothing was written).
    pub undo: Option<undo::UndoRecord>,
    /// The `pre-restore` backup of the files it replaced, when one was made.
    pub pre_restore: Option<String>,
}

/// Rewrites the Wine user folder in a stored prefix-relative path to the
/// current prefix's user, so saves land in the right profile.
fn rewrite_user(rel: &str, new_user: Option<&str>) -> String {
    let normalized = rel.replace('\\', "/");
    let marker = "drive_c/users/";
    if let Some(rest) = normalized.strip_prefix(marker) {
        if let Some((old_user, tail)) = rest.split_once('/') {
            if old_user != "Public" && old_user != "Default" && !tail.is_empty() {
                if let Some(u) = new_user.filter(|u| !u.is_empty()) {
                    if old_user != u {
                        return format!("{marker}{u}/{tail}");
                    }
                }
            }
        }
    }
    normalized
}

fn has_parent_dir(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

/// Resolves symlinks in the longest existing part of `path` and keeps the
/// rest, so a link pointing outside a folder is caught by the check.
fn resolve_existing(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = fs::canonicalize(&existing) {
            let mut out = real;
            for part in tail.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent()) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                existing = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

#[cfg(windows)]
fn path_starts_with(path: &Path, base: &Path) -> bool {
    let mut parts = path.components();
    for b in base.components() {
        let Some(p) = parts.next() else { return false };
        if !p.as_os_str().to_string_lossy().eq_ignore_ascii_case(&b.as_os_str().to_string_lossy()) {
            return false;
        }
    }
    true
}

#[cfg(not(windows))]
fn path_starts_with(path: &Path, base: &Path) -> bool {
    path.starts_with(base)
}

fn inside_base(path: &Path, base: &Path) -> bool {
    let real = resolve_existing(path);
    path_starts_with(&real, base) || path_starts_with(&real, &resolve_existing(base))
}

/// An `absolute` restore may only write inside the game's current roots or
/// one of its configured / learned absolute save locations.
fn absolute_path_allowed(path: &Path, target: &RestoreTarget) -> bool {
    if !path.is_absolute() || has_parent_dir(path) {
        return false;
    }
    let roots = [target.prefix.as_deref(), target.install_dir.as_deref(), target.steam_userdata.as_deref(), target.home.as_deref()];
    roots.into_iter().flatten().chain(target.extra_absolute.iter().map(PathBuf::as_path)).any(|base| inside_base(path, base))
}

fn resolve_target(root: &str, rel: &str, target: &RestoreTarget) -> Result<PathBuf, String> {
    match root.trim().to_ascii_lowercase().as_str() {
        "absolute" => {
            let p = PathBuf::from(rel);
            if !p.is_absolute() {
                Err("not an absolute path".into())
            } else if !absolute_path_allowed(&p, target) {
                Err("the path is outside the game's folders".into())
            } else {
                Ok(p)
            }
        }
        "prefix" => {
            let base = target.prefix.as_ref().ok_or_else(|| "the game's prefix does not exist yet".to_string())?;
            Ok(base.join(rewrite_user(rel, target.user.as_deref())))
        }
        "install" => {
            let base = target.install_dir.as_ref().ok_or_else(|| "the game's install folder is unknown".to_string())?;
            Ok(base.join(rel))
        }
        "userdata" => {
            let base = target.steam_userdata.as_ref().ok_or_else(|| "Steam's userdata folder is unknown".to_string())?;
            Ok(base.join(rel))
        }
        "home" => {
            let base = target.home.as_ref().ok_or_else(|| "the home folder is unknown".to_string())?;
            Ok(base.join(rel))
        }
        other => Err(format!("unknown save root '{other}'")),
    }
}

fn legacy_target(original: &str, target: &RestoreTarget) -> Result<PathBuf, String> {
    let norm = original.replace('\\', "/");
    let rel = if let Some(idx) = norm.find("/drive_c/") { Some(&norm[idx + 1..]) } else { norm.strip_prefix("drive_c/") };
    if let Some(rel) = rel {
        let base = target.prefix.as_ref().ok_or_else(|| "the game's prefix does not exist yet".to_string())?;
        let rewritten = rewrite_user(rel, target.user.as_deref());
        return Ok(base.join(rewritten));
    }
    Err("cannot map the old save path to the current setup".into())
}

fn target_status(target: &Path, sha256: &str) -> RestoreStatus {
    if !target.exists() {
        RestoreStatus::New
    } else if !sha256.is_empty() && manifest::sha256_file(target).ok().as_deref() == Some(sha256) {
        RestoreStatus::Unchanged
    } else {
        RestoreStatus::Replaced
    }
}

pub fn plan_from_manifest(mf: &Manifest, dir: &Path, entry: &BackupEntry, target: &RestoreTarget) -> RestorePlan {
    plan_from_manifest_with_backend(mf, dir, entry, target, None)
}

pub fn plan_from_manifest_with_backend(
    mf: &Manifest,
    dir: &Path,
    entry: &BackupEntry,
    target: &RestoreTarget,
    backend: Option<&Arc<dyn RegistryBackend>>,
) -> RestorePlan {
    let mut files = Vec::new();
    let mut unresolved = Vec::new();
    for f in &mf.files {
        let display = if f.root.eq_ignore_ascii_case("absolute") {
            f.rel.clone()
        } else {
            match mf.roots.get(&f.root) {
                Some(base) => format!("{}/{}", base.trim_end_matches(['/', '\\']), f.rel),
                None => format!("{}:{}", f.root, f.rel),
            }
        };
        let Some(stored) = manifest::stored_rel(&f.root, &f.rel) else {
            unresolved.push((display, "unsafe path in the backup".into()));
            continue;
        };
        let target_path = match resolve_target(&f.root, &f.rel, target) {
            Ok(p) => p,
            Err(e) => {
                unresolved.push((display, e));
                continue;
            }
        };
        let status = target_status(&target_path, &f.sha256);
        files.push(PlannedFile {
            original: display,
            target: target_path,
            size: f.size,
            sha256: f.sha256.clone(),
            status,
            selected: true,
            source: SourceRef::Stored { path: dir.join(stored), compression: f.compression.clone() },
        });
    }
    let mut registry = Vec::new();
    for r in &mf.registry {
        let fallback = format!("{}\\{}", r.hive, r.path);
        let Some(hive) = RegistryHive::parse(&r.hive) else {
            unresolved.push((fallback, "unknown registry hive in the backup".into()));
            continue;
        };
        let Some(key_path) = registry::normalize_key_path(&r.path) else {
            unresolved.push((fallback, "invalid registry key path in the backup".into()));
            continue;
        };
        let display = hive.display_path(&key_path);
        let Some(stored) = manifest::registry_stored_rel(&r.stored) else {
            unresolved.push((display, "unsafe registry path in the backup".into()));
            continue;
        };
        let stored_path = dir.join(stored);
        let bytes = match fs::read(&stored_path) {
            Ok(bytes) => bytes,
            Err(e) => {
                unresolved.push((display, format!("the registry snapshot is missing or unreadable: {e}")));
                continue;
            }
        };
        if bytes.len() as u64 != r.size {
            unresolved.push((display, format!("the registry snapshot has {} bytes but the manifest records {}", bytes.len(), r.size)));
            continue;
        }
        if !r.sha256.is_empty() && manifest::sha256_bytes(&bytes) != r.sha256.to_ascii_lowercase() {
            unresolved.push((display, "the registry snapshot does not match the checksum in its manifest".into()));
            continue;
        }
        let snapshot: RegistrySnapshot = match serde_json::from_slice(&bytes) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                unresolved.push((display, "the registry snapshot cannot be read".into()));
                continue;
            }
        };
        let snapshot = match registry::validated_snapshot(&snapshot) {
            Ok(snapshot) => snapshot,
            Err(e) => {
                unresolved.push((display, e));
                continue;
            }
        };
        let same_root = snapshot.hive() == Some(hive) && snapshot.normalized_path().is_some_and(|p| p.eq_ignore_ascii_case(&key_path));
        if !same_root {
            unresolved.push((display, "the registry snapshot does not match the manifest".into()));
            continue;
        }
        let Some(backend) = backend else {
            let why =
                if target.missing_prefix() { "the game's prefix does not exist yet" } else { "registry keys cannot be restored here" };
            unresolved.push((display, why.into()));
            continue;
        };
        let current = match backend.read_key(hive, &key_path) {
            Ok(current) => current,
            Err(e) => {
                unresolved.push((display, e));
                continue;
            }
        };
        let status = match &current {
            None => RestoreStatus::New,
            Some(keys) => {
                let mut now = RegistrySnapshot { hive: hive.as_str().into(), path: key_path.clone(), keys: keys.clone() };
                now.normalize();
                if now.keys == snapshot.keys {
                    RestoreStatus::Unchanged
                } else {
                    RestoreStatus::Replaced
                }
            }
        };
        registry.push(PlannedRegistry {
            display,
            hive,
            path: key_path,
            size: r.size,
            sha256: r.sha256.clone(),
            snapshot,
            current,
            status,
            selected: true,
        });
    }
    RestorePlan {
        backup: entry.clone(),
        target: target.clone(),
        files,
        registry,
        unresolved,
        registry_backend: backend.map(|b| SharedRegistry(b.clone())),
    }
}

pub fn plan_from_legacy(backup: &legacy::LegacyBackup, entry: &BackupEntry, target: &RestoreTarget) -> RestorePlan {
    let mut files = Vec::new();
    let mut unresolved = Vec::new();
    for lf in &backup.files {
        match legacy_target(&lf.original, target) {
            Ok(target_path) => {
                let status = if target_path.exists() { RestoreStatus::Replaced } else { RestoreStatus::New };
                files.push(PlannedFile {
                    original: lf.original.clone(),
                    target: target_path,
                    size: lf.size,
                    sha256: String::new(),
                    status,
                    selected: true,
                    source: SourceRef::Legacy { backup: backup.clone(), file: lf.clone() },
                });
            }
            Err(e) => unresolved.push((lf.original.clone(), e)),
        }
    }
    RestorePlan { backup: entry.clone(), target: target.clone(), files, registry: Vec::new(), unresolved, registry_backend: None }
}

/// Previews the restore: where each file of the backup lands in the game's
/// current folders.
pub fn plan_restore(host: &dyn SavesHost, game: &SavesGame, entry: &BackupEntry) -> Result<RestorePlan, String> {
    let roots = roots::game_roots(host, game);
    let mut target = target_from_roots(&roots);
    target.extra_absolute = absolute_restore_bases(host, game, &roots);
    let backend = host.registry_backend(game);
    match entry.format {
        BackupFormat::Own | BackupFormat::LegacyScript => {
            let dir = entry.path.clone();
            let manifest = manifest::read_manifest(&dir).ok_or_else(|| "the backup's manifest is missing or unreadable".to_string())?;
            if !manifest.is_valid() {
                return Err("the backup's manifest has an unsupported version".into());
            }
            Ok(plan_from_manifest_with_backend(&manifest, &dir, entry, &target, backend.as_ref()))
        }
        BackupFormat::LegacyLudusavi => {
            let game_dir =
                if entry.path.is_dir() { entry.path.clone() } else { entry.path.parent().map(Path::to_path_buf).unwrap_or_default() };
            let list = legacy::read_mapping(&game_dir)?;
            let backup =
                list.into_iter().find(|b| b.name == entry.id).ok_or_else(|| "the old backup is no longer in mapping.yaml".to_string())?;
            Ok(plan_from_legacy(&backup, entry, &target))
        }
    }
}

fn verify_stored_file(src: &Path, compression: &str, tmp: &Path, expected_size: u64, expected_sha256: &str) -> io::Result<()> {
    let (size, sha256) = manifest::decode_stored_file(src, compression, tmp)?;
    if size != expected_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("the backup file has {size} bytes but the manifest records {expected_size}"),
        ));
    }
    if !expected_sha256.is_empty() && sha256 != expected_sha256 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the backup file does not match the checksum in its manifest"));
    }
    Ok(())
}

fn extract_verified_legacy_file(backup: &legacy::LegacyBackup, file: &legacy::LegacyFile, tmp: &Path) -> io::Result<()> {
    legacy::extract_to(backup, file, tmp)?;
    let size = fs::metadata(tmp)?.len();
    if size != file.size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("the backup file has {size} bytes but the mapping records {}", file.size),
        ));
    }
    if !file.hash.is_empty() {
        let sha1 = crate::util::sha1::sha1_file(tmp)?;
        if !sha1.eq_ignore_ascii_case(&file.hash) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the backup file does not match the checksum in its mapping"));
        }
    }
    Ok(())
}

fn write_planned(f: &PlannedFile) -> io::Result<()> {
    let dst = &f.target;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = crate::util::fs::temp_sibling(dst);
    let written = (|| {
        match &f.source {
            SourceRef::Stored { path, compression } => verify_stored_file(path, compression, &tmp, f.size, &f.sha256)?,
            SourceRef::Legacy { backup, file } => extract_verified_legacy_file(backup, file, &tmp)?,
        }
        crate::util::fs::replace_file(&tmp, dst)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// Why a restore could not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreError {
    /// Another backup or restore is running.
    Busy,
    /// No file of the plan was selected.
    NoFiles,
    /// The restore stopped with this message.
    Message(String),
}

/// The folders of `target` as the manifest of a backup records them.
fn manifest_roots(target: &RestoreTarget) -> IndexMap<String, String> {
    let mut map = IndexMap::new();
    if let Some(p) = &target.prefix {
        map.insert("prefix".into(), p.to_string_lossy().into_owned());
    }
    if let Some(p) = &target.install_dir {
        map.insert("install".into(), p.to_string_lossy().into_owned());
    }
    if let Some(p) = &target.steam_userdata {
        map.insert("userdata".into(), p.to_string_lossy().into_owned());
    }
    if let Some(p) = &target.home {
        map.insert("home".into(), p.to_string_lossy().into_owned());
    }
    map
}

/// `(root, rel)` of a restore target, as the manifest of a `pre-restore`
/// backup records it. More specific folders come before the home folder
/// (the prefix and the game folder usually live inside home).
fn manifest_location(target: &RestoreTarget, path: &Path) -> Option<(String, String)> {
    let mut bases: Vec<(&str, &Path)> = Vec::new();
    if let Some(p) = target.prefix.as_deref() {
        bases.push(("prefix", p));
    }
    if let Some(p) = target.install_dir.as_deref() {
        bases.push(("install", p));
    }
    if let Some(p) = target.steam_userdata.as_deref() {
        bases.push(("userdata", p));
    }
    if let Some(p) = target.home.as_deref() {
        bases.push(("home", p));
    }
    for (root, base) in bases {
        if let Ok(rel) = path.strip_prefix(base) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            if !rel.is_empty() {
                return Some((root.to_string(), rel));
            }
        }
    }
    if target.extra_absolute.iter().any(|base| inside_base(path, base)) {
        return Some(("absolute".into(), path.to_string_lossy().replace('\\', "/")));
    }
    None
}

/// Saves the files and registry keys the restore is about to replace as a
/// `pre-restore` backup in `game_dir` (the game's backup folder). Returns its
/// folder, or `None` when none of them exists yet.
fn pre_restore_backup(
    plan: &RestorePlan,
    game_dir: &Path,
    files: &[&PlannedFile],
    registry_items: &[&PlannedRegistry],
    app_name: &str,
) -> Result<Option<PathBuf>, String> {
    let existing: Vec<(&PlannedFile, String, String)> = files
        .iter()
        .filter(|f| f.target.is_file())
        .map(|f| {
            let (root, rel) = manifest_location(&plan.target, &f.target)
                .ok_or_else(|| format!("cannot save {} before restoring it", f.target.display()))?;
            Ok((*f, root, rel))
        })
        .collect::<Result<_, String>>()?;
    let existing_registry: Vec<&PlannedRegistry> = registry_items.iter().copied().filter(|r| r.current.is_some()).collect();
    if existing.is_empty() && existing_registry.is_empty() {
        return Ok(None);
    }
    super::retention::remove_incomplete_backups(game_dir);
    let stamp = manifest::backup_stamp();
    let dir = manifest::unique_backup_dir(game_dir, "pre-restore", &stamp);
    let write = || -> Result<(), String> {
        fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
        let mut saved = Vec::with_capacity(existing.len());
        for (f, root, rel) in &existing {
            let stored = manifest::stored_rel(root, rel).ok_or_else(|| format!("unsafe save path {root}:{rel}"))?;
            let (size, sha256, mtime_ns) =
                manifest::copy_file_hashing(&f.target, &dir.join(stored)).map_err(|e| format!("copying {}: {e}", f.target.display()))?;
            saved.push(ManifestFile { root: root.clone(), rel: rel.clone(), size, mtime_ns, sha256, compression: String::new() });
        }
        let mut saved_registry = Vec::with_capacity(existing_registry.len());
        for (i, r) in existing_registry.iter().enumerate() {
            let snapshot =
                RegistrySnapshot { hive: r.hive.as_str().to_owned(), path: r.path.clone(), keys: r.current.clone().unwrap_or_default() };
            let snapshot = registry::validated_snapshot(&snapshot).map_err(|e| format!("saving {} before restoring it: {e}", r.display))?;
            let bytes = registry::snapshot_bytes(&snapshot).map_err(|e| format!("saving {} before restoring it: {e}", r.display))?;
            let stored = format!("{i}.json");
            let rel = manifest::registry_stored_rel(&stored).ok_or_else(|| format!("unsafe registry path {stored}"))?;
            let dst = dir.join(&rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("creating {}: {e}", parent.display()))?;
            }
            manifest::write_bytes_atomic(&dst, &bytes).map_err(|e| format!("saving the registry key {}: {e}", r.display))?;
            saved_registry.push(ManifestRegistry {
                hive: snapshot.hive,
                path: snapshot.path,
                stored,
                size: bytes.len() as u64,
                sha256: manifest::sha256_bytes(&bytes),
            });
        }
        let manifest = Manifest {
            format: manifest::FORMAT,
            app: if plan.backup.app.is_empty() { app_name.to_string() } else { plan.backup.app.clone() },
            title: plan.backup.title.clone(),
            created: manifest::now_iso(),
            mode: "pre-restore".into(),
            roots: manifest_roots(&plan.target),
            files: saved,
            registry: saved_registry,
            writer: manifest::WRITER.into(),
            comment: String::new(),
            locked: false,
        };
        manifest::write_manifest(&dir, &manifest).map_err(|e| format!("writing the manifest in {}: {e}", dir.display()))
    };
    match write() {
        Ok(()) => Ok(Some(dir)),
        Err(e) => {
            let _ = manifest::remove_dir_all_if_exists(&dir);
            Err(e)
        }
    }
}

/// Restores the selected files and registry keys of `plan`, after copying
/// what they replace to the undo folder (`undo_root`, under `app_name`). With
/// `pre_restore_dir` (the game's backup folder) what they replace is also
/// saved as a `pre-restore` backup first.
pub fn apply_restore(
    plan: &RestorePlan,
    undo_root: &Path,
    app_name: &str,
    pre_restore_dir: Option<&Path>,
) -> Result<RestoreOutcome, RestoreError> {
    let Some(_guard) = InFlight::acquire() else {
        return Err(RestoreError::Busy);
    };
    let selected: Vec<&PlannedFile> = plan.selected().collect();
    let selected_registry: Vec<&PlannedRegistry> = plan.selected_registry().collect();
    if selected.is_empty() && selected_registry.is_empty() {
        return Err(RestoreError::NoFiles);
    }
    let to_write: Vec<&PlannedFile> = selected.iter().copied().filter(|f| f.status != RestoreStatus::Unchanged).collect();
    let registry_to_write: Vec<&PlannedRegistry> =
        selected_registry.iter().copied().filter(|r| r.status != RestoreStatus::Unchanged).collect();
    let unchanged = (selected.len() - to_write.len()) + (selected_registry.len() - registry_to_write.len());
    if to_write.is_empty() && registry_to_write.is_empty() {
        return Ok(RestoreOutcome { written: 0, registry_written: 0, unchanged, failed: Vec::new(), undo: None, pre_restore: None });
    }
    let registry_backend: Option<&dyn RegistryBackend> = if registry_to_write.is_empty() {
        None
    } else {
        match &plan.registry_backend {
            Some(backend) => Some(backend.0.as_ref()),
            None => return Err(RestoreError::Message("the registry keys cannot be restored here".into())),
        }
    };
    let pre_restore = match pre_restore_dir {
        Some(dir) => pre_restore_backup(plan, dir, &to_write, &registry_to_write, app_name).map_err(RestoreError::Message)?,
        None => None,
    };
    let targets: Vec<String> = to_write.iter().map(|f| f.target.to_string_lossy().into_owned()).collect();
    let wine_prefix = registry_backend.and_then(|b| b.wine_prefix()).map(|p| p.to_string_lossy().into_owned());
    let undo_registry: Vec<undo::UndoRegistry> = registry_to_write
        .iter()
        .map(|r| undo::UndoRegistry {
            hive: r.hive.as_str().to_owned(),
            path: r.path.clone(),
            display: r.display.clone(),
            keys: r.current.clone(),
            wine_prefix: wine_prefix.clone(),
        })
        .collect();
    let record = undo::snapshot_with_registry(undo_root, app_name, &plan.backup.title, &plan.backup.id, &targets, &undo_registry)
        .map_err(|e| RestoreError::Message(format!("{e:#}")))?;
    let mut written = 0;
    let mut registry_written = 0;
    let mut failed = Vec::new();
    for f in to_write {
        match write_planned(f) {
            Ok(()) => written += 1,
            Err(e) => failed.push((f.target.to_string_lossy().into_owned(), e.to_string())),
        }
    }
    if let Some(backend) = registry_backend {
        for r in &registry_to_write {
            match backend.write_key(r.hive, &r.path, Some(&r.snapshot.keys)) {
                Ok(()) => registry_written += 1,
                Err(e) => failed.push((r.display.clone(), e)),
            }
        }
    }
    Ok(RestoreOutcome {
        written,
        registry_written,
        unchanged,
        failed,
        undo: Some(record),
        pre_restore: pre_restore.map(|p| p.to_string_lossy().into_owned()),
    })
}

/// A copy of what a restore overwrites, to put it back.
pub mod undo {
    use std::fs;
    use std::path::{Path, PathBuf};

    use anyhow::{Context, Result};
    use serde::{Deserialize, Serialize};

    use crate::engine::registry::{self, RegistryBackend, RegistryHive, RegistryKey, RegistrySnapshot};

    /// Undo copies kept per game.
    pub const KEEP: usize = 3;

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct UndoEntry {
        pub target: String,
        /// File name of the copy in `files/`; `None`: the restore created it.
        pub stored: Option<String>,
        /// SHA-256 of the copy, recorded so a damaged copy is caught before
        /// it is put back. Empty for copies saved before it was kept.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        pub sha256: String,
    }

    /// One registry key subtree a restore replaced, so undo can put its
    /// previous state back.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct UndoRegistry {
        /// Display path (`HKEY_CURRENT_USER\Software\Game`).
        #[serde(default)]
        pub display: String,
        /// `HKCU` or `HKLM`.
        pub hive: String,
        /// Key path below the hive root.
        pub path: String,
        /// Previous keys of the subtree; `None` when the key did not exist.
        #[serde(default)]
        pub keys: Option<Vec<RegistryKey>>,
        /// Wine prefix when the restore wrote a Wine registry, so undo can
        /// find the registry files again without a host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub wine_prefix: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct UndoRecord {
        /// The folder of this copy.
        #[serde(skip)]
        pub dir: PathBuf,
        pub created_at: String,
        /// Display title of the game and the backup restored.
        pub game_name: String,
        pub backup_id: String,
        pub entries: Vec<UndoEntry>,
        /// Registry key subtrees the restore replaced.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub registry: Vec<UndoRegistry>,
    }

    fn game_key(app_name: &str) -> String {
        let key: String = app_name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        if key.is_empty() {
            "_".into()
        } else {
            key
        }
    }

    /// Copies the files at `targets` that exist and records the others.
    pub fn snapshot(root: &Path, app_name: &str, game_name: &str, backup_id: &str, targets: &[String]) -> Result<UndoRecord> {
        snapshot_with_registry(root, app_name, game_name, backup_id, targets, &[])
    }

    /// Copies the files at `targets` and records the registry keys a restore
    /// replaced, so both can be put back together.
    pub fn snapshot_with_registry(
        root: &Path,
        app_name: &str,
        game_name: &str,
        backup_id: &str,
        targets: &[String],
        registry: &[UndoRegistry],
    ) -> Result<UndoRecord> {
        let game_dir = root.join(game_key(app_name));
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%3fZ").to_string();
        let dir = game_dir.join(&stamp);
        let written = write_snapshot(&dir, targets).and_then(|entries| {
            let record = UndoRecord {
                dir: dir.clone(),
                created_at: super::manifest::now_iso(),
                game_name: game_name.into(),
                backup_id: backup_id.into(),
                entries,
                registry: registry.to_vec(),
            };
            fs::write(dir.join("undo.json"), serde_json::to_string_pretty(&record)?)?;
            Ok(record)
        });
        match written {
            Ok(record) => {
                prune(&game_dir);
                Ok(record)
            }
            // Without `undo.json` a partial copy is never listed nor pruned.
            Err(e) => {
                let _ = fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    fn write_snapshot(dir: &Path, targets: &[String]) -> Result<Vec<UndoEntry>> {
        let files = dir.join("files");
        fs::create_dir_all(&files).with_context(|| format!("creating {}", files.display()))?;
        let mut entries = Vec::new();
        for (i, target) in targets.iter().enumerate() {
            let src = Path::new(target);
            let mut entry = UndoEntry { target: target.clone(), stored: None, sha256: String::new() };
            if src.is_file() {
                let name = i.to_string();
                let (_, sha256, _) =
                    super::manifest::copy_file_hashing(src, &files.join(&name)).with_context(|| format!("copying {target}"))?;
                entry.stored = Some(name);
                entry.sha256 = sha256;
            }
            entries.push(entry);
        }
        Ok(entries)
    }

    fn copies(game_dir: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = fs::read_dir(game_dir)
            .map(|it| it.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.join("undo.json").is_file()).collect())
            .unwrap_or_default();
        dirs.sort();
        dirs
    }

    fn prune(game_dir: &Path) {
        let dirs = copies(game_dir);
        for old in dirs.iter().take(dirs.len().saturating_sub(KEEP)) {
            if let Err(e) = fs::remove_dir_all(old) {
                log::warn!("could not remove the undo copy {}: {e}", old.display());
            }
        }
    }

    /// The undo copies of a game, newest first.
    pub fn list(root: &Path, app_name: &str) -> Vec<UndoRecord> {
        let mut out = Vec::new();
        for dir in copies(&root.join(game_key(app_name))).into_iter().rev() {
            let Ok(text) = fs::read_to_string(dir.join("undo.json")) else { continue };
            let Ok(mut record) = serde_json::from_str::<UndoRecord>(&text) else { continue };
            record.dir = dir;
            out.push(record);
        }
        out
    }

    /// The newest undo copy of a game.
    pub fn latest(root: &Path, app_name: &str) -> Option<UndoRecord> {
        list(root, app_name).into_iter().next()
    }

    /// Puts the copied files back, deletes the ones the restore created, then
    /// drops the copy. Copies are checked against their recorded SHA-256
    /// first, so a damaged copy leaves every target untouched.
    pub fn undo(record: &UndoRecord) -> Result<usize> {
        undo_with(record, None)
    }

    /// Puts the files and registry keys of an undo copy back. `backend`
    /// restores registry keys through the host (`WindowsRegistry`); Wine
    /// registry keys recorded with their prefix use that prefix when no
    /// backend is given.
    pub fn undo_with(record: &UndoRecord, backend: Option<&dyn RegistryBackend>) -> Result<usize> {
        for e in &record.entries {
            let Some(name) = &e.stored else { continue };
            if e.sha256.is_empty() {
                continue;
            }
            let copy = record.dir.join("files").join(name);
            let actual = super::manifest::sha256_file(&copy).with_context(|| format!("reading the undo copy of {}", e.target))?;
            if actual != e.sha256 {
                anyhow::bail!("the undo copy of {} does not match what was saved", e.target);
            }
        }
        let mut prepared = Vec::with_capacity(record.registry.len());
        for r in &record.registry {
            let hive =
                RegistryHive::parse(&r.hive).ok_or_else(|| anyhow::anyhow!("unknown registry hive '{}' in the undo copy", r.hive))?;
            let path = registry::normalize_key_path(&r.path)
                .ok_or_else(|| anyhow::anyhow!("invalid registry key path '{}' in the undo copy", r.path))?;
            let want = match &r.keys {
                Some(keys) => {
                    let snapshot = RegistrySnapshot { hive: hive.as_str().to_owned(), path: path.clone(), keys: keys.clone() };
                    Some(registry::validated_snapshot(&snapshot).map_err(|e| anyhow::anyhow!("{e}"))?.keys)
                }
                None => None,
            };
            if backend.is_none() && r.wine_prefix.as_deref().is_none_or(str::is_empty) {
                anyhow::bail!("the registry keys of this restore cannot be undone here");
            }
            prepared.push((r, hive, path, want));
        }
        let mut done = 0;
        for e in &record.entries {
            let target = Path::new(&e.target);
            match &e.stored {
                Some(name) => {
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    let copy = record.dir.join("files").join(name);
                    let tmp = crate::util::fs::temp_sibling(target);
                    let written = super::manifest::copy_file_hashing(&copy, &tmp).and_then(|(_, sha256, _)| {
                        if !e.sha256.is_empty() && sha256 != e.sha256 {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "the undo copy changed while it was being put back",
                            ));
                        }
                        crate::util::fs::replace_file(&tmp, target)
                    });
                    if written.is_err() {
                        let _ = fs::remove_file(&tmp);
                    }
                    written.with_context(|| format!("restoring {}", e.target))?;
                    done += 1;
                }
                None if target.is_file() => {
                    fs::remove_file(target).with_context(|| format!("removing {}", e.target))?;
                    done += 1;
                }
                None => {}
            }
        }
        for (r, hive, path, want) in prepared {
            let owned;
            let backend: &dyn RegistryBackend = match backend {
                Some(backend) => backend,
                None => {
                    owned = registry::WineRegistry::new(r.wine_prefix.as_deref().unwrap_or_default());
                    &owned
                }
            };
            let current = backend.read_key(hive, &path).map_err(|e| anyhow::anyhow!("{e}"))?;
            let same = match (&want, &current) {
                (None, None) => true,
                (Some(want), Some(current)) => {
                    let mut now = RegistrySnapshot { hive: hive.as_str().to_owned(), path: path.clone(), keys: current.clone() };
                    now.normalize();
                    &now.keys == want
                }
                _ => false,
            };
            if same {
                continue;
            }
            backend.write_key(hive, &path, want.as_deref()).map_err(|e| anyhow::anyhow!("restoring {}: {e}", r.display))?;
            done += 1;
        }
        discard(record);
        Ok(done)
    }

    /// Deletes an undo copy.
    pub fn discard(record: &UndoRecord) {
        if let Err(e) = fs::remove_dir_all(&record.dir) {
            log::warn!("could not remove the undo copy {}: {e}", record.dir.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::engine::registry::{MemoryRegistry, RegistryData, RegistryValue, WineRegistry};
    use crate::engine::IN_FLIGHT_TEST_LOCK;

    fn entry(format: BackupFormat, id: &str, path: &Path) -> BackupEntry {
        BackupEntry {
            format,
            id: id.into(),
            path: path.to_path_buf(),
            when: "2026-01-01T00:00:00Z".into(),
            mode: "manual".into(),
            files: 0,
            bytes: 0,
            comment: String::new(),
            locked: false,
            app: "g".into(),
            title: "Game".into(),
            in_backup_root: true,
        }
    }

    fn mfile(root: &str, rel: &str, bytes: &[u8]) -> manifest::ManifestFile {
        manifest::ManifestFile {
            root: root.into(),
            rel: rel.into(),
            size: bytes.len() as u64,
            mtime_ns: 0,
            sha256: manifest::sha256_bytes(bytes),
            compression: String::new(),
        }
    }

    /// `apply_restore` and the backup functions share one process-wide
    /// in-flight flag, so tests that take it run one at a time.
    fn in_flight_guard() -> std::sync::MutexGuard<'static, ()> {
        IN_FLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn plan_from_manifest_marks_new_replaced_unchanged_and_unresolved_files() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        fs::create_dir_all(&backup).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("same.sav"), b"same").unwrap();
        fs::write(home.join("diff.sav"), b"old").unwrap();

        let mf = Manifest {
            format: manifest::FORMAT,
            files: vec![
                mfile("home", "same.sav", b"same"),
                mfile("home", "diff.sav", b"new!"),
                mfile("home", "new.sav", b"created"),
                mfile("home", "../escape.sav", b"bad"),
                mfile("bogus", "x.sav", b"bad"),
            ],
            ..Default::default()
        };
        let target = RestoreTarget { home: Some(home.clone()), ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        let status = |rel: &str| plan.files.iter().find(|f| f.target == home.join(rel)).map(|f| f.status);
        assert_eq!(status("same.sav"), Some(RestoreStatus::Unchanged));
        assert_eq!(status("diff.sav"), Some(RestoreStatus::Replaced));
        assert_eq!(status("new.sav"), Some(RestoreStatus::New));
        assert_eq!(plan.files.len(), 3);
        assert_eq!(plan.overwrites(), 1);
        assert_eq!(plan.unresolved.len(), 2, "{:?}", plan.unresolved);
        assert!(
            plan.unresolved.iter().any(|(display, why)| display == "home:../escape.sav" && why.contains("unsafe")),
            "{:?}",
            plan.unresolved
        );
        assert!(
            plan.unresolved.iter().any(|(display, why)| display == "bogus:x.sav" && why.contains("unsafe path")),
            "{:?}",
            plan.unresolved
        );

        let mut plan = plan;
        for f in &mut plan.files {
            if f.target == home.join("diff.sav") {
                f.selected = false;
            }
        }
        assert_eq!(plan.selected().count(), 2);
        assert_eq!(plan.overwrites(), 0);
    }

    #[test]
    fn plan_from_manifest_maps_each_root_and_rewrites_the_wine_user() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        fs::create_dir_all(&backup).unwrap();
        let prefix = dir.path().join("prefix");
        let install = dir.path().join("install");
        let userdata = dir.path().join("userdata");
        let home = dir.path().join("home");
        let absolute = home.join("elsewhere/slot.sav");
        let absolute_str = absolute.to_string_lossy().into_owned();
        let mf = Manifest {
            format: manifest::FORMAT,
            files: vec![
                mfile("prefix", "drive_c/users/olduser/Documents/Game/slot.sav", b"a"),
                mfile("prefix", "drive_c/users/Public/shared.sav", b"b"),
                mfile("prefix", "drive_c/Game/config.sav", b"c"),
                mfile("install", "Saves/slot.sav", b"d"),
                mfile("userdata", "123/456/remote/s.sav", b"e"),
                mfile("home", ".local/share/Game/s.sav", b"f"),
                mfile("absolute", &absolute_str, b"g"),
            ],
            ..Default::default()
        };
        let target = RestoreTarget {
            prefix: Some(prefix.clone()),
            user: Some("steamuser".into()),
            install_dir: Some(install.clone()),
            steam_userdata: Some(userdata.clone()),
            home: Some(home.clone()),
            extra_absolute: Vec::new(),
            needs_prefix: true,
        };
        assert!(!target.missing_prefix());
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        assert!(plan.unresolved.is_empty(), "{:?}", plan.unresolved);
        let targets: Vec<PathBuf> = plan.files.iter().map(|f| f.target.clone()).collect();
        assert_eq!(
            targets,
            vec![
                prefix.join("drive_c/users/steamuser/Documents/Game/slot.sav"),
                prefix.join("drive_c/users/Public/shared.sav"),
                prefix.join("drive_c/Game/config.sav"),
                install.join("Saves/slot.sav"),
                userdata.join("123/456/remote/s.sav"),
                home.join(".local/share/Game/s.sav"),
                absolute,
            ]
        );
        assert!(RestoreTarget { needs_prefix: true, ..Default::default() }.missing_prefix());
        assert!(!RestoreTarget { prefix: Some(prefix), needs_prefix: true, ..Default::default() }.missing_prefix());
    }

    #[test]
    fn plan_from_manifest_reports_missing_target_roots_as_unresolved() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        fs::create_dir_all(&backup).unwrap();
        let mf = Manifest {
            format: manifest::FORMAT,
            files: vec![mfile("prefix", "drive_c/a.sav", b"a"), mfile("absolute", "relative.sav", b"b")],
            ..Default::default()
        };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &RestoreTarget::default());
        assert!(plan.files.is_empty());
        assert_eq!(plan.unresolved.len(), 2, "{:?}", plan.unresolved);
        assert!(plan.unresolved.iter().any(|(display, why)| display == "prefix:drive_c/a.sav" && why.contains("prefix")));
        assert!(plan.unresolved.iter().any(|(display, why)| display == "relative.sav" && why.contains("absolute")));
    }

    #[test]
    fn absolute_restore_must_stay_inside_the_games_folders() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        let outside = dir.path().join("outside");
        let extra = dir.path().join("extra-saves");
        fs::create_dir_all(&backup).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let inside = home.join("Game/slot.sav");
        let in_extra = extra.join("slot.sav");
        let escaped = outside.join("slot.sav");
        let crossing = home.join("../outside/slot.sav");
        let mf = Manifest {
            format: manifest::FORMAT,
            files: vec![
                mfile("absolute", &inside.to_string_lossy(), b"a"),
                mfile("absolute", &in_extra.to_string_lossy(), b"b"),
                mfile("absolute", &escaped.to_string_lossy(), b"c"),
                mfile("absolute", &crossing.to_string_lossy(), b"d"),
            ],
            ..Default::default()
        };
        let target = RestoreTarget { home: Some(home.clone()), extra_absolute: vec![extra.clone()], ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        let landed: Vec<PathBuf> = plan.files.iter().map(|f| f.target.clone()).collect();
        assert_eq!(landed, vec![inside, in_extra]);
        assert_eq!(plan.unresolved.len(), 2, "{:?}", plan.unresolved);
        assert!(
            plan.unresolved.iter().any(|(d, why)| d.as_str() == escaped.to_string_lossy() && why.contains("outside the game's folders")),
            "{:?}",
            plan.unresolved
        );
        // A `..` segment never reaches the target, even from inside a game folder.
        assert!(plan.unresolved.iter().any(|(d, _)| d.as_str() == crossing.to_string_lossy()), "{:?}", plan.unresolved);
    }

    #[cfg(unix)]
    #[test]
    fn absolute_restore_rejects_a_symlink_pointing_outside_the_game_folders() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&backup).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("link")).unwrap();
        let escaped = home.join("link/slot.sav");
        let mf =
            Manifest { format: manifest::FORMAT, files: vec![mfile("absolute", &escaped.to_string_lossy(), b"x")], ..Default::default() };
        let target = RestoreTarget { home: Some(home), ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        assert!(plan.files.is_empty(), "{:?}", plan.files);
        assert_eq!(plan.unresolved.len(), 1, "{:?}", plan.unresolved);
    }

    #[test]
    fn pre_restore_locations_follow_the_restore_roots() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let prefix = home.join(".steam/steamapps/compatdata/1/pfx");
        let install = home.join("Games/Game");
        let userdata = home.join(".steam/userdata");
        let extra = dir.path().join("extra");
        let target = RestoreTarget {
            prefix: Some(prefix.clone()),
            install_dir: Some(install.clone()),
            steam_userdata: Some(userdata.clone()),
            home: Some(home.clone()),
            extra_absolute: vec![extra.clone()],
            ..Default::default()
        };
        assert_eq!(
            manifest_location(&target, &prefix.join("drive_c/users/steamuser/save.dat")),
            Some(("prefix".into(), "drive_c/users/steamuser/save.dat".into()))
        );
        assert_eq!(manifest_location(&target, &install.join("Saves/slot.sav")), Some(("install".into(), "Saves/slot.sav".into())));
        assert_eq!(manifest_location(&target, &userdata.join("1/2/remote/s.sav")), Some(("userdata".into(), "1/2/remote/s.sav".into())));
        assert_eq!(
            manifest_location(&target, &home.join(".local/share/Game/s.sav")),
            Some(("home".into(), ".local/share/Game/s.sav".into()))
        );
        let outside = extra.join("slot.sav");
        assert_eq!(manifest_location(&target, &outside), Some(("absolute".into(), outside.to_string_lossy().replace('\\', "/"))));
        assert_eq!(manifest_location(&target, &dir.path().join("elsewhere/s.sav")), None);
    }

    #[test]
    fn apply_restore_saves_a_pre_restore_backup_of_replaced_files() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        let undo_root = dir.path().join("undo");
        let game_dir = dir.path().join("backups/Game [g]");
        fs::create_dir_all(backup.join("home")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("existing.sav"), b"on-disk").unwrap();
        fs::write(backup.join("home/existing.sav"), b"from-backup").unwrap();
        fs::write(backup.join("home/new.sav"), b"created").unwrap();
        let mf = Manifest {
            format: manifest::FORMAT,
            files: vec![mfile("home", "existing.sav", b"from-backup"), mfile("home", "new.sav", b"created")],
            ..Default::default()
        };
        let target = RestoreTarget { home: Some(home.clone()), ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        let outcome = apply_restore(&plan, &undo_root, "deadcell", Some(&game_dir)).unwrap();
        assert_eq!(outcome.written, 2);
        assert_eq!(fs::read(home.join("existing.sav")).unwrap(), b"from-backup");
        let pre_path = PathBuf::from(outcome.pre_restore.expect("pre-restore backup"));
        let pre_id = pre_path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(pre_id.starts_with("pre-"), "{pre_id}");
        let saved = manifest::read_manifest(&pre_path).unwrap();
        assert_eq!(saved.mode, "pre-restore");
        assert_eq!(saved.writer, manifest::WRITER);
        assert_eq!(saved.app, "g");
        assert_eq!(saved.title, "Game");
        let expected_home = home.to_string_lossy().into_owned();
        assert_eq!(saved.roots.get("home").map(String::as_str), Some(expected_home.as_str()));
        assert_eq!(saved.files.len(), 1, "only the file that existed is saved: {:?}", saved.files);
        assert_eq!((saved.files[0].root.as_str(), saved.files[0].rel.as_str()), ("home", "existing.sav"));
        assert_eq!(saved.files[0].sha256, manifest::sha256_bytes(b"on-disk"));
        assert_eq!(fs::read(pre_path.join("home/existing.sav")).unwrap(), b"on-disk");

        // The pre-restore backup restores what the restore replaced.
        let pre_entry = entry(BackupFormat::Own, &pre_id, &pre_path);
        let pre_plan = plan_from_manifest(&saved, &pre_path, &pre_entry, &target);
        assert_eq!(pre_plan.files.len(), 1);
        assert_eq!(pre_plan.files[0].target, home.join("existing.sav"));
        assert_eq!(pre_plan.files[0].status, RestoreStatus::Replaced);
        let back = apply_restore(&pre_plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(back.written, 1);
        assert_eq!(fs::read(home.join("existing.sav")).unwrap(), b"on-disk");
    }

    #[test]
    fn apply_restore_aborts_when_the_pre_restore_backup_cannot_be_written() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        let undo_root = dir.path().join("undo");
        let blocked = dir.path().join("not-a-folder");
        fs::create_dir_all(backup.join("home")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("save.sav"), b"keep").unwrap();
        fs::write(backup.join("home/save.sav"), b"new").unwrap();
        fs::write(&blocked, b"x").unwrap();
        let mf = Manifest { format: manifest::FORMAT, files: vec![mfile("home", "save.sav", b"new")], ..Default::default() };
        let target = RestoreTarget { home: Some(home.clone()), ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        let err = apply_restore(&plan, &undo_root, "deadcell", Some(&blocked)).unwrap_err();
        assert!(matches!(err, RestoreError::Message(_)), "{err:?}");
        assert_eq!(fs::read(home.join("save.sav")).unwrap(), b"keep");
        assert!(!undo_root.exists(), "no undo copy when the restore is aborted");
    }

    #[test]
    fn undo_refuses_a_damaged_copy_and_keeps_targets_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("save.sav");
        fs::write(&target, b"restored-bytes").unwrap();
        let root = dir.path().join("undo");
        let record = undo::snapshot(&root, "game", "Game", "b1", &[target.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(record.entries.len(), 1);
        assert_eq!(record.entries[0].sha256, manifest::sha256_bytes(b"restored-bytes"));
        // Corrupt the copy: Undo must refuse and leave the current file alone.
        fs::write(record.dir.join("files/0"), b"damaged").unwrap();
        let err = undo::undo(&record).unwrap_err();
        assert!(format!("{err:#}").contains("does not match"), "{err:#}");
        assert_eq!(fs::read(&target).unwrap(), b"restored-bytes");
        assert!(record.dir.exists(), "the damaged copy is not discarded");

        // An intact copy is put back.
        fs::write(record.dir.join("files/0"), b"restored-bytes").unwrap();
        assert_eq!(undo::undo(&record).unwrap(), 1);
        assert_eq!(fs::read(&target).unwrap(), b"restored-bytes");
        assert!(!record.dir.exists());

        // Copies saved without a recorded hash (older records) still restore.
        let old = undo::snapshot(&root, "game", "Game", "b2", &[target.to_string_lossy().into_owned()]).unwrap();
        let mut legacy = old.clone();
        legacy.entries[0].sha256.clear();
        fs::write(&target, b"newer").unwrap();
        fs::write(old.dir.join("files/0"), b"old-copy").unwrap();
        assert_eq!(undo::undo(&legacy).unwrap(), 1);
        assert_eq!(fs::read(&target).unwrap(), b"old-copy");
    }

    #[test]
    fn undo_lists_every_kept_copy_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("undo");
        let mut ids = Vec::new();
        for i in 0..3 {
            let record = undo::snapshot(&root, "game/one", "Game", &format!("b{i}"), &[]).unwrap();
            ids.push(record.dir);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let listed = undo::list(&root, "game/one");
        let listed_ids: Vec<&str> = listed.iter().map(|r| r.backup_id.as_str()).collect();
        assert_eq!(listed_ids, vec!["b2", "b1", "b0"]);
        assert_eq!(listed[0].dir, ids[2]);
        assert!(listed.iter().all(|r| r.dir.exists()));
        assert!(undo::list(&root, "other").is_empty());
    }

    #[test]
    fn apply_restore_replaces_files_and_undo_puts_them_back() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        let undo_root = dir.path().join("undo");
        fs::create_dir_all(backup.join("home")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("existing.sav"), b"old-bytes").unwrap();
        fs::write(backup.join("home/existing.sav"), b"new-bytes").unwrap();
        fs::write(backup.join("home/new.sav"), b"created").unwrap();

        let mf = Manifest {
            format: manifest::FORMAT,
            files: vec![mfile("home", "existing.sav", b"new-bytes"), mfile("home", "new.sav", b"created")],
            ..Default::default()
        };
        let target = RestoreTarget { home: Some(home.clone()), ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.written, 2);
        assert_eq!(outcome.unchanged, 0);
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(fs::read(home.join("existing.sav")).unwrap(), b"new-bytes");
        assert_eq!(fs::read(home.join("new.sav")).unwrap(), b"created");

        let record = outcome.undo.expect("undo record");
        let stored: Vec<bool> = record.entries.iter().map(|e| e.stored.is_some()).collect();
        assert_eq!(stored, vec![true, false]);
        assert_eq!(undo::latest(&undo_root, "deadcell").as_ref(), Some(&record));

        let restored = undo::undo(&record).unwrap();
        assert_eq!(restored, 2);
        assert_eq!(fs::read(home.join("existing.sav")).unwrap(), b"old-bytes");
        assert!(!home.join("new.sav").exists());
        assert!(undo::latest(&undo_root, "deadcell").is_none());
    }

    #[test]
    fn apply_restore_skips_identical_files_and_requires_a_selection() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        let undo_root = dir.path().join("undo");
        fs::create_dir_all(backup.join("home")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("same.sav"), b"same").unwrap();
        fs::write(backup.join("home/same.sav"), b"same").unwrap();
        let mf = Manifest { format: manifest::FORMAT, files: vec![mfile("home", "same.sav", b"same")], ..Default::default() };
        let target = RestoreTarget { home: Some(home.clone()), ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        assert_eq!(plan.files[0].status, RestoreStatus::Unchanged);
        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.written, 0);
        assert_eq!(outcome.unchanged, 1);
        assert!(outcome.undo.is_none());
        assert!(!undo_root.exists(), "no undo copy when nothing is written");

        let mut plan = plan;
        plan.files[0].selected = false;
        let err = apply_restore(&plan, &undo_root, "deadcell", None).unwrap_err();
        assert_eq!(err, RestoreError::NoFiles);
    }

    #[test]
    fn apply_restore_is_refused_while_another_backup_is_in_flight() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let _in_flight = InFlight::acquire().expect("in-flight flag should be free");
        let plan = RestorePlan {
            backup: entry(BackupFormat::Own, "b1", dir.path()),
            target: RestoreTarget::default(),
            files: Vec::new(),
            registry: Vec::new(),
            unresolved: Vec::new(),
            registry_backend: None,
        };
        let err = apply_restore(&plan, &dir.path().join("undo"), "deadcell", None).unwrap_err();
        assert_eq!(err, RestoreError::Busy);
    }

    #[test]
    fn apply_restore_reports_missing_backup_files_without_touching_other_targets() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        let undo_root = dir.path().join("undo");
        fs::create_dir_all(backup.join("home")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("good.sav"), b"old-good").unwrap();
        fs::write(backup.join("home/good.sav"), b"new-good").unwrap();
        fs::write(home.join("broken.sav"), b"keep-me").unwrap();
        // `broken.sav` is not stored in the backup folder, so writing it fails.

        let mf = Manifest {
            format: manifest::FORMAT,
            files: vec![mfile("home", "good.sav", b"new-good"), mfile("home", "broken.sav", b"new-broken")],
            ..Default::default()
        };
        let target = RestoreTarget { home: Some(home.clone()), ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.written, 1);
        assert_eq!(outcome.failed.len(), 1, "{:?}", outcome.failed);
        assert!(outcome.failed[0].0.ends_with("broken.sav"), "{:?}", outcome.failed);
        assert_eq!(fs::read(home.join("good.sav")).unwrap(), b"new-good");
        assert_eq!(fs::read(home.join("broken.sav")).unwrap(), b"keep-me");
        let leftovers: Vec<String> = fs::read_dir(&home)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "failed write left temp files: {leftovers:?}");

        let record = outcome.undo.expect("undo record");
        let undone = undo::undo(&record).unwrap();
        assert_eq!(undone, 2);
        assert_eq!(fs::read(home.join("good.sav")).unwrap(), b"old-good");
        assert_eq!(fs::read(home.join("broken.sav")).unwrap(), b"keep-me");
    }

    fn no_temp_files(dir: &Path) -> bool {
        fs::read_dir(dir).unwrap().filter_map(Result::ok).all(|e| !e.file_name().to_string_lossy().contains(".tmp-"))
    }

    #[test]
    fn apply_restore_refuses_corrupt_or_truncated_backup_files_without_overwriting_targets() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        let undo_root = dir.path().join("undo");
        fs::create_dir_all(backup.join("home")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("save.sav"), b"old-valid").unwrap();
        let mf = Manifest { format: manifest::FORMAT, files: vec![mfile("home", "save.sav", b"new-bytes")], ..Default::default() };
        let target = RestoreTarget { home: Some(home.clone()), ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].status, RestoreStatus::Replaced);

        // Truncated stored file: the size does not match the manifest.
        fs::write(backup.join("home/save.sav"), b"new").unwrap();
        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.written, 0);
        assert_eq!(outcome.failed.len(), 1, "{:?}", outcome.failed);
        assert!(outcome.failed[0].1.contains("bytes"), "{:?}", outcome.failed);
        assert_eq!(fs::read(home.join("save.sav")).unwrap(), b"old-valid");
        assert!(no_temp_files(&home));

        // Same size, different bytes: the checksum does not match.
        fs::write(backup.join("home/save.sav"), b"new-bytez").unwrap();
        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.written, 0);
        assert_eq!(outcome.failed.len(), 1, "{:?}", outcome.failed);
        assert!(outcome.failed[0].1.contains("checksum"), "{:?}", outcome.failed);
        assert_eq!(fs::read(home.join("save.sav")).unwrap(), b"old-valid");
        assert!(no_temp_files(&home));

        // The intact file is restored once it matches the manifest again.
        fs::write(backup.join("home/save.sav"), b"new-bytes").unwrap();
        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.written, 1);
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(fs::read(home.join("save.sav")).unwrap(), b"new-bytes");
    }

    #[test]
    fn compressed_backup_files_are_decompressed_and_verified() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let home = dir.path().join("home");
        fs::create_dir_all(backup.join("home")).unwrap();
        fs::create_dir_all(&home).unwrap();
        let body = b"compressible save data ".repeat(64);
        let src = dir.path().join("src.sav");
        fs::write(&src, &body).unwrap();
        let stored = backup.join("home/save.sav");
        let (size, sha, _, compression) = manifest::copy_file_hashing_compressed(&src, &stored, true).unwrap();
        assert_eq!(compression, manifest::COMPRESSION_GZIP);
        assert!(fs::metadata(&stored).unwrap().len() < size);
        let file = manifest::ManifestFile { root: "home".into(), rel: "save.sav".into(), size, mtime_ns: 0, sha256: sha, compression };
        let mf = Manifest { format: manifest::FORMAT, files: vec![file], ..Default::default() };
        let target = RestoreTarget { home: Some(home.clone()), ..Default::default() };
        let plan = plan_from_manifest(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target);
        assert_eq!(plan.files.len(), 1);

        // A damaged compressed file is refused without touching the target.
        fs::write(&stored, b"not gzip at all").unwrap();
        let outcome = apply_restore(&plan, &dir.path().join("undo1"), "deadcell", None).unwrap();
        assert_eq!(outcome.written, 0, "{outcome:?}");
        assert_eq!(outcome.failed.len(), 1, "{outcome:?}");
        assert!(!home.join("save.sav").exists());
        assert!(no_temp_files(&home));

        // The intact compressed copy restores the original bytes.
        manifest::copy_file_hashing_compressed(&src, &stored, true).unwrap();
        let outcome = apply_restore(&plan, &dir.path().join("undo2"), "deadcell", None).unwrap();
        assert_eq!(outcome.written, 1, "{outcome:?}");
        assert!(outcome.failed.is_empty(), "{outcome:?}");
        assert_eq!(fs::read(home.join("save.sav")).unwrap(), body);
    }

    #[test]
    fn apply_restore_verifies_old_ludusavi_backups_before_overwriting_targets() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path().join("prefix");
        let game_dir = dir.path().join("legacy");
        let undo_root = dir.path().join("undo");
        let target_dir = prefix.join("drive_c/users/steamuser/Documents/Game");
        fs::create_dir_all(&target_dir).unwrap();
        fs::write(target_dir.join("slot.sav"), b"old-valid").unwrap();
        let stored_rel = "home/old/.wine/drive_c/users/olduser/Documents/Game/slot.sav";
        let stored = game_dir.join("drive-0").join(stored_rel);
        fs::create_dir_all(stored.parent().unwrap()).unwrap();
        let good = b"new-save-bytes";
        fs::write(&stored, good).unwrap();
        let backup = legacy::LegacyBackup {
            game_dir: game_dir.clone(),
            game_name: "Game".into(),
            name: ".".into(),
            when: "2026-01-01T00:00:00Z".into(),
            os: None,
            drives: vec![("drive-0".into(), String::new())],
            files: vec![legacy::LegacyFile {
                original: "/home/old/.wine/drive_c/users/olduser/Documents/Game/slot.sav".into(),
                size: good.len() as u64,
                hash: crate::util::sha1::sha1_hex(good),
            }],
        };
        let target = RestoreTarget { prefix: Some(prefix), user: Some("steamuser".into()), ..Default::default() };
        let entry = entry(BackupFormat::LegacyLudusavi, ".", &game_dir);
        let plan = plan_from_legacy(&backup, &entry, &target);
        assert_eq!(plan.files.len(), 1, "{:?}", plan.unresolved);
        assert_eq!(plan.files[0].target, target_dir.join("slot.sav"));

        // Same-size corruption: the SHA-1 recorded in mapping.yaml does not match.
        let mut corrupt = good.to_vec();
        corrupt[0] = b'x';
        fs::write(&stored, &corrupt).unwrap();
        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.written, 0);
        assert_eq!(outcome.failed.len(), 1, "{:?}", outcome.failed);
        assert!(outcome.failed[0].1.contains("checksum"), "{:?}", outcome.failed);
        assert_eq!(fs::read(target_dir.join("slot.sav")).unwrap(), b"old-valid");
        assert!(no_temp_files(&target_dir));

        // Truncated backup: the recorded size does not match.
        fs::write(&stored, &good[..good.len() - 1]).unwrap();
        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.written, 0);
        assert_eq!(outcome.failed.len(), 1, "{:?}", outcome.failed);
        assert!(outcome.failed[0].1.contains("bytes"), "{:?}", outcome.failed);
        assert_eq!(fs::read(target_dir.join("slot.sav")).unwrap(), b"old-valid");

        // The intact backup restores as before.
        fs::write(&stored, good).unwrap();
        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.written, 1);
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        assert_eq!(fs::read(target_dir.join("slot.sav")).unwrap(), good);
    }

    #[test]
    fn undo_keeps_only_the_three_newest_copies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("undo");
        let mut dirs = Vec::new();
        for i in 0..4 {
            let record = undo::snapshot(&root, "game/one", "Game", &format!("b{i}"), &[]).unwrap();
            dirs.push(record.dir.clone());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!dirs[0].exists(), "oldest undo copy should be pruned");
        assert!(dirs[1].exists() && dirs[2].exists() && dirs[3].exists());
        let latest = undo::latest(&root, "game/one").unwrap();
        assert_eq!(latest.backup_id, "b3");
        assert!(undo::latest(&root, "other").is_none());
    }

    #[test]
    fn legacy_restore_paths_map_drive_c_and_rewrite_the_wine_user() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path().join("prefix");
        let game_dir = dir.path().join("legacy game");
        let target = RestoreTarget { prefix: Some(prefix.clone()), user: Some("steamuser".into()), ..Default::default() };
        let backup = legacy::LegacyBackup {
            game_dir: game_dir.clone(),
            game_name: "Game".into(),
            name: "backup-1.zip".into(),
            when: "2026-01-01T00:00:00Z".into(),
            os: None,
            drives: vec![],
            files: vec![
                legacy::LegacyFile {
                    original: "/home/old/.wine/drive_c/users/olduser/Documents/Game/slot.sav".into(),
                    size: 4,
                    hash: "h".into(),
                },
                legacy::LegacyFile { original: "/opt/not-a-prefix/slot.sav".into(), size: 1, hash: String::new() },
            ],
        };
        let plan = plan_from_legacy(&backup, &entry(BackupFormat::LegacyLudusavi, "backup-1.zip", &game_dir), &target);
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].target, prefix.join("drive_c/users/steamuser/Documents/Game/slot.sav"));
        assert_eq!(plan.files[0].status, RestoreStatus::New);
        assert_eq!(plan.unresolved.len(), 1);
        assert!(plan.unresolved[0].1.contains("cannot map"), "{:?}", plan.unresolved);

        let no_prefix =
            plan_from_legacy(&backup, &entry(BackupFormat::LegacyLudusavi, "backup-1.zip", &game_dir), &RestoreTarget::default());
        assert!(no_prefix.files.is_empty());
        assert_eq!(no_prefix.unresolved.len(), 2);
    }
    fn write_registry_backup(dir: &Path, hive: RegistryHive, path: &str, keys: Vec<RegistryKey>) -> ManifestRegistry {
        let mut snapshot = RegistrySnapshot { hive: hive.as_str().to_owned(), path: path.to_owned(), keys };
        snapshot.normalize();
        let snapshot = registry::validated_snapshot(&snapshot).unwrap();
        let bytes = registry::snapshot_bytes(&snapshot).unwrap();
        fs::create_dir_all(dir.join("registry")).unwrap();
        fs::write(dir.join("registry/0.json"), &bytes).unwrap();
        ManifestRegistry {
            hive: snapshot.hive,
            path: snapshot.path,
            stored: "0.json".into(),
            size: bytes.len() as u64,
            sha256: manifest::sha256_bytes(&bytes),
        }
    }

    fn game_key(key: &str) -> RegistryKey {
        RegistryKey { path: key.into(), values: Vec::new() }
    }

    #[test]
    fn registry_restore_writes_keys_saves_pre_restore_and_undo_puts_them_back() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let undo_root = dir.path().join("undo");
        let game_dir = dir.path().join("backups/Game [g]");
        let hive = RegistryHive::CurrentUser;
        let root = r"Software\Game";
        let new_keys = vec![
            RegistryKey { path: root.into(), values: vec![RegistryValue { name: "Save".into(), data: RegistryData::Sz("new".into()) }] },
            RegistryKey {
                path: r"Software\Game\Child".into(),
                values: vec![RegistryValue { name: "Count".into(), data: RegistryData::Dword(2) }],
            },
        ];
        let mreg = write_registry_backup(&backup, hive, root, new_keys.clone());
        let mf = Manifest { format: manifest::FORMAT, registry: vec![mreg], ..Default::default() };

        let memory = Arc::new(MemoryRegistry::new());
        memory
            .upsert(
                hive,
                RegistryKey {
                    path: root.into(),
                    values: vec![RegistryValue { name: "Save".into(), data: RegistryData::Sz("old".into()) }],
                },
            )
            .unwrap();
        memory.upsert(hive, game_key(r"Software\Other")).unwrap();
        let backend: Arc<dyn RegistryBackend> = memory.clone();
        let target = RestoreTarget::default();
        let backup_entry = entry(BackupFormat::Own, "b1", &backup);
        let plan = plan_from_manifest_with_backend(&mf, &backup, &backup_entry, &target, Some(&backend));
        assert!(plan.files.is_empty());
        assert!(plan.unresolved.is_empty(), "{:?}", plan.unresolved);
        assert_eq!(plan.registry.len(), 1);
        assert_eq!(plan.registry[0].display, r"HKEY_CURRENT_USER\Software\Game");
        assert_eq!(plan.registry[0].status, RestoreStatus::Replaced);
        assert!(plan.has_selection());

        // Without the backend the registry cannot be restored, and the plan says why.
        let no_backend = plan_from_manifest_with_backend(&mf, &backup, &backup_entry, &target, None);
        assert!(no_backend.registry.is_empty());
        assert_eq!(no_backend.unresolved.len(), 1, "{:?}", no_backend.unresolved);
        assert!(no_backend.unresolved[0].1.contains("cannot be restored here"), "{:?}", no_backend.unresolved);

        // A plan with only a deselected registry key counts as nothing to restore.
        let mut deselected = plan.clone();
        deselected.registry[0].selected = false;
        assert_eq!(apply_restore(&deselected, &undo_root, "deadcell", None).unwrap_err(), RestoreError::NoFiles);

        let outcome = apply_restore(&plan, &undo_root, "deadcell", Some(&game_dir)).unwrap();
        assert_eq!(outcome.written, 0);
        assert_eq!(outcome.registry_written, 1);
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        let mut expected = RegistrySnapshot { hive: "HKCU".into(), path: root.into(), keys: new_keys };
        expected.normalize();
        assert_eq!(memory.snapshot(hive, root), Some(expected));
        assert!(memory.snapshot(hive, r"Software\Other").is_some(), "unrelated keys are left alone");

        let pre_path = PathBuf::from(outcome.pre_restore.expect("pre-restore backup"));
        let saved = manifest::read_manifest(&pre_path).unwrap();
        assert_eq!(saved.mode, "pre-restore");
        assert_eq!(saved.registry.len(), 1, "{:?}", saved.registry);
        assert_eq!(saved.registry[0].hive, "HKCU");
        assert_eq!(saved.registry[0].path, root);
        let saved_snapshot: RegistrySnapshot = serde_json::from_slice(&fs::read(pre_path.join("registry/0.json")).unwrap()).unwrap();
        assert_eq!(saved_snapshot.keys.len(), 1);
        assert_eq!(saved_snapshot.keys[0].values[0].data, RegistryData::Sz("old".into()));

        let record = outcome.undo.expect("undo record");
        assert_eq!(record.registry.len(), 1);
        assert_eq!(record.registry[0].display, r"HKEY_CURRENT_USER\Software\Game");
        assert!(record.registry[0].keys.is_some());
        assert_eq!(record.registry[0].wine_prefix, None);
        assert_eq!(undo::undo_with(&record, Some(backend.as_ref())).unwrap(), 1);
        let mut old = RegistrySnapshot {
            hive: "HKCU".into(),
            path: root.into(),
            keys: vec![RegistryKey {
                path: root.into(),
                values: vec![RegistryValue { name: "Save".into(), data: RegistryData::Sz("old".into()) }],
            }],
        };
        old.normalize();
        assert_eq!(memory.snapshot(hive, root), Some(old));
        assert!(memory.snapshot(hive, r"Software\Other").is_some());
    }

    #[test]
    fn registry_plan_catches_corrupt_or_missing_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let hive = RegistryHive::CurrentUser;
        let root = r"Software\Game";
        let keys = vec![RegistryKey {
            path: root.into(),
            values: vec![RegistryValue { name: "Save".into(), data: RegistryData::Sz("new".into()) }],
        }];
        let mreg = write_registry_backup(&backup, hive, root, keys);
        let mf = Manifest { format: manifest::FORMAT, registry: vec![mreg], ..Default::default() };
        let target = RestoreTarget::default();
        let backup_entry = entry(BackupFormat::Own, "b1", &backup);
        let memory = Arc::new(MemoryRegistry::new());
        let backend: Arc<dyn RegistryBackend> = memory.clone();

        // Same-size corruption: the checksum recorded in the manifest does not match.
        let stored = backup.join("registry/0.json");
        let text = fs::read_to_string(&stored).unwrap();
        fs::write(&stored, text.replace("new", "nex")).unwrap();
        let plan = plan_from_manifest_with_backend(&mf, &backup, &backup_entry, &target, Some(&backend));
        assert!(plan.registry.is_empty());
        assert_eq!(plan.unresolved.len(), 1, "{:?}", plan.unresolved);
        assert!(plan.unresolved[0].1.contains("checksum"), "{:?}", plan.unresolved);

        // Missing snapshot file.
        fs::remove_file(&stored).unwrap();
        let plan = plan_from_manifest_with_backend(&mf, &backup, &backup_entry, &target, Some(&backend));
        assert!(plan.registry.is_empty());
        assert_eq!(plan.unresolved.len(), 1, "{:?}", plan.unresolved);
        assert!(plan.unresolved[0].1.contains("missing or unreadable"), "{:?}", plan.unresolved);
    }

    #[test]
    fn wine_registry_restore_and_undo_uses_the_recorded_prefix() {
        let _serial = in_flight_guard();
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup");
        let undo_root = dir.path().join("undo");
        let prefix = dir.path().join("prefix");
        fs::create_dir_all(&prefix).unwrap();
        let fixture = "WINE REGISTRY Version 2\n;; All keys relative to \\\\User\\\\S-1-5-21-0-0-0-1000\n\n[Software\\\\Game] 1700000000\n#time=1d2e3f\n\"Save\"=\"old\"\n\n[Unrelated\\\\Key] 1700000000\n#time=1d2e3f\n\"Keep\"=\"yes\"\n";
        fs::write(prefix.join("user.reg"), fixture).unwrap();
        let hive = RegistryHive::CurrentUser;
        let root = r"Software\Game";
        let keys = vec![RegistryKey {
            path: root.into(),
            values: vec![RegistryValue { name: "Save".into(), data: RegistryData::Sz("hero".into()) }],
        }];
        let mreg = write_registry_backup(&backup, hive, root, keys);
        let mf = Manifest { format: manifest::FORMAT, registry: vec![mreg], ..Default::default() };
        let wine = Arc::new(WineRegistry::new(&prefix));
        let backend: Arc<dyn RegistryBackend> = wine.clone();
        let target = RestoreTarget { prefix: Some(prefix.clone()), ..Default::default() };
        let plan = plan_from_manifest_with_backend(&mf, &backup, &entry(BackupFormat::Own, "b1", &backup), &target, Some(&backend));
        assert!(plan.unresolved.is_empty(), "{:?}", plan.unresolved);
        assert_eq!(plan.registry.len(), 1);
        assert_eq!(plan.registry[0].status, RestoreStatus::Replaced);

        let outcome = apply_restore(&plan, &undo_root, "deadcell", None).unwrap();
        assert_eq!(outcome.registry_written, 1, "{outcome:?}");
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        let text = fs::read_to_string(prefix.join("user.reg")).unwrap();
        assert!(text.contains("\"Save\"=\"hero\""), "{text}");
        assert!(text.contains("[Unrelated\\\\Key]"), "{text}");
        assert!(text.contains("\"Keep\"=\"yes\""), "{text}");

        let record = outcome.undo.expect("undo record");
        assert_eq!(record.registry.len(), 1);
        assert_eq!(record.registry[0].wine_prefix.as_deref(), Some(prefix.to_string_lossy().as_ref()));
        assert_eq!(undo::undo(&record).unwrap(), 1);
        let text = fs::read_to_string(prefix.join("user.reg")).unwrap();
        assert!(text.contains("\"Save\"=\"old\""), "{text}");
        assert!(text.contains("\"Keep\"=\"yes\""), "{text}");
        let restored = wine.read_key(hive, root).unwrap().unwrap();
        assert_eq!(restored[0].values[0].data, RegistryData::Sz("old".into()));
    }

    #[test]
    fn old_undo_records_without_registry_still_parse() {
        let legacy = r#"{"createdAt":"2026-01-01T00:00:00Z","gameName":"Game","backupId":"b1","entries":[]}"#;
        let record: undo::UndoRecord = serde_json::from_str(legacy).unwrap();
        assert!(record.registry.is_empty());
        assert!(record.entries.is_empty());
    }
}
