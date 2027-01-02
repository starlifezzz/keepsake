# Keepsake 桌面应用设计（宿主层 + 简体中文 UI）

日期：2027-01-01
状态：已实现（2027-01-02 更新）

## 1. 目标与范围

把 `keepsake-saves` 引擎（已有）接入一个可独立运行的桌面应用：

- 探测本机 Steam、配置的游戏库目录（含 Wine 前缀）与反安装注册表中的已安装游戏，支持手动添加自定义游戏。
- 读取 Epic/Legendary 与 Heroic 的安装、存档路径（宿主能力；Legendary 游戏尚未列入游戏列表，见 §4.8）；支持 Windows 与 Wine 前缀注册表存档的备份/恢复。
- 展示选中游戏的存档检测结果、备份列表。
- 手动备份、带预览的恢复、恢复撤销、重命名、锁定/解锁、删除。
- 启动游戏并跟踪进程：运行中监控存档目录、可选定周期备份，退出后学习存档位置并自动备份。
- 设置页（备份目录、保留策略、压缩、额外恢复目录、备份开关、自动备份与定时/学习选项、游戏库目录、manifest 刷新、手动游戏管理）。
- 界面语言：简体中文（首版不做语言切换）。

### 非目标（首版不做）

- 不做单文件 zip 导出/导入、不做旧 Ludusavi 备份的专用界面（引擎 `list_backups` 仍会列出旧格式条目，按只读展示）。
- 不打包中文字体文件，运行时使用 eframe/egui 的系统字体回退（见 §5.7）。
- 不改动 `crates/saves` 引擎的公开行为与 `SavesHost` 边界（除测量后确认必要的极小修补外，默认不改引擎）。

## 2. 现有基础（已核实）

- 引擎 crate：`crates/saves`（`keepsake-saves`），入口模块 `lib.rs` 导出 `config`、`engine`、`host`、`model`、`resolver`、`util`。
- `SavesHost` 特征（`crates/saves/src/host.rs`）要求实现：
  `home`、`exists`、`data_root`、`load_saves_settings`、`local_meta`、`sideload`、
  `legendary_install_path`、`steam_data`、`configured_wine_prefix`、`shared_wine_prefixes`、
  `epic_save_path`、`game_config_save_locations`、`record_saves_backup`、
  `cleanup_learned_noise`、`record_learned_saves`、`import_learned_saves`，
  以及带默认实现的可选方法 `registry_backend`、`save_manifest`。
- 引擎可直接复用的公开 API：
  - `engine::backup::{backup_for_game, BackupReason, SavesGame, SavesBackupResult}`
  - `engine::list::{list_backups, BackupEntry, BackupFormat}`
  - `engine::manage::{delete_backup, set_locked, set_name, ManageError}`
  - `engine::restore::{plan_restore, apply_restore, target_for_game, RestorePlan, RestoreOutcome, RestoreError}`
  - `engine::restore::undo::{latest, list, undo}` 与 `apply_restore` 返回的 `RestoreOutcome.undo`
  - `engine::scan::{scan_game, ScannedFile, SaveSource}`
  - `engine::roots::{game_roots, backup_root, expand_home}`
  - `engine::registry::WineRegistry`
  - `engine::vdf::Vdf`（Steam `libraryfolders.vdf` / `appmanifest_*.acf` 文本解析器）
  - `resolver::manifest::{ManifestStore, HttpManifestFetcher, RefreshPolicy, SyncSource}`
  - `util::fs::write_atomic`
- `SavesGame { app_name, title, runner, steam_app_id }`；宿主 `game_key(runner, app_name) = "runner:appName"`。
- `SavesSettings`（`config.rs`）字段：`mode`、`backup_path`、`auto_backup_off`、`auto_backup_on`、
  `notify_only_on_failure`、`interval_minutes`、`keep_backups`、`max_backup_bytes`、`compress_backups`、
  `restore_paths`、`realtime_learning`、`game_paths`、`learned`、`last_backups`、`last_backup_at`、
  `last_backup_game`、`last_backup_path`、`last_error`、`extra`（flatten 未知键）。
  `manual_backup_allowed()` 仅在 `mode != "off"` 时为真。
- 引擎备份/恢复是阻塞同步调用，由宿主放到工作线程执行。

## 3. 架构

工作区新增两个 crate：

| 路径 | crate 名 | 职责 |
| --- | --- | --- |
| `crates/host` | `keepsake-host` | 桌面宿主：数据目录、设置读写、游戏列表（Steam 探测 + 游戏库目录/注册表自动发现 + 手动游戏）、Wine 前缀辅助、Epic/Legendary 元数据读取、启动与进程跟踪、manifest 缓存与刷新、Windows/Wine 注册表后端、`SavesHost` 实现。纯同步库，无 UI 依赖。 |
| `crates/app` | `keepsake` | egui/eframe 桌面应用二进制：简体中文 UI、后台任务调度、游戏会话与自动备份、错误展示。 |

依赖方向：

```
keepsake (app)  ──>  keepsake-host  ──>  keepsake-saves
      │                    │
      └──> eframe/egui     └──> dirs, serde, serde_json, chrono, log, anyhow, keepsake-saves
                                └──> (Windows) windows-sys
```

`crates/saves` 不反向依赖任何宿主/UI 代码。

## 4. 宿主层（`keepsake-host`）

### 4.1 数据目录与文件布局

根目录解析优先级：

1. 环境变量 `KEEPSAKE_DATA_DIR`（非空）；
2. `dirs::data_dir()/keepsake`（Linux `~/.local/share/keepsake`，Windows `%APPDATA%\keepsake`）；
3. 兜底：`home/.local/share/keepsake`。

布局：

```
<data_root>/
  settings.json        SavesSettings（含未知键），原子写（temp sibling + rename）
  games.json           手动游戏与自动发现游戏列表
  libraries.json       游戏库目录（自动发现扫描的根目录）
  manifest/
    manifest.yaml      ManifestStore 缓存
    manifest.meta.json ManifestStore 元数据（URL/etag/fetched_at/sha256）
  saves/               默认备份根（settings.backupPath 为空时引擎的默认）
  restore-undo/        恢复前 undo 快照根（undo_root）
```

`HostEnv` 结构承载可注入的参数（`data_root`、`home`、`steam_dir`、`legendary_dir`、`config_home`），测试用临时目录构造，不依赖真实用户环境；生产用 `HostEnv::detect()` 读取环境变量（`KEEPSAKE_DATA_DIR`、`STEAM_DIR`、`LEGENDARY_CONFIG_PATH`）与 `dirs`。

### 4.2 `settings.rs`

- `load()`：读取 `settings.json`。
  - 文件不存在 → `SavesSettings::default()`，并把 `mode` 设为 `"manual"`（首版仅供手动备份；其他字段保持引擎默认）。
  - 文件存在但非法 JSON → 返回错误（附文件路径与解析信息），不自动覆盖。
- `save(&SavesSettings)`：`serde_json::to_vec_pretty` 后 `keepsake_saves::util::fs::write_atomic`。`SavesSettings` 的 `extra` 与各子结构的 `extra` 保证未知键往返保留。
- `update(|&mut SavesSettings| -> Result<T>)`：读 → 改 → 原子写，返回 `T`。
- 引擎回调语义（对应 `SavesHost`）：
  - `record_saves_backup(BackupRecord)`：
    - `error == None`：写入 `last_backups[key]`（`at`/`game`/`path`），更新 `last_backup_at`/`last_backup_game`/`last_backup_path`，清空 `last_error`；
    - `error == Some(_)`：不覆盖上次成功字段，写 `last_error`。
  - `record_learned_saves(runner, app_name, observations)`：先按 `scan::learned_path_is_noise` 清噪；`root` 仅接受 `prefix|install|userdata|home|absolute`；同 `(root, path)` 已存在则 `sessions += 1`（饱和加）、`last_seen` 取较新、`verified |= obs.verified`；新增条目 `sessions = 1`；随后去掉被更深同根路径覆盖的父路径条目（与 Heronite 既有语义一致）。
  - `import_learned_saves(runner, app_name, observations)`：同上但新增/更新条目 `verified = true`，返回新增或更新的条数。
  - `cleanup_learned_noise()`：删除匹配当前噪声规则的已学习条目，返回删除数；无变化时不写盘。

### 4.3 `steam.rs`（Steam 探测）

- 定位 Steam 根（按顺序取首个包含 `steamapps` 目录的候选）：
  - 若设置了 `HostEnv.steam_dir` 或环境变量 `STEAM_DIR`，只用它；
  - Linux：`~/.steam/steam`、`~/.steam/root`、`~/.local/share/Steam`、`~/.var/app/com.valvesoftware.Steam/data/Steam`；
  - Windows：`C:\Program Files (x86)\Steam`、`C:\Program Files\Steam`（盘符取 `SystemDrive` 环境变量，缺省 `C:`）。
- 库根列表（`library_roots`）：Steam 根自身 + `steamapps/libraryfolders.vdf` 中列出的路径。解析用 `keepsake_saves::engine::vdf::Vdf::parse`：
  - 现代格式：`libraryfolders -> "<n>" -> "path"`；
  - 旧格式：`LibraryFolders -> "<n>" = "<path>"`（键为数字）。
  - 重复路径去重，保留顺序。
- 已安装游戏：扫描每个库根的 `steamapps/appmanifest_*.acf`，用 `Vdf` 解析，取 `AppState.appid`、`AppState.name`、`AppState.installdir`（键名大小写不敏感）。
  - 过滤：`name` 为空；或 `name` 匹配（不区分大小写前缀）`Proton`、`Steam Linux Runtime`、`Steamworks Common Redistributables`；或 `installdir` 为空。
  - 同一 `appid` 出现在多个库时保留首个。
  - 生成 `SteamGame { app_id, name, install_dir, library_root }`，其中 `install_dir = <library_root>/steamapps/common/<installdir>`。
- `steam_data(app_id)`（`SavesHost`）：
  - `install`：找到对应 `appmanifest_<app_id>.acf` 时填其安装目录；否则 `None`。
  - `userdata`：Steam 根的 `userdata` 目录（若不存在则 `None`）。
  - `library_roots`：§4.3 库根列表（字符串路径）。

### 4.4 `library.rs`（游戏列表与手动游戏）

- Steam 游戏转为引擎 `SavesGame`：`runner = "steam"`，`app_name = app_id`，`title = name`，`steam_app_id = Some(app_id)`。
- 手动游戏（`games.json` 中的 `ManualGame` 记录）：
  ```rust
  struct ManualGame {
      app_name: String,          // 创建时生成，之后不变
      title: String,
      install_path: Option<String>,
      executable: Option<String>,
      platform: Option<String>,  // "windows" | "linux" | None
      wine_prefix: Option<String>,
      discovered: bool,          // 由自动发现写入；编辑后转为普通手动游戏
  }
  ```
  - `app_name` 生成规则：取标题经 `manifest::sanitize_component(title, "game")` 后的小写 ASCII 片段（无 ASCII 字母数字时用 `"game"`），加 6 位随机十六进制后缀，确保与现有手动游戏及 `manual-` 前缀不冲突；`app_name` 形如 `manual-<slug>-<hex>`。
  - 转为 `SavesGame`：`runner = "manual"`，`app_name` 如上，`title`，`steam_app_id = None`。
  - `games.json` 缺失 → 空列表；非法 JSON → 返回错误，不覆盖。
- `list_games(host) -> Vec<SavesGame>`：先调用 `discover::refresh_library_games` 把扫描结果合并进手动列表，再返回 Steam 游戏（按 `title` 不区分大小写排序）在前、手动游戏（按标题排序）在后。
- 增删改手动游戏：写 `games.json` 原子落盘；删除手动游戏只删库条目，不删除其备份与设置中的 `game_paths`/`learned`（界面删除确认里说明）。

### 4.5 `host.rs`（`SavesHost` 实现）

| 方法 | 行为 |
| --- | --- |
| `home` | `HostEnv.home` |
| `exists` | `Path::new(path).exists()` |
| `data_root` | `HostEnv.data_root` |
| `load_saves_settings` | `settings::load()` |
| `local_meta` | 当 `app_name` 为纯数字且能探测到对应 Steam 安装目录时返回 `LocalMetaInfo { steam_app_id: Some(app_name), .. }`，否则默认空值 |
| `sideload` | 仅在 `game.runner == "manual"` 时查 `games.json` 对应记录（含自动发现条目），填 `install_path`/`executable`/`platform`/`folder_name = install_path 的末段` |
| `legendary_install_path` | `runner == "legendary"` 时读 Legendary `installed.json` 的 `install_path`（§4.8） |
| `epic_save_path` | 读 Legendary `installed.json` 的 `save_path`（§4.8） |
| `game_config_save_locations` | 读 Heroic `GamesConfig/<app>.json` 的 `savesPath` 与 `gogSaves[].location`（§4.8） |
| `steam_data` | §4.3 |
| `configured_wine_prefix` | 仅手动游戏：返回 `wine_prefix` 非空值 |
| `shared_wine_prefixes` | `~/.wine` + 被 2 个及以上手动游戏配置为 `wine_prefix` 的归一化路径（去重） |
| `record_saves_backup` / `record_learned_saves` / `import_learned_saves` / `cleanup_learned_noise` | §4.2 |
| `registry_backend` | `#[cfg(not(windows))]`：`roots::game_roots(self, game).prefix` 存在则 `Some(Arc::new(WineRegistry::new(prefix)))`，否则 `None`；`#[cfg(windows)]`：`Some(Arc::new(WindowsRegistry::new()))`（真实 HKCU/HKLM，§4.8） |
| `save_manifest` | 读 `manifest::cached()`（§4.6），无缓存返回 `None` |

### 4.6 `manifest.rs`

- `ManifestStore::new(<data_root>/manifest)`。
- 进程内缓存：以 `manifest.yaml` 与 `manifest.meta.json` 的 `(len, mtime)` 为签名，签名变化才重新 `store.load_cached()`；缓存返回 `Arc<Manifest>`。
- `status() -> ManifestStatus { cached: bool, fetched_at: Option<DateTime<Utc>>, url: String }`：从 `manifest.meta.json` 读展示信息（解析失败视为无缓存元数据，不报错打断界面）。
- `refresh(force: bool)`（阻塞，由 UI 工作线程调用）：`store.sync(&HttpManifestFetcher, Utc::now(), &RefreshPolicy { force, ..Default::default() })`，成功后清进程缓存并返回 `Outcome { source: SyncSource, entries: usize }`。
  - `sync` 在下载失败但存在有效缓存时返回 `Ok(CachedFallback)`，具体网络错误只写日志（引擎日志 `log::warn!`）；宿主把 `CachedFallback` 作为警告结果返回，UI 提示「刷新失败，继续使用旧缓存（详情见日志）」。
  - 无缓存且下载失败时 `sync` 返回 `Err`，宿主原样返回错误。
  - `Updated` / `NotModified` / `FreshCache` 作为成功结果返回。
- 应用启动时由 UI 在工作线程调用 `refresh(false)`（未过期则零网络请求）；设置页「立即刷新」调用 `refresh(true)`。

### 4.7 游戏详情辅助数据

供 UI 展示的辅助函数（宿主提供，避免 UI 直接拼引擎调用）：

- `scan_preview(host, game) -> Vec<ScannedFile>`：`cfg = load_saves_settings()`、`roots = game_roots(host, game)`，调用 `scan::scan_game(host, game, &roots, &cfg)`。
- `roots_summary(host, game) -> GameRootsSummary { install, prefix, userdata, windows_game, dedicated_prefix }`：来自 `roots::game_roots`。
- `backup_root_path(host) -> PathBuf`：`roots::backup_root(&host.data_root(), &cfg, &host.home())`。
- `undo_root(host) -> PathBuf`：`data_root/restore-undo`。
- `steam_game_running(app_id) -> bool`：Steam 游戏是否正在运行。非 Windows：扫描 `/proc/*/cmdline` 是否含参数 `AppId=<app_id>`；Windows：首版恒返回 `false`（界面标注「未检测」不适用，仅作提醒）。用于恢复预览/执行前的运行中警告。

### 4.8 自动发现、Epic 元数据、启动与注册表（2027-01-02 更新）

- `discover.rs`：`libraries.json` 保存用户配置的游戏库目录；`refresh_library_games` 扫描目录（含 `drive_c` 的 Wine 前缀）、Wine 前缀注册表与 Windows 系统 Uninstall 键，用 manifest 标题匹配，合并为 `discovered: true` 的手动条目；目录消失的自动发现条目被移除，用户编辑后转为普通手动游戏。`KeepsakeHost::list_games` 每次先刷新自动发现结果。
- `legendary.rs`：只读读取 Legendary `installed.json`（`install_path` / `save_path`）与 Heroic `GamesConfig/<app>.json`（`savesPath` / `gogSaves[].location`）。配置目录查找顺序：`LEGENDARY_CONFIG_PATH` 优先，否则 `<config_home>/legendary`、Heroic `legendaryConfig/legendary`，Windows 再加 `~/.config/legendary`；Heroic 目录含 Unix Flatpak `.var/app/com.heroicgameslauncher.hgl/config/heroic`。当前游戏列表只列 Steam、自动发现与手动条目，尚未列出 Legendary `installed.json` 中的游戏；上述元数据在 `app_name` 匹配的条目上生效。
- `launch.rs`：支持 Steam（`steam://rungameid/...`，Windows 走 `steam.exe -applaunch`）与手动/自动发现游戏（可执行文件、Windows 游戏经 `wine` 并按需设置 `WINEPREFIX`）；`LaunchedGame` 轮询进程判断是否仍在运行。
- `windows_registry.rs`（`#[cfg(windows)]`）：通过 `windows-sys` 调用 Win32 注册表 API 实现 `RegistryBackend` 的读写与子树删除（`HKCU`/`HKLM`）。

## 5. 应用层（`keepsake`，eframe）

### 5.1 启动与窗口

- `eframe::run_native`，窗口标题「Keepsake 存档备份」，初始尺寸 1100×720，最小 820×560。
- 日志：`env_logger`，默认 `info` 级。
- 数据目录解析失败或设置/游戏文件损坏：应用仍启动，顶部显示红色错误横幅与文件路径（不自动覆盖文件）。

### 5.2 工作线程模型

- 所有引擎/IO 调用放入 `std::thread::spawn`，结果经 `std::sync::mpsc::channel<UiMessage>` 回传；`update()` 里 `try_recv()` 消费并 `ctx.request_repaint()`（线程完成时调用保存的 `egui::Context` 触发重绘）。
- 消息类型覆盖：游戏列表刷新完成、备份列表加载完成、扫描预览完成、备份完成（`SavesBackupResult`）、恢复预览完成（`RestorePlan`）、恢复执行完成（`RestoreOutcome`）、撤销完成、管理操作完成（重命名/锁定/删除）、manifest 刷新完成、手动游戏保存完成、游戏会话事件（启动失败/运行中/退出/周期备份/会话完成）。
- 任务运行期间：界面显示进度文字（如「正在备份…」），备份/恢复/撤销/删除按钮禁用，防止与引擎进程级 `InFlight` 锁冲突；其他页签仍可切换。
- 同一时刻只允许一个写操作（备份/恢复/撤销/删除/锁定/重命名/手动游戏保存）在途；只读任务（列表、扫描预览、manifest 刷新）可与写操作并行，但写操作完成后触发对应只读刷新。
- manifest 刷新成功（`BgMsg::ManifestDone`）后触发游戏列表重扫，使自动发现条目按新 manifest 标题重新匹配；列表加载中收到的新刷新请求排队，待当前加载结束后再执行，避免重复并发扫描。
- 启动游戏由 `session.rs` 后台线程完成：先做 pre-play 快照并启动存档目录监控（`realtime_learning` 开启时）与周期备份（配置了间隔时），再启动进程并轮询运行状态；退出后学习存档位置并调用 `backup_after_play`。

### 5.3 「游戏」页布局

- 顶部栏：Tab「游戏」/「设置」；右侧 manifest 状态简标（`清单已缓存` / `清单未下载` / `刷新中…`）。
- 左栏（宽约 260px）：
  - 搜索框（按标题/AppID 过滤，不区分大小写）。
  - 游戏列表项：标题、来源标签（`Steam` / `手动` / `目录`，自动发现条目显示「目录」）、上次备份时间（来自 `settings.last_backups[game_key]`，缺失显示「—」）。
- 右栏（选中游戏）：
  - 标题 + `runner:app_name` 副本 + 安装目录 / Wine 前缀 / userdata 路径（存在才显示，选用可复制文本）。
  - 操作按钮：「启动游戏」（运行中显示已运行时间，退出后显示整理提示）、「立即备份」、「刷新」；「游戏退出后自动备份」开关（`auto_backup_override`）。
  - 「检测到的存档」折叠区：显示 `scan_preview` 的 `(root, rel, source)` 列表；空列表显示「未检测到存档文件，可添加自定义存档位置或刷新清单」。
  - 「已学习存档位置」折叠区：显示 `settings.learned` 条目与已验证/待累计状态。
  - 「自定义存档位置」编辑：列出当前 `settings.game_paths[key].paths`（根类型下拉：`prefix` `install` `userdata` `home` `absolute`，加子路径/绝对路径文本框）；支持添加与删除单项，保存后写 `settings.game_paths`（空列表清除该键，保留该游戏的 `registry` 配置）。
    - 保存前校验：非 `absolute` 根类型的子路径必须非空（引擎允许空子路径，但会扫描整个根目录，界面不允许）；`absolute` 路径必须非空且为绝对路径或以 `~/` 开头；校验失败不保存并提示原因。
  - 「备份列表」：每行显示时间、模式中文标签（`auto`→自动、`periodic`→周期、`manual`→手动、`pre-restore`→恢复前、`legacy`→旧格式）、文件数、大小（人类可读）、备注、锁定标记、只读标记（`BackupEntry.read_only()` 为真时显示「只读」且禁用编辑/删除按钮）。
    - 行操作按钮：恢复、重命名、锁定/解锁、删除。
    - 备份列表加载时机：选中游戏或写操作完成后。
  - 「撤销上次恢复」：`undo::latest(undo_root, app_name)` 存在时显示按钮与记录时间；点击确认后在工作线程调用 `undo::undo(record)`，成功刷新该游戏备份列表（恢复会自动先做 pre-restore 备份，需刷新）。

### 5.4 备份流程

- 点击「立即备份」：工作线程调用 `backup_for_game(host, &game, BackupReason::Manual)`。
- 结果展示：
  - `error` 非空：红色错误条，内容原文。
  - `skipped_reason` 非空：映射中文提示（`disabled`→「备份已关闭」、`already-running`→「另一个备份/恢复正在进行」、`no-saves`→「未找到可备份的存档」、`unchanged`→「存档未变化」、其他原样显示）。
  - `warnings` 非空（部分文件失败）：「已备份 N 个文件，但 M 个文件失败」+ 失败明细列表（避免误报全成功）。
  - 成功：绿色提示「已备份 N 个文件，共 X」。

### 5.5 恢复流程

1. 点击某备份「恢复」→ 工作线程 `plan_restore(host, &game, &entry)`。
2. 预览对话框：
   - 顶部显示备份时间与模式；若 `plan.target.missing_prefix()` 为真，黄色警告「未找到该游戏的 Wine/Proton 前缀，Wine 内路径可能无法恢复」；Steam 游戏若 `steam_game_running(app_id)` 为真，黄色警告「检测到游戏正在运行，恢复可能被游戏覆盖，建议先关闭游戏」（非 Windows 实检；Windows 首版不检测）。
   - 文件表格：勾选框（`PlannedFile.selected`，默认全选）、目标路径（`target`）、状态（`New`→新增、`Replaced`→覆盖、`Unchanged`→未变化）、大小；勾选修改仅影响本次执行的 `plan`（按勾选重新筛选后传给引擎前保持 `RestorePlan` 结构，只改 `selected` 字段）。
   - 注册表区（若有 `plan.registry`）：显示键路径、状态与勾选框（与文件同样可取消勾选）。
   - 未映射项区（`plan.unresolved`，`(显示路径, 原因)`）：单独列出，不可恢复。宿主 `registry_backend` 返回 `None`（非 Windows 且前缀不存在）或前缀缺失时，引擎会把注册表条目标记为未映射放入此区（原因原文由引擎给出），界面在此区展示并注明涉及注册表，不做假恢复。
   - 统计：覆盖 N 个、新增 M 个、未变化 K 个。
   - 按钮：「取消」「确认恢复」（无任何选中项时禁用）。
3. 确认 → 工作线程 `apply_restore(&plan, &undo_root, &game.app_name, Some(&pre_restore_dir))`，其中 `pre_restore_dir = backup_root/game_folder(title, app_name)`（由 `backup_root_path` 与 `manifest::game_folder` 计算；引擎内部按需创建目录，若没有需要覆盖的文件则不生成 pre-restore 备份）。
4. 结果对话框/提示条：写入 N 个文件、未变化 K 个、失败明细（逐条路径+错误）；显示 `pre_restore` 备份路径（若有）；关闭后刷新备份列表与撤销区。
5. `RestoreError::Busy` → 「另一个操作正在进行」；`NoFiles` → 「没有选中任何要恢复的文件」；`Message(s)` → 原文显示。

### 5.6 「设置」页

- 数据目录只读展示（可复制文本）。
- 「备份」分组：
  - 备份目录（文本框，空=默认 `<data>/saves`；下方显示当前生效绝对路径）。
  - 备份开关（`mode`: `auto`=开启（自动备份）/ `manual`=开启（手动备份）/ `off`=关闭）。
  - 运行中定时备份间隔（分钟，空或 0=关闭，`interval_minutes`）。
  - 实时监控存档目录（`realtime_learning`，用于会话学习）；仅失败时提示（`notify_only_on_failure`）。
  - 每游戏保留份数（数字输入，0=不限）。
  - 每游戏总大小上限（MB 输入，0=不限；存取换算 `max_backup_bytes`）。
  - 压缩备份（勾选框，`compress_backups`）。
  - 额外只读恢复目录（列表增删，`restore_paths`；提示这些目录中的备份只能读取/恢复）。
  - 游戏库目录（列表增删，写 `libraries.json`，用于自动发现；目录必须存在，`~` 会展开）。
  - 保存按钮：写 `settings.json` 与 `libraries.json` 原子落盘；文本框校验失败（非数字）时不保存并提示。
- 「清单」分组：
  - 来源 URL（`MANIFEST_URL`）只读展示；状态：是否已缓存、`fetched_at` 本地时间（无则「未下载」）。
  - 「立即刷新」按钮：工作线程 `refresh(true)`，期间禁用；结果提示 `Updated`→「已更新」、`NotModified`→「已是最新」、`FreshCache`→「缓存仍在有效期内」、`CachedFallback`→「刷新失败，继续使用旧缓存」（附原因）。
- 「手动游戏」分组：
  - 列表（标题、安装目录、平台、前缀、自动发现标记），支持添加、编辑、删除（删除前确认，说明保留备份与设置）；自动发现条目编辑后转为普通手动游戏。
  - 表单字段：名称（必填）、安装目录（可选）、可执行文件（可选）、平台（`未指定` / `Windows` / `Linux`）、Wine 前缀（可选，保留 `~` 写法原样存储）。
  - 校验：名称非空；保存后刷新游戏列表并保留当前选中（若被删则清空选中）。

### 5.7 中文字体加载

- 不打包字体文件，也不在应用内手动加载字体：使用 eframe/egui（0.37+ 默认启用）的系统字体回退渲染中文界面。
- 不向仓库添加任何字体文件，不新增第三方署名。

### 5.8 错误处理与文案

- 所有文案放 `crates/app/src/ui/strings.rs`（中文常量/函数），不在 UI 逻辑里散落字符串。
- 错误展示统一组件：可折叠详情（首行摘要 + 原文）。设置损坏、manifest 失败、备份 warning、恢复失败列表都不吞。
- 时间显示：把 ISO 时间按本地时区格式化为 `YYYY-MM-DD HH:MM`（解析失败则原文显示）。
- 大小显示：`B/KiB/MiB/GiB` 一位小数进位。

### 5.9 启动加载动画

- 应用启动时先显示约 2.2 秒的 CRT 开机画面（`ui/boot.rs`，参考 GMK Symbiote 包装上的紫色 CRT 终端，沿用 plum/rose 配色）：显示器外壳 + 红电源 LED、屏幕通电纵向展开、终端头部（`AIRLOCK [OK]` / `PURGE <-` / `SYNC V1.4`）、中间警告框（`WARNING ! / UPLINK COMPROMISED / CHECK MEMORY`，1.5 秒后转为 `UPLINK SECURE / VAULT READY`）、逐行启动日志、底部 `S:\>_ Uplink established` 提示与进度条、`SYS INIT/READY`、扫描线与屏幕辉光。
- 计时逻辑抽成纯函数 `frame_at(elapsed, skip)`（电源展开、内容淡入、日志行数、警告阶段、进度、淡出、是否结束），单测覆盖边界与单调性。
- 0.2 秒后点击或按任意键跳过；结束后回到正常界面（后台游戏列表与 manifest 刷新在启动动画期间已并行进行）。

## 6. 依赖

workspace 依赖（都需与 workspace `rust-version = 1.95.0` 兼容）：

- `eframe = "0.38"`、`egui = "0.38"`
- `dirs = "7"`、`env_logger = "0.11"`
- `windows-sys = "0.61"`（Windows 注册表与文件系统测试）
- 引擎依赖：`anyhow`、`chrono`、`flate2`、`indexmap`、`log`、`notify`、`serde`、`serde_json`、`serde-saphyr`、`sha2`、`ureq`、`zip`

`crates/saves` 依赖：`anyhow`、`chrono`、`flate2`、`indexmap`、`log`、`notify`、`serde`、`serde_json`、`serde-saphyr`、`sha2`、`ureq`、`zip`；dev 依赖 `tempfile`。
`crates/host` 依赖：`keepsake-saves`、`anyhow`、`chrono`（serde）、`dirs`、`log`、`serde`、`serde_json`；Windows 依赖 `windows-sys`（`Win32_System_Registry`、`Win32_Foundation`）；dev 依赖 `sha2`、`tempfile`。
`crates/app` 依赖：`keepsake-host`、`keepsake-saves`、`eframe`、`egui`、`env_logger`、`log`、`anyhow`。

不新增字体、图标、图片等第三方文件；如实施中加入任何此类文件，必须登记到 `THIRD-PARTY-NOTICES.md` 并在 `licenses/` 附许可全文。

## 7. 测试与验证

### 7.1 `keepsake-host` 单元测试（`tempfile` 临时目录，不碰真实用户目录）

1. 数据目录解析：`KEEPSAKE_DATA_DIR` 优先；默认回落到 `dirs`（用注入 `HostEnv` 测）。
2. 设置：缺失→默认且 `mode == "manual"`；非法 JSON→错误且不覆盖；未知顶层键与 `game_paths` 内未知键往返保留；`record_saves_backup` 成功/失败字段语义；`record_learned_saves` 会话累加、噪音过滤、父路径去重；`import_learned_saves` 置 `verified`；`cleanup_learned_noise` 删除计数与无变化不写盘。
3. Steam：`libraryfolders.vdf` 新旧两种格式、重复库去重；`appmanifest_*.acf` 解析与过滤（Proton / Steam Linux Runtime / 空名）；多库同 appid 保留首个；`steam_data` 返回 install/userdata/library_roots。
4. 手动游戏：CRUD、`app_name` 唯一且稳定、重命名不改 `app_name`；`sideload`/`configured_wine_prefix`/`shared_wine_prefixes`（单用 vs 共用前缀）。
5. `SavesHost::registry_backend`：非 Windows 下前缀存在→`Some`，否则 `None`；Windows 恒返回 `WindowsRegistry`（真实注册表 API 由在线 Windows CI 覆盖）；`save_manifest` 随缓存文件变化刷新。
6. manifest：`refresh` 用假 `ManifestFetcher`（实现 `ManifestFetcher` 的测试替身）走 `ManifestStore::sync`——首次写入、304、失败回退与 `status()` 字段；UI 侧 `refresh` 映射各 `SyncSource` 的状态（宿主提供映射函数并测）。
7. 游戏列表排序与搜索辅助函数。
8. 自动发现：游戏库目录与 Wine 前缀扫描、Uninstall 注册表条目过滤、manifest 标题匹配与版本/版次变体、已有游戏去重、用户编辑接管、目录删除后清理、manifest 刷新后标题重匹配。
9. Epic/Legendary 元数据：`LEGENDARY_CONFIG_PATH` 优先级、Heroic/Flatpak 目录、`installed.json` 字段与 `GamesConfig` 存档路径读取。
10. 启动规格：Steam AppID 校验、手动游戏相对可执行文件解析、Windows 游戏 wine 启动与 `WINEPREFIX`。

### 7.2 `keepsake` 应用测试

- 纯函数：大小格式化、ISO→本地时间格式化、`skipped_reason` 中文映射、`SyncSource` 映射、自定义路径校验、启动动画计时（`boot::frame_at`）。
- 解析/渲染逻辑抽成纯函数，不在测试里起窗口；UI 主流程做本机实跑冒烟（见 §7.4）。

### 7.3 CI

- 现有 `.github/workflows/ci.yml` 命令覆盖新 crate（`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --lib --bins --tests --no-fail-fast`），Linux + Windows 都跑。
- 首次推送到 CI 后核实 Linux runner 上 eframe 链接是否缺系统库；若缺，在 workflow 的 Linux job 增加 `apt-get install -y` 对应库（按实际报错补，不提前盲加）。

### 7.4 本机验证（Linux/NixOS）

- 使用临时数据目录 `KEEPSAKE_DATA_DIR=/tmp/opencode/keepsake-data` 与构造的假 Steam 目录（`STEAM_DIR=/tmp/opencode/fake-steam` 含 `libraryfolders.vdf` 与 `appmanifest_*.acf`）实跑：启动应用、游戏列表出现、扫描预览、备份、恢复预览、恢复、撤销、删除、设置保存、manifest 刷新（真网络或离线报错路径）。
- 构建产物只落 `/tmp/opencode/target`（`CARGO_TARGET_DIR`）与 `/tmp/opencode/cargo`（`CARGO_HOME`），不写入仓库目录与 home。

## 8. 实施顺序（供后续计划拆分）

1. workspace 与 `crates/host` 骨架：`HostEnv`、路径、设置存储 + 测试。
2. Steam 探测、游戏列表、手动游戏 CRUD + 测试。
3. `SavesHost` 实现、manifest 缓存/刷新、注册表后端选择 + 测试。
4. `crates/app` 骨架：eframe 窗口、字体、后台任务与消息循环、Tab 框架。
5. 游戏页（列表、详情、扫描预览、备份/恢复/撤销/管理） + 文案。
6. 设置页（备份设置、manifest 状态与刷新、手动游戏管理）。
7. 本机实跑冒烟与 CI 验证（Linux/Windows），按报错补 workflow 系统依赖。

## 9. 风险与明确取舍

- **eframe 在 Linux CI runner 的链接依赖**：首次 CI 验证，缺库则按报错在 workflow 安装。
- **Windows 注册表后端**：`windows_registry.rs` 只通过在线 Windows CI 编译与单测验证，未在真实 Windows 用户环境实跑；涉及注册表键的备份/恢复会直接读写 HKCU/HKLM。
- **中文字体依赖系统**：找不到时降级显示并提示，不打包字体。
- **`.acf` 非游戏过滤是启发式**：按名称前缀过滤，可能残留个别工具条目或误滤；用户可按标题判断，不影响已有备份。
- **备份列表中的旧格式条目**：只读展示，不支持重命名/删除/锁定，界面明确标注只读。
