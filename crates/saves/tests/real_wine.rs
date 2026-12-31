//! Manual compatibility check against a real Wine installation.
//!
//! Set `KEEPSAKE_WINE_BIN` to the `wine` binary (or have `wine` on `PATH`):
//! `cargo test -p keepsake-saves --features manual-tests --test real_wine -- --nocapture`

#![cfg(not(windows))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use keepsake_saves::engine::registry::{RegistryBackend, RegistryData, RegistryHive, RegistryKey, RegistryValue, WineRegistry};
use keepsake_saves::engine::wine;

fn wine_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("KEEPSAKE_WINE_BIN").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join("wine")).find(|candidate| candidate.is_file())
}

fn program_on_path(binary: &Path, name: &str) -> Option<PathBuf> {
    if let Some(dir) = binary.parent() {
        let sibling = dir.join(name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(name)).find(|candidate| candidate.is_file())
}

/// Stops the prefix's `wineserver` so Wine saves its registry files and a
/// running server does not overwrite files the engine edited on disk.
struct WineserverGuard {
    binary: Option<PathBuf>,
    prefix: PathBuf,
}

impl WineserverGuard {
    fn new(wine_binary: &Path, prefix: &Path) -> Self {
        Self { binary: program_on_path(wine_binary, "wineserver"), prefix: prefix.to_path_buf() }
    }

    fn stop(&self) {
        let Some(binary) = &self.binary else { return };
        let _ = Command::new(binary).arg("-w").env("WINEPREFIX", &self.prefix).env("WINEDEBUG", "-all").status();
        let _ = Command::new(binary).arg("-k").env("WINEPREFIX", &self.prefix).env("WINEDEBUG", "-all").status();
    }
}

impl Drop for WineserverGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_wine(binary: &Path, prefix: &Path, args: &[&str]) -> Output {
    Command::new(binary)
        .args(args)
        .env("WINEPREFIX", prefix)
        .env("WINEDEBUG", "-all")
        .env("WINEDLLOVERRIDES", "mscoree,mshtml=")
        .output()
        .expect("run wine")
}

fn output_text(output: &Output) -> String {
    format!("stdout: {}\nstderr: {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

fn value<'a>(keys: &'a [RegistryKey], name: &str) -> &'a RegistryValue {
    keys.iter().flat_map(|key| key.values.iter()).find(|value| value.name == name).unwrap_or_else(|| panic!("no value {name}"))
}

#[test]
fn reads_and_writes_a_real_wine_prefix_registry() {
    let Some(wine_bin) = wine_binary() else {
        eprintln!("wine not found (set KEEPSAKE_WINE_BIN or put wine on PATH); skipping");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let prefix = tmp.path().join("prefix");
    let guard = WineserverGuard::new(&wine_bin, &prefix);

    // A real Wine process creates the prefix and writes its registry files.
    let added = run_wine(
        &wine_bin,
        &prefix,
        &["reg", "add", r"HKCU\Software\KeepsakeTest", "/v", "Path", "/t", "REG_SZ", "/d", r"C:\users\steamuser\Documents", "/f"],
    );
    assert!(added.status.success(), "wine reg add failed: {}", output_text(&added));
    guard.stop();

    let registry = WineRegistry::new(&prefix);
    let keys = registry.read_key(RegistryHive::CurrentUser, r"Software\KeepsakeTest").unwrap().expect("the key Wine wrote is found");
    assert_eq!(value(&keys, "Path").data, RegistryData::Sz(r"C:\users\steamuser\Documents".into()));

    // Real Wine writes Shell Folders; known_folders resolves them inside the prefix.
    let folders = wine::shell_folders(&prefix);
    assert!(folders.contains_key("personal") || folders.contains_key("appdata"), "shell folders: {folders:?}");
    let user = wine::prefix_user(&prefix, None).expect("the prefix has a user folder");
    let known = wine::known_folders(&prefix, &user);
    assert!(known["documents"].starts_with(&prefix), "{:?}", known["documents"]);

    // Values written by the engine are read back by the engine and by Wine.
    let written = vec![RegistryKey {
        path: r"Software\KeepsakeTest\Written".into(),
        values: vec![
            RegistryValue { name: "Text".into(), data: RegistryData::Sz("save".into()) },
            RegistryValue { name: "Count".into(), data: RegistryData::Dword(42) },
            RegistryValue { name: "Expand".into(), data: RegistryData::ExpandSz(r"%USERPROFILE%\Saves".into()) },
            RegistryValue { name: "List".into(), data: RegistryData::MultiSz(vec!["one".into(), "two".into()]) },
            RegistryValue { name: "Blob".into(), data: RegistryData::Binary(vec![1, 2, 3, 4, 5]) },
        ],
    }];
    registry.write_key(RegistryHive::CurrentUser, r"Software\KeepsakeTest\Written", Some(&written)).unwrap();
    assert_eq!(registry.read_key(RegistryHive::CurrentUser, r"Software\KeepsakeTest\Written").unwrap(), Some(written));
    guard.stop();

    let queried = run_wine(&wine_bin, &prefix, &["reg", "query", r"HKCU\Software\KeepsakeTest\Written", "/v", "Count"]);
    assert!(queried.status.success(), "Wine did not read the engine's registry write: {}", output_text(&queried));
    let stdout = String::from_utf8_lossy(&queried.stdout).to_ascii_lowercase();
    assert!(stdout.contains("count") && stdout.contains("0x2a"), "{stdout}");
    let queried = run_wine(&wine_bin, &prefix, &["reg", "query", r"HKCU\Software\KeepsakeTest", "/v", "Path"]);
    assert!(queried.status.success(), "Wine lost the earlier value: {}", output_text(&queried));
    guard.stop();

    registry.write_key(RegistryHive::CurrentUser, r"Software\KeepsakeTest\Written", None).unwrap();
    assert_eq!(registry.read_key(RegistryHive::CurrentUser, r"Software\KeepsakeTest\Written").unwrap(), None);
    guard.stop();
    let queried = run_wine(&wine_bin, &prefix, &["reg", "query", r"HKCU\Software\KeepsakeTest\Written"]);
    assert!(!queried.status.success(), "Wine still sees the deleted key: {}", output_text(&queried));
}
