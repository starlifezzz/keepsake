//! Desktop host services for the Keepsake save backup engine.

pub mod detail;
pub mod discover;
pub mod host;
pub mod launch;
mod legendary;
pub mod library;
pub mod manifest;
pub mod paths;
pub mod settings;
pub mod steam;
#[cfg(windows)]
mod windows_registry;

pub use host::KeepsakeHost;
pub use paths::HostEnv;
