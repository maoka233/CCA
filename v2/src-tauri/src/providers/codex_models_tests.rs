use super::*;
use crate::platform::{ClientInstall, PlatformError};
use std::{path::Path, sync::Mutex};

pub(super) struct TestPlatform {
    root: PathBuf,
    secrets: Mutex<BTreeMap<String, Vec<u8>>>,
}
impl TestPlatform {
    pub(super) fn new() -> Self {
        Self {
            root: std::env::temp_dir().join(format!("cca-ui-model-test-{}", uuid::Uuid::new_v4())),
            secrets: Mutex::new(BTreeMap::new()),
        }
    }
}
impl Drop for TestPlatform {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl PlatformAdapter for TestPlatform {
    fn platform_name(&self) -> &'static str {
        "test"
    }
    fn config_root(&self) -> PathBuf {
        self.root.clone()
    }
    fn discover_client(&self, _: &[&str]) -> Result<Option<ClientInstall>, PlatformError> {
        Ok(None)
    }
    fn client_running(&self, _: &[&str]) -> Result<bool, PlatformError> {
        Ok(false)
    }
    fn process_ids(&self, _: &[&str]) -> Result<Vec<u32>, PlatformError> {
        Ok(vec![])
    }
    fn launch(&self, _: &Path, _: &[String]) -> Result<(), PlatformError> {
        panic!("Tests must never launch real clients")
    }
    fn stop_process_tree(&self, _: u32) -> Result<(), PlatformError> {
        panic!("Tests must never stop real clients")
    }
    fn store_secret(&self, _: &str, key: &str, value: &[u8]) -> Result<(), PlatformError> {
        self.secrets
            .lock()
            .unwrap()
            .insert(key.into(), value.to_vec());
        Ok(())
    }
    fn load_secret(&self, _: &str, key: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        Ok(self.secrets.lock().unwrap().get(key).cloned())
    }
    fn delete_secret(&self, _: &str, key: &str) -> Result<(), PlatformError> {
        self.secrets.lock().unwrap().remove(key);
        Ok(())
    }
}
fn input() -> CodexApiSettingsInput {
    serde_json::from_value(json!({"profile_id":"test-api","name":"Renamed","base_url":"https://example.test/v1","secret":"", "model":"test-model","reasoning_effort":"ultra","service_tier":"priority","model_verbosity":"high","plan_reasoning_effort":"high","reasoning_summary":"auto","auto_compact_token_limit":"", "supported_reasoning_levels":["high","ultra"]})).unwrap()
}
#[test]
fn settings_round_trip_keeps_secret_and_unrelated_fields() {
    let platform = TestPlatform::new();
    let repository = ProfileRepository::new(platform.config_root());
    let path = platform.root.join("catalog.json");
    let profile = ProfileRecord {
        id: "test-api".into(),
        service: "codex".into(),
        name: "Before".into(),
        kind: ProfileKind::Api,
        account: None,
        connection: BTreeMap::from([
            ("provider_id".into(), "keep-provider".into()),
            ("model_catalog_json".into(), path.display().to_string()),
        ]),
        secret_ref: Some("test-api".into()),
    };
    repository.save(&profile).unwrap();
    platform
        .store_secret("", "test-api", b"fixture-not-real-key")
        .unwrap();
    update_api_settings(&platform, input()).unwrap();
    let saved = repository.load("codex", "test-api").unwrap().unwrap();
    assert_eq!(saved.name, "Renamed");
    assert_eq!(saved.connection["provider_id"], "keep-provider");
    assert_eq!(saved.connection["base_url"], "https://example.test/v1");
    assert!(!saved
        .connection
        .contains_key("model_auto_compact_token_limit"));
    assert_eq!(
        reasoning_overrides(&saved.connection).unwrap()["test-model"],
        vec!["high", "ultra"]
    );
    assert_eq!(
        platform.load_secret("", "test-api").unwrap().unwrap(),
        b"fixture-not-real-key"
    );
    let catalog: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        catalog["models"][0]["supported_reasoning_levels"][1]["effort"],
        "ultra"
    );
}
#[test]
fn upstream_sync_preserves_existing_model_metadata_and_overrides() {
    let old = json!({"custom_root":true,"models":[{"slug":"a","display_name":"My A","default_reasoning_level":"ultra","supported_reasoning_levels":[{"effort":"ultra"}],"context_window":123456}]});
    let overrides = BTreeMap::from([("b".into(), vec!["high".into(), "max".into()])]);
    let merged = merged_catalog(&["a".into(), "b".into()], "Provider", &old, &overrides);
    assert_eq!(merged["custom_root"], true);
    assert_eq!(merged["models"][0]["display_name"], "My A");
    assert_eq!(merged["models"][0]["context_window"], 123456);
    assert_eq!(
        merged["models"][0]["supported_reasoning_levels"][0]["effort"],
        "ultra"
    );
    assert_eq!(
        merged["models"][1]["supported_reasoning_levels"][1]["effort"],
        "max"
    );
    assert_eq!(merged["models"][1]["default_reasoning_level"], "high");
    assert!(merged["models"][1]["base_instructions"].is_string());
}
#[test]
fn corrupt_override_map_is_not_silently_discarded() {
    assert!(reasoning_overrides(&BTreeMap::from([(
        "reasoning_levels_by_model_json".into(),
        "broken".into()
    )]))
    .is_err());
}
#[test]
fn old_client_input_remains_compatible() {
    let mut value = serde_json::to_value(input()).unwrap();
    for key in ["name", "base_url", "secret"] {
        value.as_object_mut().unwrap().remove(key);
    }
    let old: CodexApiSettingsInput = serde_json::from_value(value).unwrap();
    assert!(old.name.is_none() && old.base_url.is_none() && old.secret.is_none());
}
