//! Launching installed games and checking whether their process is running.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use keepsake_saves::engine::backup::SavesGame;
use keepsake_saves::engine::roots;

use crate::detail;
use crate::discover;
use crate::library;
use crate::steam;
use crate::KeepsakeHost;

/// How a game is started from the desktop app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub current_dir: Option<PathBuf>,
    pub envs: Vec<(String, String)>,
}

/// A game process started by the app, tracked until it exits.
pub struct LaunchedGame {
    child: Option<Child>,
    target: ProcessTarget,
    track_child: bool,
}

#[derive(Debug, Clone)]
enum ProcessTarget {
    Steam { app_id: String, executable: Option<PathBuf> },
    Executable(PathBuf),
}

struct ResolvedLaunch {
    spec: LaunchSpec,
    target: ProcessTarget,
    track_child: bool,
}

impl LaunchedGame {
    /// Whether the launched game is still running. Reaps our direct child
    /// when it exits.
    pub fn is_running(&mut self) -> bool {
        let child_alive = self.child_alive();
        match &self.target {
            ProcessTarget::Steam { app_id, executable } => {
                if detail::steam_game_running(app_id) {
                    return true;
                }
                executable.as_deref().is_some_and(process_running)
            }
            ProcessTarget::Executable(exe) => {
                if self.track_child && child_alive {
                    return true;
                }
                process_running(exe)
            }
        }
    }

    fn child_alive(&mut self) -> bool {
        let exited = match self.child.as_mut() {
            Some(child) => !matches!(child.try_wait(), Ok(None)),
            None => return false,
        };
        if exited {
            self.child = None;
        }
        self.child.is_some()
    }
}

fn steam_app_id(game: &SavesGame) -> Option<String> {
    game.steam_app_id
        .clone()
        .or_else(|| (game.runner == "steam").then(|| game.app_name.clone()))
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|dir| dir.join(name)).find(|path| path.is_file())
}

fn steam_executable(host: &KeepsakeHost, app_id: &str) -> Option<PathBuf> {
    let install = steam::steam_data(host.env(), app_id).install?;
    let dir = PathBuf::from(install);
    let folder_name = dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    discover::find_executable(&dir, &folder_name).map(|(path, _)| path)
}

fn steam_launch_spec(host: &KeepsakeHost, app_id: &str) -> Result<LaunchSpec, String> {
    let url = format!("steam://rungameid/{app_id}");
    if cfg!(windows) {
        if let Some(root) = steam::steam_root(host.env()) {
            let exe = root.join("steam.exe");
            if exe.is_file() {
                return Ok(LaunchSpec {
                    program: exe,
                    args: vec!["-applaunch".to_string(), app_id.to_string()],
                    current_dir: None,
                    envs: Vec::new(),
                });
            }
        }
        return Ok(LaunchSpec {
            program: PathBuf::from("cmd"),
            args: vec!["/C".to_string(), "start".to_string(), String::new(), url],
            current_dir: None,
            envs: Vec::new(),
        });
    }
    if let Some(root) = steam::steam_root(host.env()) {
        for name in ["steam.sh", "steam"] {
            let candidate = root.join(name);
            if candidate.is_file() {
                return Ok(LaunchSpec { program: candidate, args: vec![url], current_dir: None, envs: Vec::new() });
            }
        }
    }
    if let Some(steam_bin) = find_in_path("steam") {
        return Ok(LaunchSpec { program: steam_bin, args: vec![url], current_dir: None, envs: Vec::new() });
    }
    if let Some(open) = find_in_path("xdg-open") {
        return Ok(LaunchSpec { program: open, args: vec![url], current_dir: None, envs: Vec::new() });
    }
    Err("未找到 Steam 启动器（steam / xdg-open）".to_string())
}

fn manual_launch_spec(host: &KeepsakeHost, game: &SavesGame) -> Result<(LaunchSpec, PathBuf), String> {
    let manual = library::find_manual(host.env(), &game.app_name)
        .map_err(|error| format!("{error:#}"))?
        .ok_or_else(|| "未找到该手动游戏的记录".to_string())?;
    let home = host.env().home.to_string_lossy().into_owned();
    let install = manual
        .install_path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| roots::expand_home(value, &home).unwrap_or_else(|| value.to_string()))
        .map(PathBuf::from)
        .filter(|path| path.is_dir());
    let mut executable: Option<PathBuf> = None;
    if let Some(raw) = manual.executable.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        let expanded = roots::expand_home(raw, &home).unwrap_or_else(|| raw.to_string());
        let candidate = PathBuf::from(&expanded);
        if candidate.is_file() {
            executable = Some(candidate);
        } else if candidate.is_relative() {
            if let Some(dir) = &install {
                let joined = dir.join(&candidate);
                if joined.is_file() {
                    executable = Some(joined);
                }
            }
        }
        if executable.is_none() {
            return Err(format!("未找到可执行文件：{raw}"));
        }
    } else if let Some(dir) = &install {
        let folder_name = dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some((found, _)) = discover::find_executable(dir, &folder_name) {
            executable = Some(found);
        }
    }
    let exe = executable.ok_or_else(|| "未找到可执行文件，请填写可执行文件或安装目录".to_string())?;
    let windows_game = manual.platform.as_deref().is_some_and(|platform| platform.eq_ignore_ascii_case("windows"))
        || exe.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    let current_dir = install.or_else(|| exe.parent().map(Path::to_path_buf));
    if cfg!(windows) {
        return Ok((LaunchSpec { program: exe.clone(), args: Vec::new(), current_dir, envs: Vec::new() }, exe));
    }
    if windows_game {
        let wine =
            find_in_path("wine").or_else(|| find_in_path("wine64")).ok_or_else(|| "未找到 wine 命令，无法启动 Windows 游戏".to_string())?;
        let mut envs = Vec::new();
        if let Some(prefix) = manual.wine_prefix.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
            let expanded = roots::expand_home(prefix, &home).unwrap_or_else(|| prefix.to_string());
            envs.push(("WINEPREFIX".to_string(), expanded));
        }
        return Ok((LaunchSpec { program: wine, args: vec![exe.to_string_lossy().into_owned()], current_dir, envs }, exe));
    }
    Ok((LaunchSpec { program: exe.clone(), args: Vec::new(), current_dir, envs: Vec::new() }, exe))
}

fn resolve_launch(host: &KeepsakeHost, game: &SavesGame) -> Result<ResolvedLaunch, String> {
    if game.runner == "steam" {
        let app_id = steam_app_id(game).ok_or_else(|| "缺少有效的 Steam AppID".to_string())?;
        let spec = steam_launch_spec(host, &app_id)?;
        let executable = steam_executable(host, &app_id);
        return Ok(ResolvedLaunch { spec, target: ProcessTarget::Steam { app_id, executable }, track_child: false });
    }
    let (spec, exe) = manual_launch_spec(host, game)?;
    Ok(ResolvedLaunch { spec, target: ProcessTarget::Executable(exe), track_child: true })
}

/// How `game` would be launched, if it has an executable or Steam id.
pub fn launch_spec(host: &KeepsakeHost, game: &SavesGame) -> Result<LaunchSpec, String> {
    resolve_launch(host, game).map(|resolved| resolved.spec)
}

/// Starts `game` in the background and returns a handle to track its process.
pub fn launch(host: &KeepsakeHost, game: &SavesGame) -> Result<LaunchedGame, String> {
    let resolved = resolve_launch(host, game)?;
    let spec = &resolved.spec;
    let mut command = Command::new(&spec.program);
    command.args(&spec.args);
    if let Some(dir) = &spec.current_dir {
        if dir.is_dir() {
            command.current_dir(dir);
        }
    }
    command.envs(spec.envs.iter().map(|(key, value)| (key.as_str(), value.as_str())));
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let program = spec.program.display();
    let child = command.spawn().map_err(|error| format!("无法启动 {program}：{error}"))?;
    Ok(LaunchedGame { child: Some(child), target: resolved.target, track_child: resolved.track_child })
}

#[cfg(target_os = "linux")]
fn process_running(exe: &Path) -> bool {
    let own_pid = std::process::id();
    let wanted_path = exe.to_string_lossy();
    let wanted_name = exe.file_name().and_then(|name| name.to_str()).unwrap_or("");
    let canonical = std::fs::canonicalize(exe).ok();
    let Ok(entries) = std::fs::read_dir("/proc") else { return false };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = name.parse::<u32>() else { continue };
        if pid == own_pid {
            continue;
        }
        let proc_dir = entry.path();
        if canonical.as_ref().is_some_and(|canonical| std::fs::read_link(proc_dir.join("exe")).is_ok_and(|actual| actual == *canonical)) {
            return true;
        }
        let Ok(cmdline) = std::fs::read(proc_dir.join("cmdline")) else { continue };
        for arg in cmdline.split(|byte| *byte == 0) {
            if arg.is_empty() {
                continue;
            }
            let text = String::from_utf8_lossy(arg);
            if text.as_ref() == wanted_path.as_ref() {
                return true;
            }
            if !wanted_name.is_empty() {
                let base = text.rsplit(['/', '\\']).next().unwrap_or(text.as_ref());
                if base.eq_ignore_ascii_case(wanted_name) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(windows)]
fn process_running(exe: &Path) -> bool {
    let Some(name) = exe.file_name().and_then(|name| name.to_str()) else { return false };
    let mut command = Command::new("tasklist");
    let filter = format!("IMAGENAME eq {name}");
    command.args(["/FI", filter.as_str(), "/FO", "CSV", "/NH"]);
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
    let Ok(output) = command.output() else { return false };
    let text = String::from_utf8_lossy(&output.stdout);
    let lower = name.to_lowercase();
    let needle = format!("\"{lower}\"");
    text.to_lowercase().contains(&needle)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn process_running(_exe: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{add_manual, ManualGame};
    use crate::paths::HostEnv;

    fn host_with_home() -> (tempfile::TempDir, KeepsakeHost) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let env = HostEnv::new(dir.path().join("data"), home, None);
        (dir, KeepsakeHost::new(env))
    }

    #[test]
    fn manual_game_without_record_or_executable_cannot_launch() {
        let (_dir, host) = host_with_home();
        let game = SavesGame { app_name: "missing".into(), title: "Missing".into(), runner: "manual".into(), steam_app_id: None };
        assert!(launch_spec(&host, &game).is_err());

        let saved = add_manual(
            host.env(),
            ManualGame { title: "No Exe".into(), install_path: Some("/no/such/folder".into()), ..Default::default() },
        )
        .unwrap();
        let game = library::manual_to_saves(&saved);
        assert!(launch_spec(&host, &game).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn manual_linux_game_resolves_relative_executable() {
        use std::os::unix::fs::PermissionsExt;

        let (dir, host) = host_with_home();
        let install = dir.path().join("games").join("Demo");
        std::fs::create_dir_all(&install).unwrap();
        let exe = install.join("demo.sh");
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();
        let mut permissions = std::fs::metadata(&exe).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&exe, permissions).unwrap();

        let saved = add_manual(
            host.env(),
            ManualGame {
                title: "Demo".into(),
                install_path: Some(install.to_string_lossy().into_owned()),
                executable: Some("demo.sh".into()),
                platform: Some("linux".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let game = library::manual_to_saves(&saved);
        let spec = launch_spec(&host, &game).unwrap();
        assert_eq!(spec.program, exe);
        assert_eq!(spec.current_dir.as_deref(), Some(install.as_path()));
        assert!(spec.args.is_empty());
    }

    #[test]
    fn steam_game_requires_a_numeric_app_id() {
        let (_dir, host) = host_with_home();
        let bad = SavesGame { app_name: "abc".into(), title: "Bad".into(), runner: "steam".into(), steam_app_id: Some("abc".into()) };
        assert!(launch_spec(&host, &bad).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn steam_launch_prefers_the_installed_steam_script() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let steam = dir.path().join("steam");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        let script = steam.join("steam.sh");
        std::fs::write(&script, b"#!/bin/sh\n").unwrap();
        let host = KeepsakeHost::new(HostEnv::new(dir.path().join("data"), home, Some(steam)));
        let game =
            SavesGame { app_name: "440".into(), title: "Team Fortress 2".into(), runner: "steam".into(), steam_app_id: Some("440".into()) };
        let spec = launch_spec(&host, &game).unwrap();
        assert_eq!(spec.program, script);
        assert_eq!(spec.args, vec!["steam://rungameid/440".to_string()]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_unknown_executable_is_not_running() {
        assert!(!process_running(Path::new("/nonexistent/keepsake-test-executable")));
    }
}
