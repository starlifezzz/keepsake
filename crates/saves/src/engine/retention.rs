//! Backup retention: deleting old backups of one game beyond the configured
//! limit, and removing backup folders left without a manifest by a crashed
//! backup. Locked backups and old formats are never touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::manifest;

/// Backup folders without a manifest older than this are leftovers of an
/// interrupted backup and are removed before the next one.
pub const INCOMPLETE_AGE: Duration = Duration::from_secs(60 * 60);

/// What one prune pass removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PruneReport {
    /// Backup folders deleted.
    pub removed: Vec<PathBuf>,
    /// Sum of the deleted backups' manifest sizes. Files hard-linked into
    /// another backup share storage, so the released disk space can be
    /// smaller.
    pub freed_bytes: u64,
    /// Folders that could not be deleted.
    pub failed: usize,
}

impl PruneReport {
    pub fn removed_count(&self) -> usize {
        self.removed.len()
    }
}

struct Candidate {
    dir: PathBuf,
    created: String,
    locked: bool,
    bytes: u64,
}

fn own_backups(game_dir: &Path) -> Vec<Candidate> {
    let Ok(entries) = fs::read_dir(game_dir) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(m) = manifest::read_manifest(&dir) else { continue };
        if !m.is_own() {
            continue;
        }
        let bytes = m.total_bytes();
        out.push(Candidate { dir, created: m.created, locked: m.locked, bytes });
    }
    out
}

/// Keeps the newest `keep` unlocked backups in `game_dir` and deletes the
/// rest (`keep == 0` = no count limit). With `max_bytes > 0`, the kept
/// unlocked backups may also not total more than `max_bytes` (the file sizes
/// recorded in their manifests); the oldest are removed first until they
/// fit. `protect` (the backup just written) is
/// never deleted, even when it alone exceeds the limits. Locked backups are
/// kept and count toward neither limit. Old formats and folders without a
/// manifest are left alone.
pub fn prune_game_backups(game_dir: &Path, keep: u32, max_bytes: u64, protect: Option<&Path>) -> PruneReport {
    let mut report = PruneReport::default();
    if keep == 0 && max_bytes == 0 {
        return report;
    }
    let mut backups: Vec<(bool, Candidate)> = own_backups(game_dir).into_iter().map(|c| (protect.is_some_and(|p| p == c.dir), c)).collect();
    // Newest first; on equal timestamps the protected folder goes first, then
    // by folder name descending (a `-1`, `-2` suffix is newer than the plain
    // stamp) so the result is deterministic.
    backups.sort_by(|(pa, a), (pb, b)| b.created.cmp(&a.created).then_with(|| pb.cmp(pa)).then_with(|| b.dir.cmp(&a.dir)));
    let unlocked: Vec<(bool, Candidate)> = backups.into_iter().filter(|(_, c)| !c.locked).collect();
    let mut keep_flags = vec![false; unlocked.len()];
    let mut kept = 0u32;
    for (i, (protected, _)) in unlocked.iter().enumerate() {
        if *protected || keep == 0 || kept < keep {
            keep_flags[i] = true;
            kept = kept.saturating_add(1);
        }
    }
    if max_bytes > 0 {
        let mut total: u64 = unlocked.iter().enumerate().filter(|(i, _)| keep_flags[*i]).map(|(_, (_, c))| c.bytes).sum();
        for i in (0..unlocked.len()).rev() {
            if total <= max_bytes {
                break;
            }
            if keep_flags[i] && !unlocked[i].0 {
                keep_flags[i] = false;
                total = total.saturating_sub(unlocked[i].1.bytes);
            }
        }
    }
    for i in (0..unlocked.len()).rev() {
        if keep_flags[i] {
            continue;
        }
        let b = &unlocked[i].1;
        match manifest::remove_dir_all_if_exists(&b.dir) {
            Ok(()) => {
                report.freed_bytes = report.freed_bytes.saturating_add(b.bytes);
                report.removed.push(b.dir.clone());
            }
            Err(e) => {
                log::warn!("could not delete old backup {}: {e}", b.dir.display());
                report.failed += 1;
            }
        }
    }
    report
}

/// Removes backup folders under `game_dir` left without a manifest by a
/// crashed or interrupted backup. Folders modified less than
/// [`INCOMPLETE_AGE`] ago are left alone (another process may be writing
/// them), and a game folder holding an old Ludusavi `mapping.yaml` is left
/// entirely alone. Returns the folders removed.
pub fn remove_incomplete_backups(game_dir: &Path) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    if game_dir.join("mapping.yaml").is_file() {
        return removed;
    }
    let Ok(entries) = fs::read_dir(game_dir) else { return removed };
    let now = SystemTime::now();
    for entry in entries.filter_map(Result::ok) {
        let Ok(file_type) = entry.file_type() else { continue };
        if !file_type.is_dir() {
            continue;
        }
        let dir = entry.path();
        if dir.join(manifest::MANIFEST_NAME).is_file() {
            continue;
        }
        let old =
            fs::metadata(&dir).and_then(|m| m.modified()).ok().is_some_and(|m| now.duration_since(m).is_ok_and(|d| d >= INCOMPLETE_AGE));
        if !old {
            continue;
        }
        match manifest::remove_dir_all_if_exists(&dir) {
            Ok(()) => {
                log::info!("removed incomplete backup folder {}", dir.display());
                removed.push(dir);
            }
            Err(e) => log::warn!("could not remove incomplete backup folder {}: {e}", dir.display()),
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs::FileTimes;

    fn own_manifest(created: &str, locked: bool, bytes: u64) -> manifest::Manifest {
        manifest::Manifest {
            format: manifest::FORMAT,
            writer: manifest::WRITER.into(),
            created: created.into(),
            locked,
            files: vec![manifest::ManifestFile {
                root: "home".into(),
                rel: "save.sav".into(),
                size: bytes,
                mtime_ns: 0,
                sha256: String::new(),
                compression: String::new(),
            }],
            ..Default::default()
        }
    }

    fn add_backup(game_dir: &Path, name: &str, m: &manifest::Manifest) -> PathBuf {
        let dir = game_dir.join(name);
        fs::create_dir_all(&dir).unwrap();
        manifest::write_manifest(&dir, m).unwrap();
        dir
    }

    #[test]
    fn prune_keeps_the_newest_unlocked_backups_and_protects_locked_ones() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join("Game [app]");
        fs::create_dir_all(&game_dir).unwrap();
        let b1 = add_backup(&game_dir, "20260101T000000Z", &own_manifest("2026-01-01T00:00:00.000Z", false, 10));
        let b2 = add_backup(&game_dir, "20260102T000000Z", &own_manifest("2026-01-02T00:00:00.000Z", true, 20));
        let b3 = add_backup(&game_dir, "20260103T000000Z", &own_manifest("2026-01-03T00:00:00.000Z", false, 30));
        let b4 = add_backup(&game_dir, "20260104T000000Z", &own_manifest("2026-01-04T00:00:00.000Z", false, 40));
        let b5 = add_backup(&game_dir, "20260105T000000Z", &own_manifest("2026-01-05T00:00:00.000Z", false, 50));

        // Keep the newest 2 unlocked: b1 and b3 go; the locked b2 stays and
        // does not count toward the limit.
        let report = prune_game_backups(&game_dir, 2, 0, Some(&b5));
        assert_eq!(report.removed_count(), 2);
        assert_eq!(report.freed_bytes, 40);
        assert!(!b1.exists(), "the oldest unlocked backup is removed");
        assert!(b2.exists(), "a locked backup is never removed and takes no slot");
        assert!(!b3.exists(), "an unlocked backup beyond the limit is removed");
        assert!(b4.exists());
        assert!(b5.exists(), "the backup just written is protected");
        assert!(report.removed.contains(&b1));
        assert!(report.removed.contains(&b3));
    }

    #[test]
    fn prune_with_zero_keeps_everything_and_ignores_legacy_or_foreign_folders() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join("Game [app]");
        fs::create_dir_all(&game_dir).unwrap();
        for i in 1..=4 {
            let created = format!("2026-01-0{i}T00:00:00.000Z");
            add_backup(&game_dir, &format!("2026010{i}T000000Z"), &own_manifest(&created, false, 1));
        }
        // An old helper-script backup (no writer) and a foreign folder with
        // no readable manifest.
        let legacy = game_dir.join("legacy");
        fs::create_dir_all(&legacy).unwrap();
        let mut old = own_manifest("2025-01-01T00:00:00.000Z", false, 1);
        old.writer.clear();
        manifest::write_manifest(&legacy, &old).unwrap();
        let junk = game_dir.join("not-a-backup");
        fs::create_dir_all(junk.join("nested")).unwrap();

        assert!(prune_game_backups(&game_dir, 0, 0, None).removed.is_empty());
        assert_eq!(fs::read_dir(&game_dir).unwrap().count(), 6);

        let report = prune_game_backups(&game_dir, 1, 0, None);
        assert_eq!(report.removed_count(), 3);
        assert!(legacy.exists(), "old formats are read-only");
        assert!(junk.exists(), "folders without a manifest are not backups");
        assert!(game_dir.join("20260104T000000Z").exists());
    }

    #[test]
    fn prune_enforces_the_size_limit_oldest_first_and_keeps_protected_and_locked() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join("Game [app]");
        fs::create_dir_all(&game_dir).unwrap();
        let b1 = add_backup(&game_dir, "20260101T000000Z", &own_manifest("2026-01-01T00:00:00.000Z", false, 100));
        let b2 = add_backup(&game_dir, "20260102T000000Z", &own_manifest("2026-01-02T00:00:00.000Z", true, 999));
        let b3 = add_backup(&game_dir, "20260103T000000Z", &own_manifest("2026-01-03T00:00:00.000Z", false, 100));
        let b4 = add_backup(&game_dir, "20260104T000000Z", &own_manifest("2026-01-04T00:00:00.000Z", false, 100));
        let b5 = add_backup(&game_dir, "20260105T000000Z", &own_manifest("2026-01-05T00:00:00.000Z", false, 100));

        // Four unlocked backups of 100 bytes total 400; the locked 999 bytes
        // neither count nor get deleted. The oldest one goes to fit 300.
        let report = prune_game_backups(&game_dir, 0, 300, Some(&b5));
        assert_eq!(report.removed_count(), 1, "{report:?}");
        assert!(!b1.exists());
        assert!(b2.exists(), "a locked backup counts toward no limit");
        assert!(b3.exists() && b4.exists() && b5.exists());

        // Below the size of the newest backup, only older ones are removed.
        let b6 = add_backup(&game_dir, "20260106T000000Z", &own_manifest("2026-01-06T00:00:00.000Z", false, 100));
        let report = prune_game_backups(&game_dir, 0, 10, Some(&b6));
        assert_eq!(report.removed_count(), 3, "{report:?}");
        assert!(b6.exists(), "the backup just written stays even above the limit");
        assert!(!b3.exists() && !b4.exists() && !b5.exists());
        assert!(b2.exists());
    }

    #[test]
    fn prune_applies_the_count_and_size_limits_together() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join("Game [app]");
        fs::create_dir_all(&game_dir).unwrap();
        let b1 = add_backup(&game_dir, "20260101T000000Z", &own_manifest("2026-01-01T00:00:00.000Z", false, 100));
        let b2 = add_backup(&game_dir, "20260102T000000Z", &own_manifest("2026-01-02T00:00:00.000Z", false, 100));
        let b3 = add_backup(&game_dir, "20260103T000000Z", &own_manifest("2026-01-03T00:00:00.000Z", false, 100));

        // Count keeps b3 and b2; the 150-byte limit then also drops b2.
        let report = prune_game_backups(&game_dir, 2, 150, Some(&b3));
        assert_eq!(report.removed_count(), 2, "{report:?}");
        assert!(!b1.exists() && !b2.exists());
        assert!(b3.exists());
    }

    #[test]
    fn prune_keeps_the_protected_backup_even_with_an_equal_timestamp() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join("Game [app]");
        fs::create_dir_all(&game_dir).unwrap();
        let created = "2026-01-01T00:00:00.000Z";
        let a = add_backup(&game_dir, "a", &own_manifest(created, false, 1));
        let b = add_backup(&game_dir, "b", &own_manifest(created, false, 1));
        // Even though "a" sorts after "b" by name, the protected one wins the
        // single slot.
        let report = prune_game_backups(&game_dir, 1, 0, Some(&b));
        assert_eq!(report.removed_count(), 1);
        assert!(b.exists());
        assert!(!a.exists());
    }

    #[test]
    fn prune_treats_a_suffix_directory_as_newer_on_an_equal_timestamp() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join("Game [app]");
        fs::create_dir_all(&game_dir).unwrap();
        let created = "2026-01-01T00:00:00.000Z";
        let plain = add_backup(&game_dir, "20260101T000000Z", &own_manifest(created, false, 1));
        let first = add_backup(&game_dir, "20260101T000000Z-1", &own_manifest(created, false, 1));
        let second = add_backup(&game_dir, "20260101T000000Z-2", &own_manifest(created, false, 1));
        let report = prune_game_backups(&game_dir, 2, 0, None);
        assert_eq!(report.removed_count(), 1);
        assert!(!plain.exists(), "the plain stamp is the oldest");
        assert!(first.exists() && second.exists());
    }

    #[cfg(unix)]
    fn open_dir_for_times(dir: &Path) -> fs::File {
        fs::File::open(dir).unwrap()
    }

    #[cfg(windows)]
    fn open_dir_for_times(dir: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES};
        fs::OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir).unwrap()
    }

    fn set_old_mtime(dir: &Path, age: Duration) {
        let when = SystemTime::now() - age;
        let f = open_dir_for_times(dir);
        f.set_times(FileTimes::new().set_modified(when)).unwrap();
    }

    #[test]
    fn incomplete_backups_are_removed_only_when_old_and_manifestless() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join("Game [app]");
        fs::create_dir_all(&game_dir).unwrap();

        let old_incomplete = game_dir.join("20260101T000000Z");
        fs::create_dir_all(old_incomplete.join("home")).unwrap();
        set_old_mtime(&old_incomplete, INCOMPLETE_AGE + Duration::from_secs(60));

        let recent_incomplete = game_dir.join("20260102T000000Z");
        fs::create_dir_all(&recent_incomplete).unwrap();

        let complete = add_backup(&game_dir, "20260103T000000Z", &own_manifest("2026-01-03T00:00:00.000Z", false, 1));
        set_old_mtime(&complete, INCOMPLETE_AGE + Duration::from_secs(60));

        let removed = remove_incomplete_backups(&game_dir);
        assert_eq!(removed, vec![old_incomplete.clone()]);
        assert!(!old_incomplete.exists());
        assert!(recent_incomplete.exists(), "a fresh folder may belong to a running backup");
        assert!(complete.exists(), "a folder with a manifest is a real backup");
    }

    #[test]
    fn incomplete_cleanup_leaves_a_legacy_ludusavi_folder_alone() {
        let root = tempfile::tempdir().unwrap();
        let game_dir = root.path().join("Game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("mapping.yaml"), b"Game:\n").unwrap();
        let leftover = game_dir.join("stray");
        fs::create_dir_all(&leftover).unwrap();
        set_old_mtime(&leftover, INCOMPLETE_AGE + Duration::from_secs(60));

        assert!(remove_incomplete_backups(&game_dir).is_empty());
        assert!(leftover.exists());
    }
}
