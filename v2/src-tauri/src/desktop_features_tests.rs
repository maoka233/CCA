use crate::{
    api_profiles, claude_accounts, client_lifecycle,
    core::{ProfileKind, ProfileRecord, ProfileRepository},
    platform::{ClientInstall, PlatformAdapter, PlatformError},
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
};
struct Mock {
    root: PathBuf,
    secrets: Mutex<BTreeMap<String, Vec<u8>>>,
    calls: Mutex<Vec<String>>,
    running: AtomicBool,
    found: bool,
    fail_launch: bool,
    stop_race: bool,
    stop_denied: bool,
    extra_child: bool,
    stale_exit_reads: AtomicUsize,
}
impl Mock {
    fn new() -> Self {
        Self {
            root: std::env::temp_dir().join(format!("cca-five-fixes-{}", uuid::Uuid::new_v4())),
            secrets: Mutex::new(BTreeMap::new()),
            calls: Mutex::new(vec![]),
            running: AtomicBool::new(false),
            found: true,
            fail_launch: false,
            stop_race: false,
            stop_denied: false,
            extra_child: false,
            stale_exit_reads: AtomicUsize::new(0),
        }
    }
}
impl Drop for Mock {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl PlatformAdapter for Mock {
    fn platform_name(&self) -> &'static str {
        "test"
    }
    fn config_root(&self) -> PathBuf {
        self.root.clone()
    }
    fn discover_client(&self, _: &[&str]) -> Result<Option<ClientInstall>, PlatformError> {
        Ok(self.found.then(|| ClientInstall {
            id: "Codex".into(),
            display_name: "Codex Desktop".into(),
            executable: PathBuf::from("fake-desktop.exe"),
            data_root: None,
            launchable: true,
        }))
    }
    fn client_running(&self, _: &[&str]) -> Result<bool, PlatformError> {
        Ok(self.running.load(Ordering::SeqCst))
    }
    fn process_ids(&self, _: &[&str]) -> Result<Vec<u32>, PlatformError> {
        panic!("Desktop lifecycle must use exact installation identity, not broad names")
    }
    fn client_process_ids(&self, _: &ClientInstall) -> Result<Vec<u32>, PlatformError> {
        if self
            .stale_exit_reads
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Ok(vec![42]);
        }
        Ok(if self.running.load(Ordering::SeqCst) {
            if self.extra_child {
                vec![42, 43]
            } else {
                vec![42]
            }
        } else {
            vec![]
        })
    }
    fn launch(&self, _: &Path, _: &[String]) -> Result<(), PlatformError> {
        self.calls.lock().unwrap().push("launch".into());
        if self.fail_launch {
            return Err(PlatformError::Failed("fixture launch failure".into()));
        }
        self.running.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn stop_process_tree(&self, pid: u32) -> Result<(), PlatformError> {
        assert_eq!(pid, 42);
        self.calls.lock().unwrap().push("stop".into());
        if self.stop_denied {
            return Err(PlatformError::Failed("fixture permission denied".into()));
        }
        self.running.store(false, Ordering::SeqCst);
        if self.stop_race {
            self.stale_exit_reads.store(2, Ordering::SeqCst);
            return Err(PlatformError::Failed(
                "taskkill exited with exit code: 128".into(),
            ));
        }
        Ok(())
    }
    fn store_secret(&self, ns: &str, key: &str, value: &[u8]) -> Result<(), PlatformError> {
        self.secrets
            .lock()
            .unwrap()
            .insert(format!("{ns}:{key}"), value.to_vec());
        Ok(())
    }
    fn load_secret(&self, ns: &str, key: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        Ok(self
            .secrets
            .lock()
            .unwrap()
            .get(&format!("{ns}:{key}"))
            .cloned())
    }
    fn delete_secret(&self, ns: &str, key: &str) -> Result<(), PlatformError> {
        self.secrets.lock().unwrap().remove(&format!("{ns}:{key}"));
        Ok(())
    }
}
fn api(update: bool, secret: &str) -> api_profiles::ApiProfileInput {
    serde_json::from_value(json!({"service":"claude","id":"test-api","name":"Edited API","base_url":"https://example.test/anthropic","secret":secret,"update":update,"env":{"ANTHROPIC_DEFAULT_OPUS_MODEL":"custom-opus"}})).unwrap()
}
#[test]
fn claude_api_edit_keeps_secret_and_unedited_settings() {
    let p = Mock::new();
    let mut original = api_profiles::save(&p, api(false, "test-not-real-key")).unwrap();
    original
        .connection
        .insert("OTHER_SETTING".into(), "keep".into());
    ProfileRepository::new(p.config_root())
        .save(&original)
        .unwrap();
    let updated = api_profiles::save(&p, api(true, "")).unwrap();
    assert_eq!(updated.connection["OTHER_SETTING"], "keep");
    assert_eq!(
        updated.connection["ANTHROPIC_DEFAULT_OPUS_MODEL"],
        "custom-opus"
    );
    assert!(!serde_json::to_string(&updated)
        .unwrap()
        .contains("test-not-real-key"));
    assert_eq!(
        p.load_secret(&crate::core::secret::namespace("claude"), "test-api")
            .unwrap()
            .unwrap(),
        b"test-not-real-key"
    );
    assert!(p
        .secrets
        .lock()
        .unwrap()
        .values()
        .any(|value| value == b"test-not-real-key"));
}
#[test]
fn api_create_cannot_overwrite_existing_account_or_api() {
    let p = Mock::new();
    api_profiles::save(&p, api(false, "old")).unwrap();
    assert!(api_profiles::save(&p, api(false, "new")).is_err());
    let repo = ProfileRepository::new(p.config_root());
    let mut record = repo.load("claude", "test-api").unwrap().unwrap();
    record.kind = ProfileKind::Account;
    repo.save(&record).unwrap();
    assert!(api_profiles::save(&p, api(true, "new")).is_err());
}
#[test]
fn api_edit_can_replace_key_but_not_with_empty_missing_key() {
    let p = Mock::new();
    assert!(api_profiles::save(&p, api(false, "")).is_err());
    api_profiles::save(&p, api(false, "old")).unwrap();
    api_profiles::save(&p, api(true, "new")).unwrap();
    assert!(p
        .secrets
        .lock()
        .unwrap()
        .values()
        .any(|value| value == b"new"));
}
fn login(replace: bool) -> claude_accounts::LoginInput {
    serde_json::from_value(json!({"id":"test-account","name":"Work Claude","replace":replace}))
        .unwrap()
}
fn auth() -> serde_json::Value {
    json!({"claudeAiOauth":{"accessToken":"fixture-access-not-real","refreshToken":"fixture-refresh-not-real"}})
}
#[test]
fn oauth_account_is_stored_as_account_without_plaintext_metadata() {
    let p = Mock::new();
    let saved=claude_accounts::save_account(&p,&login(false),auth(),json!({"oauthAccount":{"emailAddress":"a@example.test","accountUuid":"user-a","organizationUuid":"team"}})).unwrap();
    assert_eq!(saved.kind, ProfileKind::Account);
    assert_eq!(
        saved.account.unwrap().email.as_deref(),
        Some("a@example.test")
    );
    let record = ProfileRepository::new(p.config_root())
        .load("claude", "test-account")
        .unwrap()
        .unwrap();
    assert!(!serde_json::to_string(&record)
        .unwrap()
        .contains("fixture-access"));
    assert!(p.calls.lock().unwrap().is_empty());
}
#[test]
fn reauthorization_cannot_replace_a_different_user() {
    let p = Mock::new();
    claude_accounts::save_account(
        &p,
        &login(false),
        auth(),
        json!({"email":"a@example.test","accountId":"user-a"}),
    )
    .unwrap();
    assert!(claude_accounts::save_account(
        &p,
        &login(true),
        auth(),
        json!({"email":"b@example.test","accountId":"user-b"})
    )
    .is_err());
    assert_eq!(
        ProfileRepository::new(p.config_root())
            .load("claude", "test-account")
            .unwrap()
            .unwrap()
            .account
            .unwrap()
            .email
            .as_deref(),
        Some("a@example.test")
    );
}
#[test]
fn oauth_route_removes_api_keys_but_preserves_unrelated_settings() {
    let mut settings=json!({"apiKeyHelper":"old-helper","env":{"ANTHROPIC_API_KEY":"old","ANTHROPIC_BASE_URL":"old-url","CLAUDE_CODE_USE_BEDROCK":"1","KEEP":"yes"},"permissions":{"allow":["Read"]},"hooks":{"keep":true}}).as_object().unwrap().clone();
    crate::providers::claude::account_settings(&mut settings);
    assert!(!settings.contains_key("apiKeyHelper"));
    assert_eq!(settings["env"], json!({"KEEP":"yes"}));
    assert!(settings.contains_key("permissions") && settings.contains_key("hooks"));
}
#[test]
fn oauth_switch_writes_only_fixture_auth_and_preserves_session_settings() {
    let p = Mock::new();
    claude_accounts::save_account(
        &p,
        &login(false),
        auth(),
        json!({"email":"a@example.test","accountId":"a"}),
    )
    .unwrap();
    let home = p.root.join("fixture-claude");
    fs::create_dir_all(&home).unwrap();
    let settings = home.join("settings.json");
    let credentials = home.join(".credentials.json");
    let global = home.join(".claude.json");
    fs::write(&settings,serde_json::to_vec(&json!({"apiKeyHelper":"old","env":{"ANTHROPIC_BASE_URL":"old","KEEP":"ok"},"permissions":{"allow":["Read"]}})).unwrap()).unwrap();
    fs::write(
        &credentials,
        serde_json::to_vec(&json!({"otherClientMaterial":"keep"})).unwrap(),
    )
    .unwrap();
    fs::write(&global,serde_json::to_vec(&json!({"projects":{"fixture":{"history":[]}},"oauthAccount":{"email":"old@example.test"}})).unwrap()).unwrap();
    crate::providers::claude::switch_oauth_account_at(
        &p,
        "test-account",
        settings.clone(),
        credentials.clone(),
        global.clone(),
    )
    .unwrap();
    let actual: serde_json::Value = serde_json::from_slice(&fs::read(settings).unwrap()).unwrap();
    assert!(!actual.as_object().unwrap().contains_key("apiKeyHelper"));
    assert_eq!(actual["env"], json!({"KEEP":"ok"}));
    assert_eq!(actual["permissions"], json!({"allow":["Read"]}));
    let actual: serde_json::Value =
        serde_json::from_slice(&fs::read(credentials).unwrap()).unwrap();
    assert_eq!(actual["claudeAiOauth"], auth()["claudeAiOauth"]);
    assert_eq!(actual["otherClientMaterial"], "keep");
    let actual: serde_json::Value = serde_json::from_slice(&fs::read(global).unwrap()).unwrap();
    assert!(actual.get("projects").is_some());
    assert_eq!(actual["oauthAccount"]["email"], "a@example.test");
    assert!(p.calls.lock().unwrap().is_empty());
}
#[test]
fn reauthorization_with_missing_identity_does_not_overwrite_existing_user() {
    let p = Mock::new();
    claude_accounts::save_account(&p, &login(false), auth(), json!({"email":"a@example.test"}))
        .unwrap();
    assert!(claude_accounts::save_account(&p, &login(true), auth(), json!({})).is_err());
}
#[test]
fn codex_closed_desktop_starts_only_after_successful_route() {
    let p = Mock::new();
    client_lifecycle::switch_codex(&p, || {
        p.calls.lock().unwrap().push("apply".into());
        Ok(vec![])
    })
    .unwrap();
    assert_eq!(*p.calls.lock().unwrap(), vec!["apply", "launch"]);
}
#[test]
fn codex_running_desktop_stops_applies_and_restarts() {
    let p = Mock::new();
    p.running.store(true, Ordering::SeqCst);
    client_lifecycle::switch_codex(&p, || {
        p.calls.lock().unwrap().push("apply".into());
        Ok(vec![])
    })
    .unwrap();
    assert_eq!(*p.calls.lock().unwrap(), vec!["stop", "apply", "launch"]);
}
#[test]
fn codex_failed_apply_reopens_previous_desktop_and_is_not_success() {
    let p = Mock::new();
    p.running.store(true, Ordering::SeqCst);
    assert!(client_lifecycle::switch_codex(&p, || Err("fixture apply failed".into())).is_err());
    assert_eq!(*p.calls.lock().unwrap(), vec!["stop", "launch"]);
}
#[test]
fn codex_missing_desktop_does_not_modify_route() {
    let mut p = Mock::new();
    p.found = false;
    assert!(client_lifecycle::switch_codex(&p, || { panic!("must not apply") }).is_err());
    assert!(p.calls.lock().unwrap().is_empty());
}
#[test]
fn codex_launch_failure_reports_partial_completion() {
    let mut p = Mock::new();
    p.fail_launch = true;
    let error = client_lifecycle::switch_codex(&p, || Ok(vec![])).unwrap_err();
    assert!(error.contains("路由已写入"));
}

#[test]
fn codex_taskkill_error_then_observed_exit_still_applies_and_restarts() {
    let mut p = Mock::new();
    p.running.store(true, Ordering::SeqCst);
    p.stop_race = true;
    client_lifecycle::switch_codex(&p, || {
        assert!(!p.running.load(Ordering::SeqCst));
        assert_eq!(p.stale_exit_reads.load(Ordering::SeqCst), 0);
        p.calls.lock().unwrap().push("apply".into());
        Ok(vec![])
    })
    .unwrap();
    assert_eq!(*p.calls.lock().unwrap(), vec!["stop", "apply", "launch"]);
}

#[test]
fn codex_children_already_gone_after_parent_exit_are_not_stopped_again() {
    let mut p = Mock::new();
    p.running.store(true, Ordering::SeqCst);
    p.extra_child = true;
    client_lifecycle::switch_codex(&p, || {
        p.calls.lock().unwrap().push("apply".into());
        Ok(vec![])
    })
    .unwrap();
    assert_eq!(*p.calls.lock().unwrap(), vec!["stop", "apply", "launch"]);
}

#[test]
fn codex_persistent_stop_failure_is_not_treated_as_success() {
    let mut p = Mock::new();
    p.running.store(true, Ordering::SeqCst);
    p.stop_denied = true;
    let client = p.discover_client(&["Codex"]).unwrap().unwrap();
    let error =
        client_lifecycle::stop_exact_client(&p, &client, std::time::Duration::ZERO).unwrap_err();
    assert!(error.contains("仍在运行") && error.contains("原路由未修改"));
    assert!(p.running.load(Ordering::SeqCst));
    assert_eq!(*p.calls.lock().unwrap(), vec!["stop"]);
}
