//! Pure formatting and label helpers shared by the UI.

use chrono::{DateTime, Local};
use keepsake_host::manifest::RefreshState;
use keepsake_saves::engine::manage::ManageError;
use keepsake_saves::engine::restore::{RestoreError, RestoreStatus};

use crate::ui::strings;

/// Human-readable size with one decimal place (`B` stays whole).
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// ISO time as local `YYYY-MM-DD HH:MM`; unparseable text stays as-is and an
/// empty value becomes a dash.
pub fn format_time(iso: &str) -> String {
    let trimmed = iso.trim();
    if trimmed.is_empty() {
        return strings::NO_BACKUP_YET.into();
    }
    match DateTime::parse_from_rfc3339(trimmed) {
        Ok(time) => time.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string(),
        Err(_) => trimmed.to_string(),
    }
}

/// A running duration as `m:ss`, or `h:mm:ss` from one hour up.
pub fn elapsed_clock(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// Chinese label for a backup's `skipped_reason`; unknown reasons stay as-is.
pub fn skipped_reason_label(reason: &str) -> String {
    match reason {
        "disabled" => strings::SKIP_DISABLED.into(),
        "already-running" => strings::SKIP_ALREADY_RUNNING.into(),
        "no-saves" => strings::SKIP_NO_SAVES.into(),
        "unchanged" => strings::SKIP_UNCHANGED.into(),
        other => other.to_string(),
    }
}

/// Chinese label for a backup mode.
pub fn mode_label(mode: &str) -> String {
    match mode {
        "auto" => strings::MODE_AUTO.into(),
        "periodic" => strings::MODE_PERIODIC.into(),
        "manual" => strings::MODE_MANUAL.into(),
        "pre-restore" => strings::MODE_PRE_RESTORE.into(),
        "legacy" => strings::MODE_LEGACY.into(),
        other => other.to_string(),
    }
}

/// Chinese label for a restore file/registry status.
pub fn restore_status_label(status: RestoreStatus) -> &'static str {
    match status {
        RestoreStatus::New => strings::STATUS_NEW,
        RestoreStatus::Replaced => strings::STATUS_REPLACED,
        RestoreStatus::Unchanged => strings::STATUS_UNCHANGED,
    }
}

/// Chinese message for each manifest refresh state.
pub fn refresh_message(state: RefreshState) -> &'static str {
    match state {
        RefreshState::Updated => strings::REFRESH_UPDATED,
        RefreshState::NotModified => strings::REFRESH_NOT_MODIFIED,
        RefreshState::FreshCache => strings::REFRESH_FRESH_CACHE,
        RefreshState::Fallback => strings::REFRESH_FALLBACK,
    }
}

/// The full line shown after a forced manifest refresh.
pub fn manifest_refresh_text(state: RefreshState, entries: usize) -> String {
    match state {
        RefreshState::Fallback => format!("{}（{}）", strings::REFRESH_FALLBACK, strings::REFRESH_FALLBACK_DETAIL),
        _ => format!("{}（{entries} 条）", refresh_message(state)),
    }
}

/// A game's source label (`Steam` / `手动`).
pub fn source_label(runner: &str) -> String {
    match runner {
        "steam" => strings::SOURCE_STEAM.into(),
        "manual" => strings::SOURCE_MANUAL.into(),
        other => other.to_string(),
    }
}

/// A game's source label; a game found by scanning library folders shows
/// `目录` instead of `手动`.
pub fn source_label_for(runner: &str, discovered: bool) -> String {
    if runner == "manual" && discovered {
        strings::SOURCE_LIBRARY.into()
    } else {
        source_label(runner)
    }
}

/// A restore failure as shown to the user.
pub fn restore_error_message(error: &RestoreError) -> String {
    match error {
        RestoreError::Busy => strings::RESTORE_BUSY.into(),
        RestoreError::NoFiles => strings::RESTORE_NO_FILES.into(),
        RestoreError::Message(message) => message.clone(),
    }
}

/// A backup management failure as shown to the user.
pub fn manage_error_message(error: &ManageError) -> String {
    match error {
        ManageError::ReadOnly => strings::MANAGE_READ_ONLY.into(),
        ManageError::RestoreFolder => strings::MANAGE_RESTORE_FOLDER.into(),
        ManageError::ManifestUnreadable => strings::MANAGE_MANIFEST_UNREADABLE.into(),
        ManageError::Io(message) => message.clone(),
    }
}

/// A root kind's Chinese label.
pub fn root_label(root: &str) -> String {
    match root {
        "prefix" => strings::ROOT_PREFIX.into(),
        "install" => strings::ROOT_INSTALL.into(),
        "userdata" => strings::ROOT_USERDATA.into(),
        "home" => strings::ROOT_HOME.into(),
        "absolute" => strings::ROOT_ABSOLUTE.into(),
        other => other.to_string(),
    }
}

/// A manual game platform's label.
pub fn platform_label(platform: Option<&str>) -> String {
    match platform {
        None | Some("") => strings::PLATFORM_UNSET.into(),
        Some("windows") => strings::PLATFORM_WINDOWS.into(),
        Some("linux") => strings::PLATFORM_LINUX.into(),
        Some(other) => other.to_string(),
    }
}

/// Validation failure of a custom save location row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathError {
    EmptySubpath,
    EmptyAbsolute,
    NotAbsolute,
}

impl PathError {
    pub fn message(self) -> &'static str {
        match self {
            Self::EmptySubpath => strings::PATH_EMPTY_SUBPATH,
            Self::EmptyAbsolute => strings::PATH_EMPTY_ABSOLUTE,
            Self::NotAbsolute => strings::PATH_NOT_ABSOLUTE,
        }
    }
}

/// Checks a custom save location: non-absolute roots need a subpath; absolute
/// paths must be non-empty and either absolute or start with `~/`.
pub fn validate_path_entry(root: &str, path: &str) -> Result<(), PathError> {
    let root = root.trim();
    let path = path.trim();
    if root == "absolute" {
        if path.is_empty() {
            return Err(PathError::EmptyAbsolute);
        }
        if path.starts_with("~/") || std::path::Path::new(path).is_absolute() {
            Ok(())
        } else {
            Err(PathError::NotAbsolute)
        }
    } else if path.is_empty() {
        Err(PathError::EmptySubpath)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_use_binary_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.0 KiB");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(format_size(1024 * 1024), "1.0 MiB");
        assert_eq!(format_size(3 * 1024 * 1024 * 1024 + 512 * 1024 * 1024), "3.5 GiB");
    }

    #[test]
    fn times_are_formatted_or_left_alone() {
        assert_eq!(format_time(""), "—");
        assert_eq!(format_time("not a time"), "not a time");
        let formatted = format_time("2026-01-01T00:00:00.000Z");
        assert_eq!(formatted.len(), 16, "{formatted}");
        assert!(formatted.contains('-') && formatted.contains(':'));
    }

    #[test]
    fn elapsed_clocks_use_minutes_and_hours() {
        assert_eq!(elapsed_clock(0), "0:00");
        assert_eq!(elapsed_clock(9), "0:09");
        assert_eq!(elapsed_clock(65), "1:05");
        assert_eq!(elapsed_clock(3599), "59:59");
        assert_eq!(elapsed_clock(3600), "1:00:00");
        assert_eq!(elapsed_clock(3725), "1:02:05");
    }

    #[test]
    fn skipped_reasons_and_modes_have_chinese_labels() {
        assert_eq!(skipped_reason_label("disabled"), "备份已关闭");
        assert_eq!(skipped_reason_label("already-running"), "另一个备份/恢复正在进行");
        assert_eq!(skipped_reason_label("no-saves"), "未找到可备份的存档");
        assert_eq!(skipped_reason_label("unchanged"), "存档未变化");
        assert_eq!(skipped_reason_label("other"), "other");

        assert_eq!(mode_label("auto"), "自动");
        assert_eq!(mode_label("periodic"), "周期");
        assert_eq!(mode_label("manual"), "手动");
        assert_eq!(mode_label("pre-restore"), "恢复前");
        assert_eq!(mode_label("legacy"), "旧格式");
        assert_eq!(mode_label("x"), "x");
    }

    #[test]
    fn restore_statuses_and_refresh_messages_are_mapped() {
        assert_eq!(restore_status_label(RestoreStatus::New), "新增");
        assert_eq!(restore_status_label(RestoreStatus::Replaced), "覆盖");
        assert_eq!(restore_status_label(RestoreStatus::Unchanged), "未变化");
        assert_eq!(refresh_message(RefreshState::Updated), "已更新");
        assert_eq!(refresh_message(RefreshState::NotModified), "已是最新");
        assert_eq!(refresh_message(RefreshState::FreshCache), "缓存仍在有效期内");
        assert_eq!(refresh_message(RefreshState::Fallback), "刷新失败，继续使用旧缓存");
    }

    #[test]
    fn manifest_messages_and_source_labels_are_mapped() {
        assert_eq!(manifest_refresh_text(RefreshState::Updated, 12), "已更新（12 条）");
        assert_eq!(manifest_refresh_text(RefreshState::NotModified, 3), "已是最新（3 条）");
        assert_eq!(manifest_refresh_text(RefreshState::FreshCache, 4), "缓存仍在有效期内（4 条）");
        assert_eq!(manifest_refresh_text(RefreshState::Fallback, 5), "刷新失败，继续使用旧缓存（详情见日志）");
        assert_eq!(source_label("steam"), "Steam");
        assert_eq!(source_label("manual"), "手动");
        assert_eq!(source_label("other"), "other");
        assert_eq!(source_label_for("manual", true), "目录");
        assert_eq!(source_label_for("manual", false), "手动");
        assert_eq!(source_label_for("steam", true), "Steam");
    }

    #[test]
    fn restore_errors_are_mapped() {
        assert_eq!(restore_error_message(&RestoreError::Busy), "另一个操作正在进行");
        assert_eq!(restore_error_message(&RestoreError::NoFiles), "没有选中任何要恢复的文件");
        assert_eq!(restore_error_message(&RestoreError::Message("boom".into())), "boom");
    }

    #[test]
    fn manage_errors_are_mapped() {
        assert_eq!(manage_error_message(&ManageError::ReadOnly), "该备份为只读");
        assert_eq!(manage_error_message(&ManageError::RestoreFolder), "该备份仅存在于额外恢复目录");
        assert_eq!(manage_error_message(&ManageError::ManifestUnreadable), "备份清单无法读取");
        assert_eq!(manage_error_message(&ManageError::Io("x".into())), "x");
    }

    #[test]
    fn custom_path_validation_checks_root_kind() {
        assert_eq!(validate_path_entry("home", "saves"), Ok(()));
        assert_eq!(validate_path_entry("prefix", "   "), Err(PathError::EmptySubpath));
        assert_eq!(validate_path_entry("absolute", ""), Err(PathError::EmptyAbsolute));
        assert_eq!(validate_path_entry("absolute", "relative/path"), Err(PathError::NotAbsolute));
        assert_eq!(validate_path_entry("absolute", "~/saves"), Ok(()));
        let absolute = std::env::temp_dir().join("saves");
        assert_eq!(validate_path_entry("absolute", &absolute.to_string_lossy()), Ok(()));
    }
}
