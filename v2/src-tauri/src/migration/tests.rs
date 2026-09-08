use super::*;
use crate::{
    core::{secret, ProfileKind},
    platform::{ClientInstall, PlatformError},
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

struct Fixture {
    root: PathBuf,
    vault: Mutex<BTreeMap<String, Vec<u8>>>,
    fail_store: AtomicBool,
}
impl Fixture {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("cca-native-migration-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        Self {
            root,
            vault: Mutex::new(BTreeMap::new()),
            fail_store: AtomicBool::new(false),
        }
    }
    fn sources(&self) -> MigrationSources {
        MigrationSources {
            claude_profiles: Some(self.root.join("v1/claude")),
            codex_profiles: self.root.join("v1/codex"),
            antigravity_profiles: Some(self.root.join("v1/antigravity")),
        }
    }
    fn write(&self, relative: &str, value: Value) -> PathBuf {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        path
    }
    fn stored(&self, service: &str, id: &str) -> Vec<u8> {
        self.load_secret(&secret::namespace(service), id)
            .unwrap()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl PlatformAdapter for Fixture {
    fn platform_name(&self) -> &'static str {
        "fixture"
    }
    fn config_root(&self) -> PathBuf {
        self.root.join("v2")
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
        panic!("native migration must not launch a process")
    }
    fn stop_process_tree(&self, _: u32) -> Result<(), PlatformError> {
        panic!("native migration must not stop a process")
    }
    fn store_secret(&self, ns: &str, key: &str, bytes: &[u8]) -> Result<(), PlatformError> {
        if self.fail_store.load(Ordering::SeqCst) {
            return Err(PlatformError::Failed("injected vault failure".into()));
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
fn auth() -> Value {
    let claims = json!({"sub":"fixture-subject", "email":"fixture@example.invalid", "https://api.openai.com/auth":{"chatgpt_account_id":"fixture-workspace"}});
    json!({"tokens":{"access_token":"synthetic-access", "refresh_token":"synthetic-refresh", "id_token":format!("e30.{}.signature",URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap()))}})
}
fn api() -> Value {
    json!({"env":{"ANTHROPIC_BASE_URL":"https://example.invalid","ANTHROPIC_AUTH_TOKEN":"synthetic-key","ANTHROPIC_MODEL":"fixture-model"}})
}
fn field(n: u8, bytes: &[u8]) -> Vec<u8> {
    let mut data = vec![(n << 3) | 2];
    let mut len = bytes.len();
    loop {
        let b = (len & 127) as u8;
        len >>= 7;
        data.push(if len > 0 { b | 128 } else { b });
        if len == 0 {
            break;
        }
    }
    data.extend_from_slice(bytes);
    data
}
fn ag_status() -> String {
    let status = STANDARD.encode(field(7, b"fixture@example.invalid"));
    let row = field(1, status.as_bytes());
    let mut entry = field(1, b"userStatusSentinelKey");
    entry.extend(field(2, &row));
    STANDARD.encode(field(1, &entry))
}
fn ag_items(blob: bool) -> Value {
    let status = ag_status();
    json!({
        "antigravityUnifiedStateSync.oauthToken":{"type":"text","value":"synthetic-oauth-topic"},
        "antigravityUnifiedStateSync.userStatus":{"type":if blob {"base64"} else {"text"},"value":if blob {STANDARD.encode(status.as_bytes())} else {status}},
        "antigravityUnifiedStateSync.modelCredits":{"type":"null","value":null}
    })
}

#[test]
fn profile_ids_match_v1_rules_and_are_valid() {
    for (input, expected) in [
        ("valid.name-1", "valid.name-1"),
        ("  --abc..  ", "abc"),
        ("a中文b", "a-b"),
        ("中文", "profile"),
        ("_account", "p-_account"),
    ] {
        let id = profiles::sanitize_id(input);
        assert_eq!(id, expected);
        crate::core::profile::validate_id(&id).unwrap();
    }
    assert_eq!(profiles::sanitize_id(&"a".repeat(120)).len(), 96);
}
#[test]
fn claude_field_envelope_preserves_public_settings_without_leaking_secrets() {
    let payload = json!({"env":{"ANTHROPIC_BASE_URL":"https://example.invalid","ANTHROPIC_MODEL":"fixture-model"},"secrets":secrets::plain_envelope(&json!({"ANTHROPIC_AUTH_TOKEN":"synthetic-field-key"}))});
    let profile = profiles::claude("api", payload).unwrap();
    assert_eq!(profile.record.kind, ProfileKind::Api);
    assert_eq!(profile.secret, b"synthetic-field-key");
    assert_eq!(
        profile.record.connection["ANTHROPIC_MODEL"],
        "fixture-model"
    );
    assert!(!serde_json::to_string(&profile.record)
        .unwrap()
        .contains("synthetic-field-key"));
}
#[test]
fn claude_oauth_keeps_the_account_api_split() {
    let profile = profiles::claude("account", json!({"credentials":{"claudeAiOauth":{"accessToken":"synthetic-oauth"}},"oauthAccount":{"emailAddress":"fixture@example.invalid"}})).unwrap();
    assert_eq!(profile.record.kind, ProfileKind::Account);
    assert_eq!(
        profile.record.account.unwrap().email.as_deref(),
        Some("fixture@example.invalid")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&profile.secret).unwrap()["credentials"]["claudeAiOauth"]
            ["accessToken"],
        "synthetic-oauth"
    );
}
#[test]
fn codex_account_stores_decrypted_json_and_nested_jwt_identity() {
    let value = auth();
    let profile = profiles::codex("account", secrets::plain_envelope(&value), json!({})).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&profile.secret).unwrap(),
        value
    );
    let identity = profile.record.account.unwrap();
    assert_eq!(identity.email.as_deref(), Some("fixture@example.invalid"));
    assert_eq!(identity.workspace_id.as_deref(), Some("fixture-workspace"));
    assert_eq!(identity.subject.as_deref(), Some("fixture-subject"));
}
#[cfg(target_os = "windows")]
#[test]
fn codex_dpapi_import_never_stores_the_encrypted_envelope_as_auth() {
    let value = auth();
    let profile = profiles::codex("account", secrets::dpapi_envelope(&value), json!({})).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&profile.secret).unwrap(),
        value
    );
    assert!(!String::from_utf8(profile.secret)
        .unwrap()
        .contains("_cca_enc"));
}
#[test]
fn codex_api_uses_upstream_and_preserves_model_settings() {
    let profile = profiles::codex("api", json!({"OPENAI_API_KEY":" synthetic-api "}), json!({"kind":"api-provider","managed_provider":{"id":"upstream","base_url":"http://127.0.0.1:9999"},"codex_tool":{"speed_proxy":{"upstream_base_url":"https://example.invalid/v1"}},"top_level":{"model":"fixture-model","model_reasoning_effort":"ultra","service_tier":"priority","model_auto_compact_token_limit":180000}})).unwrap();
    assert_eq!(profile.secret, b"synthetic-api");
    assert_eq!(
        profile.record.connection["base_url"],
        "https://example.invalid/v1"
    );
    assert_eq!(profile.record.connection["model_reasoning_effort"], "ultra");
    assert_eq!(
        profile.record.connection["model_auto_compact_token_limit"],
        "180000"
    );
    assert!(!profile.record.connection.contains_key("OPENAI_API_KEY"));
}
#[test]
fn invalid_accounts_and_missing_api_keys_fail_explicitly() {
    assert!(profiles::codex("empty", json!({}), json!({})).is_err());
    assert!(profiles::codex("api", auth(), json!({"kind":"api-provider"})).is_err());
    assert!(profiles::claude("empty", json!({"env":{}})).is_err());
}
#[test]
fn antigravity_converts_text_and_binary_sql_values_without_double_encoding() {
    let fixture = Fixture::new();
    for blob in [false, true] {
        let profile = profiles::antigravity("ag", &fixture.root, ag_items(blob)).unwrap();
        let bundle: crate::providers::antigravity_state::AntigravityCredentialBundle =
            serde_json::from_slice(&profile.secret).unwrap();
        assert_eq!(bundle.email, "fixture@example.invalid");
        let status = &bundle.items["antigravityUnifiedStateSync.userStatus"];
        assert_eq!(status.kind, if blob { "blob" } else { "text" });
        assert_eq!(
            STANDARD.decode(&status.value_b64).unwrap(),
            ag_status().as_bytes()
        );
        assert_eq!(
            bundle.items["antigravityUnifiedStateSync.modelCredits"].kind,
            "null"
        );
    }
}
#[test]
fn antigravity_native_credential_is_unwrapped_and_missing_auth_is_rejected() {
    let fixture = Fixture::new();
    fixture.write(
        "windows_credentials/gemini_antigravity.json",
        secrets::plain_envelope(&json!({"refresh_token":"synthetic-ag-refresh"})),
    );
    let profile = profiles::antigravity("ag", &fixture.root, ag_items(false)).unwrap();
    let bundle: Value = serde_json::from_slice(&profile.secret).unwrap();
    let bytes = STANDARD
        .decode(bundle["native_credential_b64"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["refresh_token"],
        "synthetic-ag-refresh"
    );
    assert!(profiles::antigravity("ag", &fixture.root, json!({})).is_err());
}
#[test]
fn imports_all_three_services_without_modifying_sources_or_launching_processes() {
    let fixture = Fixture::new();
    let paths = [
        fixture.write("v1/claude/api.json", api()),
        fixture.write(
            "v1/codex/account/auth.json",
            secrets::plain_envelope(&auth()),
        ),
        fixture.write("v1/antigravity/ag/db_items.json", ag_items(false)),
    ];
    let before: Vec<_> = paths.iter().map(|p| fs::read(p).unwrap()).collect();
    let report = migrate(&fixture, &fixture.sources()).unwrap();
    assert_eq!(report.imported.len(), 3, "{}", report.summary());
    assert!(report.failed.is_empty());
    assert_eq!(fixture.stored("claude", "api"), b"synthetic-key");
    assert_eq!(
        serde_json::from_slice::<Value>(&fixture.stored("codex", "account")).unwrap(),
        auth()
    );
    for (path, before) in paths.iter().zip(before) {
        assert_eq!(fs::read(path).unwrap(), before);
    }
    assert!(!serde_json::to_string(&report)
        .unwrap()
        .contains("synthetic-key"));
}
#[test]
fn repeated_import_preserves_existing_native_edits_and_vault_values() {
    let fixture = Fixture::new();
    fixture.write("v1/claude/api.json", api());
    assert_eq!(
        migrate(&fixture, &fixture.sources())
            .unwrap()
            .imported
            .len(),
        1
    );
    let repository = ProfileRepository::new(fixture.config_root());
    let mut record = repository.load("claude", "api").unwrap().unwrap();
    record.name = "Edited in V2".into();
    record
        .connection
        .insert("ANTHROPIC_MODEL".into(), "native-model".into());
    repository.save(&record).unwrap();
    fixture
        .store_secret(&secret::namespace("claude"), "api", b"native-edited-key")
        .unwrap();
    let report = migrate(&fixture, &fixture.sources()).unwrap();
    assert_eq!(report.skipped.len(), 1);
    assert!(report.imported.is_empty());
    assert_eq!(repository.load("claude", "api").unwrap().unwrap(), record);
    assert_eq!(fixture.stored("claude", "api"), b"native-edited-key");
}
#[test]
fn corrupt_source_does_not_block_other_accounts_and_errors_do_not_echo_tokens() {
    let fixture = Fixture::new();
    fixture.write("v1/claude/good.json", api());
    fixture.write(
        "v1/claude/bad.json",
        json!({"_cca_enc":1,"v":1,"alg":"plain","data":"do-not-echo-this-token"}),
    );
    let report = migrate(&fixture, &fixture.sources()).unwrap();
    assert_eq!(report.imported.len(), 1);
    assert_eq!(report.failed.len(), 1);
    assert!(!report.summary().contains("do-not-echo-this-token"));
}
#[test]
fn skips_backups_and_detects_normalized_name_collisions() {
    let fixture = Fixture::new();
    fixture.write("v1/claude/api.bak-20260907_120000.json", api());
    fixture.write("v1/claude/a b.json", api());
    fixture.write("v1/claude/a-b.json", api());
    fixture.write("v1/antigravity/_snapshot/db_items.json", ag_items(false));
    let report = migrate(&fixture, &fixture.sources()).unwrap();
    assert_eq!(report.imported.len(), 1);
    assert_eq!(report.skipped.len(), 1);
    assert!(report.failed.is_empty());
}
#[test]
fn missing_v1_data_is_a_clean_no_op() {
    let fixture = Fixture::new();
    let report = migrate(&fixture, &fixture.sources()).unwrap();
    assert!(report.imported.is_empty() && report.failed.is_empty() && report.skipped.is_empty());
}
#[test]
fn vault_failure_does_not_leave_a_profile_without_credentials() {
    let fixture = Fixture::new();
    fixture.write("v1/claude/api.json", api());
    fixture.fail_store.store(true, Ordering::SeqCst);
    let report = migrate(&fixture, &fixture.sources()).unwrap();
    assert_eq!(report.failed.len(), 1);
    assert!(ProfileRepository::new(fixture.config_root())
        .load("claude", "api")
        .unwrap()
        .is_none());
}
#[test]
fn metadata_failure_restores_previous_orphaned_vault_value() {
    let fixture = Fixture::new();
    let repository = ProfileRepository::new(fixture.config_root());
    fs::create_dir_all(repository.root()).unwrap();
    fs::write(repository.root().join("claude"), b"block-directory").unwrap();
    fixture
        .store_secret(
            &secret::namespace("claude"),
            "api",
            b"original-orphan-value",
        )
        .unwrap();
    let profile = profiles::claude("api", api()).unwrap();
    assert!(persist(&fixture, &repository, &profile)
        .unwrap_err()
        .contains("rolled back"));
    assert_eq!(fixture.stored("claude", "api"), b"original-orphan-value");
}
#[test]
fn metadata_failure_deletes_new_credential_when_no_previous_value_exists() {
    let fixture = Fixture::new();
    let repository = ProfileRepository::new(fixture.config_root());
    fs::create_dir_all(repository.root()).unwrap();
    fs::write(repository.root().join("claude"), b"block-directory").unwrap();
    let profile = profiles::claude("api", api()).unwrap();
    assert!(persist(&fixture, &repository, &profile).is_err());
    assert!(fixture
        .load_secret(&secret::namespace("claude"), "api")
        .unwrap()
        .is_none());
}
