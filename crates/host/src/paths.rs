//! Folders the desktop host reads and writes.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Runtime folders of the host. `KEEPSAKE_DATA_DIR` (or the platform data
/// folder) holds settings, manual games, the manifest cache, backups and undo
/// copies. Tests build one from a temporary folder; production uses
/// [`HostEnv::detect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEnv {
    pub data_root: PathBuf,
    pub home: PathBuf,
    pub steam_dir: Option<PathBuf>,
    /// Legendary's config folder when `LEGENDARY_CONFIG_PATH` is set; it
    /// replaces the default Legendary config locations.
    pub legendary_dir: Option<PathBuf>,
    /// The user's config folder (`$XDG_CONFIG_HOME` / `~/.config` on Unix,
    /// `%APPDATA%` on Windows) when detected from the environment. When
    /// `None`, launcher config lookups derive it from `home`.
    pub config_home: Option<PathBuf>,
}

impl HostEnv {
    pub fn new(data_root: impl Into<PathBuf>, home: impl Into<PathBuf>, steam_dir: Option<PathBuf>) -> Self {
        Self { data_root: data_root.into(), home: home.into(), steam_dir, legendary_dir: None, config_home: None }
    }

    /// Reads the environment: `KEEPSAKE_DATA_DIR` or the platform data folder
    /// (`<data>/keepsake`), the user's home folder, an optional `STEAM_DIR`,
    /// `LEGENDARY_CONFIG_PATH` and the platform config folder.
    pub fn detect() -> Result<Self, String> {
        let home = home_dir().ok_or_else(|| "cannot determine the home folder".to_string())?;
        let data_root = data_dir(&home);
        let steam_dir = std::env::var_os("STEAM_DIR").filter(|value| !value.is_empty()).map(PathBuf::from);
        let legendary_dir = std::env::var_os("LEGENDARY_CONFIG_PATH").filter(|value| !value.is_empty()).map(PathBuf::from);
        let config_home = dirs::config_dir();
        Ok(Self { data_root, home, steam_dir, legendary_dir, config_home })
    }
}

/// Where the host keeps its files, from the already-read environment values.
pub fn data_dir_from(home: &Path, env_override: Option<&OsStr>, platform_data: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = env_override.filter(|value| !value.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = platform_data {
        return dir.join("keepsake");
    }
    home.join(".local").join("share").join("keepsake")
}

/// `KEEPSAKE_DATA_DIR` when set, else the platform data folder, else
/// `<home>/.local/share/keepsake`.
pub fn data_dir(home: &Path) -> PathBuf {
    let env_override = std::env::var_os("KEEPSAKE_DATA_DIR");
    data_dir_from(home, env_override.as_deref(), dirs::data_dir())
}

/// The user's home folder.
pub fn home_dir() -> Option<PathBuf> {
    dirs::home_dir().or_else(|| std::env::var_os("HOME").filter(|value| !value.is_empty()).map(PathBuf::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn data_dir_prefers_env_then_platform_then_fallback() {
        let home = Path::new("/home/tester");
        let env_override = OsString::from("/tmp/keepsake-env");
        assert_eq!(data_dir_from(home, Some(&env_override), Some(PathBuf::from("/x/data"))), PathBuf::from("/tmp/keepsake-env"));

        let empty = OsString::new();
        assert_eq!(data_dir_from(home, Some(&empty), Some(PathBuf::from("/x/data"))), PathBuf::from("/x/data/keepsake"));

        assert_eq!(data_dir_from(home, None, Some(PathBuf::from("/x/data"))), PathBuf::from("/x/data/keepsake"));

        assert_eq!(data_dir_from(home, None, None), PathBuf::from("/home/tester/.local/share/keepsake"));
    }
}
