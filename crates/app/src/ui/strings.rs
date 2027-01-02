//! All user-visible text of the app (Simplified Chinese).

pub const WINDOW_TITLE: &str = "Keepsake 存档备份";
pub const BOOT_SKIP_HINT: &str = "点击或按任意键跳过";
pub const TAB_GAMES: &str = "游戏";
pub const TAB_SETTINGS: &str = "设置";

pub const MANIFEST_CACHED: &str = "清单已缓存";
pub const MANIFEST_MISSING: &str = "清单未下载";
pub const MANIFEST_REFRESHING: &str = "刷新中…";

pub const SEARCH_LABEL: &str = "搜索";
pub const SEARCH_HINT: &str = "按标题或 AppID 过滤";
pub const REFRESH_GAMES: &str = "刷新游戏列表";
pub const GAMES_EMPTY: &str = "未找到游戏，可在设置页添加手动游戏，或刷新";
pub const SELECT_GAME_HINT: &str = "请选择左侧的游戏";
pub const SOURCE_STEAM: &str = "Steam";
pub const SOURCE_MANUAL: &str = "手动";
pub const SOURCE_LIBRARY: &str = "目录";
pub const LAST_BACKUP: &str = "上次备份";
pub const NO_BACKUP_YET: &str = "—";
pub const COPY: &str = "复制";

pub const LAUNCH_GAME: &str = "启动游戏";
pub const LAUNCHING: &str = "正在启动…";
pub const GAME_RUNNING: &str = "运行中";
pub const SESSION_FINISHING: &str = "游戏已退出，等待存档写入并整理…";
pub const LAUNCH_FAILED: &str = "启动游戏失败";
pub const AUTO_BACKUP_FAILED: &str = "自动备份失败";
pub const GAME_AUTO_BACKUP: &str = "游戏退出后自动备份";
pub const GAME_AUTO_BACKUP_OFF_HINT: &str = "备份开关已关闭，自动备份不会运行";
pub const BACKUP_NOW: &str = "立即备份";
pub const REFRESH: &str = "刷新";
pub const SECTION_SCAN: &str = "检测到的存档";
pub const SECTION_LEARNED: &str = "已学习存档位置";
pub const LEARNED_EMPTY: &str = "尚未从游戏会话学习到存档位置";
pub const LEARNED_VERIFIED: &str = "已验证";
pub const LEARNED_PENDING: &str = "累计两次会话后生效";
pub const SECTION_CUSTOM_PATHS: &str = "自定义存档位置";
pub const SECTION_BACKUPS: &str = "备份列表";
pub const SCAN_EMPTY: &str = "未检测到存档文件，可添加自定义存档位置或刷新清单";
pub const BACKUPS_EMPTY: &str = "暂无备份";
pub const ROOTS_INSTALL: &str = "安装目录";
pub const ROOTS_PREFIX: &str = "Wine 前缀";
pub const ROOTS_USERDATA: &str = "userdata";
pub const ROOTS_NONE: &str = "未解析到安装目录或前缀";
pub const CUSTOM_PATHS_EMPTY: &str = "暂无自定义存档位置";
pub const CUSTOM_PATHS_ADD: &str = "添加位置";
pub const CUSTOM_PATHS_SAVE: &str = "保存自定义位置";
pub const CUSTOM_PATHS_REMOVE: &str = "删除";
pub const CUSTOM_PATHS_SAVED: &str = "自定义存档位置已保存";
pub const PATH_PLACEHOLDER: &str = "子路径或绝对路径";

pub const BACKUP_ACTION_RESTORE: &str = "恢复";
pub const BACKUP_ACTION_RENAME: &str = "重命名";
pub const BACKUP_ACTION_LOCK: &str = "锁定";
pub const BACKUP_ACTION_UNLOCK: &str = "解锁";
pub const BACKUP_ACTION_DELETE: &str = "删除";
pub const BACKUP_READ_ONLY: &str = "只读";
pub const BACKUP_LOCKED: &str = "已锁定";
pub const PLAN_RUNNING: &str = "正在生成恢复预览…";
pub const UNDO_AVAILABLE_PREFIX: &str = "可撤销上次恢复";
pub const UNDO_BUTTON: &str = "撤销上次恢复";
pub const DETAIL_LOADING: &str = "正在加载…";

pub const MODE_AUTO: &str = "自动";
pub const MODE_PERIODIC: &str = "周期";
pub const MODE_MANUAL: &str = "手动";
pub const MODE_PRE_RESTORE: &str = "恢复前";
pub const MODE_LEGACY: &str = "旧格式";

pub const STATUS_NEW: &str = "新增";
pub const STATUS_REPLACED: &str = "覆盖";
pub const STATUS_UNCHANGED: &str = "未变化";

pub const SKIP_DISABLED: &str = "备份已关闭";
pub const SKIP_ALREADY_RUNNING: &str = "另一个备份/恢复正在进行";
pub const SKIP_NO_SAVES: &str = "未找到可备份的存档";
pub const SKIP_UNCHANGED: &str = "存档未变化";

pub const REFRESH_UPDATED: &str = "已更新";
pub const REFRESH_NOT_MODIFIED: &str = "已是最新";
pub const REFRESH_FRESH_CACHE: &str = "缓存仍在有效期内";
pub const REFRESH_FALLBACK: &str = "刷新失败，继续使用旧缓存";
pub const REFRESH_FALLBACK_DETAIL: &str = "详情见日志";
pub const REFRESH_FAILED: &str = "清单刷新失败";

pub const RESTORE_BUSY: &str = "另一个操作正在进行";
pub const RESTORE_NO_FILES: &str = "没有选中任何要恢复的文件";

pub const MANAGE_READ_ONLY: &str = "该备份为只读";
pub const MANAGE_RESTORE_FOLDER: &str = "该备份仅存在于额外恢复目录";
pub const MANAGE_MANIFEST_UNREADABLE: &str = "备份清单无法读取";

pub const ROOT_PREFIX: &str = "Wine 前缀";
pub const ROOT_INSTALL: &str = "安装目录";
pub const ROOT_USERDATA: &str = "userdata";
pub const ROOT_HOME: &str = "用户主目录";
pub const ROOT_ABSOLUTE: &str = "绝对路径";

pub const PLATFORM_UNSET: &str = "未指定";
pub const PLATFORM_WINDOWS: &str = "Windows";
pub const PLATFORM_LINUX: &str = "Linux";

pub const PATH_EMPTY_SUBPATH: &str = "请填写子路径";
pub const PATH_EMPTY_ABSOLUTE: &str = "请填写绝对路径";
pub const PATH_NOT_ABSOLUTE: &str = "绝对路径必须以 / 或 ~/ 开头";

pub const SETTINGS_DATA_DIR: &str = "数据目录";
pub const SETTINGS_GROUP_BACKUP: &str = "备份";
pub const SETTINGS_GROUP_MANIFEST: &str = "清单";
pub const SETTINGS_GROUP_MANUAL: &str = "手动游戏";
pub const SETTINGS_BACKUP_PATH: &str = "备份目录（留空使用默认目录）";
pub const SETTINGS_BACKUP_PATH_EFFECTIVE: &str = "当前生效路径";
pub const SETTINGS_BACKUP_DEFAULT_HINT: &str = "留空 = 数据目录下的 saves";
pub const SETTINGS_MODE: &str = "备份开关";
pub const SETTINGS_MODE_AUTO: &str = "开启（自动备份）";
pub const SETTINGS_MODE_MANUAL: &str = "开启（手动备份）";
pub const SETTINGS_MODE_OFF: &str = "关闭";
pub const SETTINGS_INTERVAL_MINUTES: &str = "运行中定时备份间隔（分钟，留空或 0 = 关闭）";
pub const SETTINGS_INTERVAL_FIELD: &str = "运行中定时备份间隔";
pub const SETTINGS_REALTIME_LEARNING: &str = "实时监控存档目录（学习存档位置）";
pub const SETTINGS_NOTIFY_ONLY_ON_FAILURE: &str = "仅在自动备份失败时提示";
pub const SETTINGS_KEEP_BACKUPS: &str = "每游戏保留份数（0 = 不限）";
pub const SETTINGS_MAX_MB: &str = "每游戏总大小上限（MB，0 = 不限）";
pub const SETTINGS_COMPRESS: &str = "压缩备份";
pub const SETTINGS_RESTORE_PATHS: &str = "额外只读恢复目录";
pub const SETTINGS_RESTORE_PATHS_HINT: &str = "这些目录中的备份只读，只能恢复，不能重命名、锁定或删除";
pub const SETTINGS_RESTORE_PATHS_ADD: &str = "添加目录";
pub const SETTINGS_RESTORE_PATHS_EMPTY: &str = "暂无额外恢复目录";
pub const SETTINGS_LIBRARY_ROOTS: &str = "游戏库目录";
pub const SETTINGS_LIBRARY_ROOTS_HINT: &str = "扫描目录下的游戏文件夹（支持含 drive_c 的 Wine 前缀），自动加入游戏列表";
pub const SETTINGS_LIBRARY_ROOTS_ADD: &str = "添加目录";
pub const SETTINGS_LIBRARY_ROOTS_EMPTY: &str = "暂无游戏库目录";
pub const SETTINGS_LIBRARY_ROOTS_PLACEHOLDER: &str = "例如 ~/Games 或 ~/.wine";
pub const SETTINGS_SAVE: &str = "保存设置";
pub const SETTINGS_SAVED: &str = "设置已保存";
pub const SETTINGS_SAVE_FAILED: &str = "保存设置失败";
pub const SETTINGS_KEEP_BACKUPS_FIELD: &str = "每游戏保留份数";
pub const SETTINGS_MAX_MB_FIELD: &str = "每游戏总大小上限";
pub const SETTINGS_NUMBER_HINT: &str = "请输入非负整数";

pub const MANIFEST_GROUP_URL: &str = "来源 URL";
pub const MANIFEST_GROUP_STATUS: &str = "状态";
pub const MANIFEST_GROUP_FETCHED: &str = "上次获取";
pub const MANIFEST_GROUP_NEVER: &str = "未下载";
pub const MANIFEST_REFRESH_NOW: &str = "立即刷新";

pub const MANUAL_ADD: &str = "添加手动游戏";
pub const MANUAL_EDIT: &str = "编辑";
pub const MANUAL_DELETE: &str = "删除";
pub const MANUAL_EMPTY: &str = "暂无手动游戏";
pub const MANUAL_DISCOVERED_TAG: &str = "自动发现";
pub const MANUAL_FORM_TITLE_ADD: &str = "添加手动游戏";
pub const MANUAL_FORM_TITLE_EDIT: &str = "编辑手动游戏";
pub const MANUAL_FIELD_TITLE: &str = "名称（必填）";
pub const MANUAL_FIELD_INSTALL: &str = "安装目录（可选）";
pub const MANUAL_FIELD_EXECUTABLE: &str = "可执行文件（可选）";
pub const MANUAL_FIELD_PLATFORM: &str = "平台";
pub const MANUAL_FIELD_PREFIX: &str = "Wine 前缀（可选）";
pub const MANUAL_TITLE_REQUIRED: &str = "名称不能为空";
pub const MANUAL_SAVE: &str = "保存";
pub const MANUAL_CANCEL: &str = "取消";
pub const MANUAL_SAVED: &str = "手动游戏已保存";
pub const MANUAL_SAVE_FAILED: &str = "保存手动游戏失败";
pub const MANUAL_DELETED: &str = "手动游戏已删除";
pub const MANUAL_DELETE_FAILED: &str = "删除手动游戏失败";
pub const MANUAL_DELETE_KEEP_NOTE: &str = "删除只移除游戏条目，不会删除其备份与已配置的存档位置。";

pub const DIALOG_CANCEL: &str = "取消";
pub const DIALOG_CLOSE: &str = "关闭";

pub const BACKUP_RUNNING: &str = "正在备份…";
pub const RESTORE_RUNNING: &str = "正在恢复…";
pub const UNDO_RUNNING: &str = "正在撤销恢复…";
pub const DELETE_RUNNING: &str = "正在删除…";
pub const RENAME_RUNNING: &str = "正在重命名…";
pub const LOCK_RUNNING: &str = "正在更新锁定状态…";
pub const SETTINGS_SAVING: &str = "正在保存设置…";
pub const MANUAL_SAVING: &str = "正在保存手动游戏…";

pub const BACKUP_FAILED: &str = "备份失败";
pub const RESTORE_DONE: &str = "恢复完成";
pub const RESTORE_FAILED: &str = "恢复失败";
pub const UNDO_FAILED: &str = "撤销恢复失败";
pub const DELETE_DONE: &str = "删除备份完成";
pub const DELETE_FAILED: &str = "删除备份失败";
pub const RENAME_DONE: &str = "重命名完成";
pub const RENAME_FAILED: &str = "重命名失败";
pub const LOCK_DONE: &str = "锁定状态已更新";
pub const LOCK_FAILED: &str = "锁定状态更新失败";
pub const GAMES_LOAD_FAILED: &str = "加载游戏列表失败";
pub const RESTORE_PLAN_FAILED: &str = "生成恢复预览失败";

pub const RESTORE_PREVIEW_TITLE: &str = "恢复预览";
pub const RESTORE_MISSING_PREFIX: &str = "未找到该游戏的 Wine/Proton 前缀，Wine 内路径可能无法恢复";
pub const RESTORE_GAME_RUNNING: &str = "检测到游戏正在运行，恢复可能被游戏覆盖，建议先关闭游戏";
pub const RESTORE_FILES_TITLE: &str = "文件";
pub const RESTORE_REGISTRY_TITLE: &str = "注册表";
pub const RESTORE_UNRESOLVED_TITLE: &str = "未映射项（不可恢复）";
pub const RESTORE_UNRESOLVED_NOTE: &str = "以下条目指向注册表或无法映射到当前环境的路径，不会执行恢复。";
pub const RESTORE_STATS_PREFIX: &str = "覆盖";
pub const RESTORE_CONFIRM: &str = "确认恢复";
pub const RESTORE_PRE_RESTORE: &str = "恢复前备份";
pub const RESTORE_NO_MAPPED_FILES: &str = "没有可恢复的文件";

pub const RENAME_DIALOG_TITLE: &str = "重命名备份";
pub const RENAME_DIALOG_HINT: &str = "备注（留空表示清除备注）";
pub const RENAME_DIALOG_SAVE: &str = "保存名称";

pub const DELETE_DIALOG_TITLE: &str = "删除备份";
pub const UNDO_DIALOG_TITLE: &str = "撤销上次恢复";
pub const MANUAL_DELETE_DIALOG_TITLE: &str = "删除手动游戏";
pub const UNDO_DIALOG_NOTE: &str = "将把上次恢复覆盖或新建的文件还原，然后保留的副本会被删除。";
pub const UNDO_CONFIRM: &str = "确认撤销";

pub fn backup_success(files: u64, size: &str) -> String {
    format!("已备份 {files} 个文件，共 {size}")
}

pub fn auto_backup_success(title: &str, files: u64, size: &str) -> String {
    format!("{title}：自动备份完成（已备份 {files} 个文件，共 {size}）")
}

pub fn auto_backup_skipped(title: &str, reason: &str) -> String {
    format!("{title}：自动备份跳过（{reason}）")
}

pub fn learned_sessions(sessions: u32) -> String {
    format!("{sessions} 次会话")
}

pub fn learned_count(title: &str, count: usize) -> String {
    format!("{title}：已学习 {count} 个存档位置")
}

pub fn game_running_for(elapsed: &str) -> String {
    format!("游戏运行中（已运行 {elapsed}）")
}

pub fn backup_partial(saved: usize, failed: usize) -> String {
    format!("已备份 {saved} 个文件，但 {failed} 个文件失败")
}

pub fn undo_success(files: usize) -> String {
    format!("已撤销恢复（处理 {files} 个文件）")
}

pub fn restore_written(files: usize) -> String {
    format!("写入 {files} 个文件")
}

pub fn restore_registry_written(keys: usize) -> String {
    format!("写入 {keys} 个注册表项")
}

pub fn restore_unchanged(files: usize) -> String {
    format!("未变化 {files} 个")
}

pub fn restore_failed_count(count: usize) -> String {
    format!("{count} 项失败")
}

pub fn delete_backup_confirm(time: &str) -> String {
    format!("确定删除 {time} 的备份？此操作无法撤销。")
}

pub fn delete_manual_confirm(title: &str) -> String {
    format!("确定删除手动游戏「{title}」？")
}

pub fn row_error(index: usize, message: &str) -> String {
    format!("第 {} 项：{message}", index + 1)
}

pub fn number_error(field: &str) -> String {
    format!("{field}：{SETTINGS_NUMBER_HINT}")
}

pub fn backup_entry_summary(files: usize, size: &str) -> String {
    format!("{files} 个文件 · {size}")
}

pub fn plan_stats(overwrites: usize, new_count: usize, unchanged: usize) -> String {
    format!("{RESTORE_STATS_PREFIX} {overwrites} 个，新增 {new_count} 个，未变化 {unchanged} 个")
}

pub fn undo_available(time: &str) -> String {
    format!("{UNDO_AVAILABLE_PREFIX}（{time}）")
}

pub const CUSTOM_PATHS_SAVING: &str = "正在保存自定义存档位置…";
pub const INIT_FAILED: &str = "无法确定数据目录或用户主目录";
pub const SETTINGS_FILE_ERROR: &str = "设置文件错误";
pub const GAMES_FILE_ERROR: &str = "手动游戏文件错误";
pub const RELOAD_FILES: &str = "重新加载";
pub const SETTINGS_FILE_INVALID: &str = "设置文件损坏，未写入；请先修复或重新加载";

pub fn copied(value: &str) -> String {
    format!("已复制：{value}")
}
