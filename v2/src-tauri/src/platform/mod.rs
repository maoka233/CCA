use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(target_os = "windows")]
mod codex_install;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("unsupported on this platform: {0}")]
    Unsupported(String),
    #[error("platform operation failed: {0}")]
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInstall {
    pub id: String,
    pub display_name: String,
    pub executable: PathBuf,
    pub data_root: Option<PathBuf>,
    pub launchable: bool,
}

pub trait PlatformAdapter: Send + Sync {
    fn platform_name(&self) -> &'static str;
    fn config_root(&self) -> PathBuf;
    fn discover_client(&self, ids: &[&str]) -> Result<Option<ClientInstall>, PlatformError>;
    fn client_running(&self, process_names: &[&str]) -> Result<bool, PlatformError>;
    fn process_ids(&self, process_names: &[&str]) -> Result<Vec<u32>, PlatformError>;
    fn launch(&self, executable: &Path, args: &[String]) -> Result<(), PlatformError>;
    /// Desktop-specific process identity; implementations should avoid matching unrelated CLI processes.
    fn client_process_ids(&self, client: &ClientInstall) -> Result<Vec<u32>, PlatformError> {
        let name = client
            .executable
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&client.id);
        self.process_ids(&[name])
    }
    fn stop_process_tree(&self, pid: u32) -> Result<(), PlatformError>;
    fn store_secret(&self, namespace: &str, key: &str, value: &[u8]) -> Result<(), PlatformError>;
    fn load_secret(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>, PlatformError>;
    fn delete_secret(&self, namespace: &str, key: &str) -> Result<(), PlatformError>;
    fn load_named_credential(&self, _target: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        Err(PlatformError::Unsupported(
            "named system credentials are not available on this platform".into(),
        ))
    }
    fn store_named_credential(
        &self,
        _target: &str,
        _username: &str,
        _value: &[u8],
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "named system credentials are not available on this platform".into(),
        ))
    }
    fn delete_named_credential(&self, _target: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "named system credentials are not available on this platform".into(),
        ))
    }
}

#[cfg(target_os = "windows")]
pub fn current_platform() -> Box<dyn PlatformAdapter> {
    Box::new(windows::WindowsPlatform::default())
}

#[cfg(target_os = "macos")]
pub fn current_platform() -> Box<dyn PlatformAdapter> {
    Box::new(macos::MacOsPlatform::default())
}
