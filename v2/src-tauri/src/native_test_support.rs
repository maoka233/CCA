//! Synthetic-only test platform. Tests cannot launch/stop a real client or access its credentials.
use crate::platform::{ClientInstall, PlatformAdapter, PlatformError};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
pub struct TestPlatform {
    pub root: PathBuf,
    pub vault: Mutex<BTreeMap<String, Vec<u8>>>,
    pub fail_store: AtomicBool,
}
impl TestPlatform {
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(format!("cca-native-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        Self {
            root,
            vault: Mutex::new(BTreeMap::new()),
            fail_store: AtomicBool::new(false),
        }
    }
    pub fn write(&self, path: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }
    pub fn secret(&self, service: &str, id: &str) -> Option<Vec<u8>> {
        self.load_secret(&crate::core::secret::namespace(service), id)
            .unwrap()
    }
}
impl Drop for TestPlatform {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
impl PlatformAdapter for TestPlatform {
    fn platform_name(&self) -> &'static str {
        "synthetic-test"
    }
    fn config_root(&self) -> PathBuf {
        self.root.join("cca")
    }
    fn discover_client(&self, _: &[&str]) -> Result<Option<ClientInstall>, PlatformError> {
        Ok(None)
    }
    fn client_running(&self, _: &[&str]) -> Result<bool, PlatformError> {
        Ok(false)
    }
    fn process_ids(&self, _: &[&str]) -> Result<Vec<u32>, PlatformError> {
        Ok(Vec::new())
    }
    fn launch(&self, _: &Path, _: &[String]) -> Result<(), PlatformError> {
        panic!("fixture must not launch a client")
    }
    fn stop_process_tree(&self, _: u32) -> Result<(), PlatformError> {
        panic!("fixture must not stop a client")
    }
    fn store_secret(&self, ns: &str, key: &str, bytes: &[u8]) -> Result<(), PlatformError> {
        if self.fail_store.load(Ordering::SeqCst) {
            return Err(PlatformError::Failed(
                "injected credential-store failure".into(),
            ));
        }
        self.vault
            .lock()
            .unwrap()
            .insert(format!("{ns}:{key}"), bytes.to_vec());
        Ok(())
    }
    fn load_secret(&self, ns: &str, key: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        Ok(self
            .vault
            .lock()
            .unwrap()
            .get(&format!("{ns}:{key}"))
            .cloned())
    }
    fn delete_secret(&self, ns: &str, key: &str) -> Result<(), PlatformError> {
        self.vault.lock().unwrap().remove(&format!("{ns}:{key}"));
        Ok(())
    }
}
