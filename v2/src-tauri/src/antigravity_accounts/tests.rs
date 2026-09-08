// Synthetic parser fixtures, not credentials from any vendor/application.
fn synthetic_client(project: &str) -> String {
    format!("{project}-synthetic.{}.{}", "apps", "googleusercontent.com")
}
fn synthetic_client_secret() -> String {
    ["GOCSPX-", "abcdefghijklmnopqrstuvwx1234"].concat()
}
use super::*;
use crate::{
    core::{secret, AccountIdentity, ProfileKind, ProfileRecord, ProfileRepository},
    native_test_support::TestPlatform,
    platform::PlatformAdapter,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::json;
use std::{collections::BTreeMap, io::Cursor};

fn user() -> Value {
    json!({"id":"google-subject","email":"person@example.invalid","name":"Person","picture":"https://example.invalid/avatar"})
}
fn assist(gcp: bool) -> Value {
    json!({"currentTier":{"id":"tier","name":"Tier","usesGcpTos":gcp,"isDefault":true},"cloudaicompanionProject":"assist-project"})
}
fn token() -> Value {
    json!({"access_token":"synthetic-access","refresh_token":"synthetic-refresh","token_type":"Bearer","scope":api::SCOPES,"expiry":"2030-01-01T00:00:00Z","expiry_date":1893456000000i64})
}
fn bundle() -> crate::providers::antigravity_state::AntigravityCredentialBundle {
    state::bundle(&user(), &assist(false), &token(), None).unwrap()
}

#[test]
fn authorize_url_is_pkce_google_desktop_flow_without_secret_material() {
    let url = api::authorize_url(
        "fixture.apps.googleusercontent.com",
        "http://localhost:43210/oauth-callback",
        "verifier",
        "state-fixture",
    )
    .unwrap();
    let url = reqwest::Url::parse(&url).unwrap();
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("accounts.google.com"));
    let query: BTreeMap<_, _> = url
        .query_pairs()
        .map(|(a, b)| (a.into_owned(), b.into_owned()))
        .collect();
    assert_eq!(query["access_type"], "offline");
    assert_eq!(query["prompt"], "consent select_account");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["state"], "state-fixture");
    assert!(!url.as_str().contains("client_secret"));
    assert!(query["scope"].contains("userinfo.email"));
}
#[test]
fn discovery_scans_chunk_boundaries_and_prefers_current_client() {
    let primary = synthetic_client("1071006060591");
    let other = synthetic_client("123456789012");
    let secret = synthetic_client_secret();
    let mut bytes = vec![b'x'; 128 * 1024 - 17];
    bytes.extend_from_slice(format!("{other} xx {secret} yy {primary}").as_bytes());
    let clients = discovery::clients_from_reader(Cursor::new(bytes)).unwrap();
    assert_eq!(clients.primary().unwrap(), primary);
    assert!(clients.ids.contains(&other.into()));
    assert_eq!(clients.secrets, vec![secret.to_string()]);
}
#[test]
fn discovery_rejects_missing_client_and_does_not_require_a_secret() {
    assert!(
        discovery::clients_from_reader(Cursor::new(b"nothing".to_vec()))
            .unwrap()
            .primary()
            .is_err()
    );
    let id = synthetic_client("1071006060591");
    let clients = discovery::clients_from_reader(Cursor::new(id.as_bytes())).unwrap();
    assert_eq!(clients.primary().unwrap(), id);
    assert!(clients.secrets.is_empty());
}
#[test]
fn token_normalization_requires_refreshable_long_lived_credentials_in_login_flow() {
    let first = state::normalized_token(
        &json!({"access_token":"a","refresh_token":"r","expires_in":3600}),
        None,
        1_700_000_000,
    )
    .unwrap();
    let refreshed = state::normalized_token(
        &json!({"access_token":"b","expires_in":1800}),
        Some(&first),
        1_700_000_100,
    )
    .unwrap();
    assert_eq!(refreshed["access_token"], "b");
    assert_eq!(refreshed["refresh_token"], "r");
    assert_eq!(state::expiry(&refreshed).unwrap(), 1_700_001_900);
    assert!(state::normalized_token(&json!({"access_token":"x","expires_in":0}), None, 0).is_err());
}
#[test]
fn consumer_accounts_do_not_inherit_stale_enterprise_project() {
    let native = json!({"enterpriseGcpProjectId":"stale-project","enterpriseGcpProjectRegion":"stale-region"});
    let (gcp, project) = state::projects(&native, &assist(false)).unwrap();
    assert!(!gcp);
    assert!(project.is_empty());
}
#[test]
fn enterprise_accounts_require_project_and_prefer_explicit_native_project() {
    let native = json!({"enterpriseGcpProjectId":"native-project","enterpriseGcpProjectRegion":"us-central1"});
    let (gcp, project) = state::projects(&native, &assist(true)).unwrap();
    assert!(gcp);
    assert_eq!(project["enterpriseGcpProjectId"], "native-project");
    assert_eq!(project["enterpriseGcpProjectRegion"], "us-central1");
    let (gcp, fallback) = state::projects(&json!({}), &assist(true)).unwrap();
    assert!(gcp);
    assert_eq!(fallback["enterpriseGcpProjectId"], "assist-project");
    assert!(state::projects(&json!({}), &json!({"currentTier":{"usesGcpTos":true}})).is_err());
}
#[test]
fn bundle_contains_verified_email_and_no_bootstrap_quota_claim_in_profile_metadata() {
    let bundle = bundle();
    assert_eq!(bundle.email, "person@example.invalid");
    assert_eq!(bundle.source_db, "native-browser-oauth");
    assert!(bundle
        .items
        .contains_key("antigravityUnifiedStateSync.oauthToken"));
    assert!(bundle
        .items
        .contains_key("antigravityUnifiedStateSync.userStatus"));
    let native = STANDARD
        .decode(bundle.native_credential_b64.unwrap())
        .unwrap();
    let native: Value = serde_json::from_slice(&native).unwrap();
    assert_eq!(native["token"]["refresh_token"], "synthetic-refresh");
}
#[test]
fn profile_save_creates_unique_id_and_stores_secret_only_in_vault() {
    let p = TestPlatform::new();
    let record = profile::save(
        &p,
        &LoginInput::default(),
        &user(),
        &bundle(),
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(record.id.starts_with("ag-person-example.invalid"));
    assert_eq!(record.kind, ProfileKind::Account);
    assert_eq!(record.connection["native_project_policy"], "consumer");
    assert!(p.secret("antigravity", &record.id).is_some());
    let text = serde_json::to_string(&record).unwrap();
    assert!(!text.contains("synthetic-refresh"));
    let second = profile::save(
        &p,
        &LoginInput::default(),
        &user(),
        &bundle(),
        &BTreeMap::new(),
    )
    .unwrap();
    assert_ne!(record.id, second.id);
}
#[test]
fn reauthorization_refuses_different_identity_and_preserves_old_secret() {
    let p = TestPlatform::new();
    let repo = ProfileRepository::new(p.config_root());
    let old = ProfileRecord {
        id: "saved".into(),
        service: "antigravity".into(),
        name: "Saved".into(),
        kind: ProfileKind::Account,
        account: Some(AccountIdentity {
            profile_id: "saved".into(),
            subject: Some("original-subject".into()),
            email: Some("old@example.invalid".into()),
            workspace_id: None,
        }),
        connection: BTreeMap::new(),
        secret_ref: Some("saved".into()),
    };
    repo.save(&old).unwrap();
    p.store_secret(&secret::namespace("antigravity"), "saved", b"old-secret")
        .unwrap();
    let input = LoginInput {
        id: "saved".into(),
        name: "".into(),
        replace: true,
    };
    assert!(
        profile::save(&p, &input, &user(), &bundle(), &BTreeMap::new())
            .unwrap_err()
            .contains("其他账号")
    );
    assert_eq!(p.secret("antigravity", "saved").unwrap(), b"old-secret");
    assert_eq!(repo.load("antigravity", "saved").unwrap().unwrap(), old);
}
#[test]
fn save_rejects_bundle_email_mismatch_before_vault_write() {
    let p = TestPlatform::new();
    let mut b = bundle();
    b.email = "other@example.invalid".into();
    assert!(profile::save(&p, &LoginInput::default(), &user(), &b, &BTreeMap::new()).is_err());
    assert!(p.vault.lock().unwrap().is_empty());
}
#[test]
fn headless_staging_is_private_and_cleanup_removes_credentials() {
    let p = TestPlatform::new();
    let stage = headless::Staging::new(&p.config_root()).unwrap();
    let root = stage.root.clone();
    let gemini = stage
        .prepare(&token(), "person@example.invalid", &BTreeMap::new())
        .unwrap();
    assert!(gemini.join("oauth_creds.json").is_file());
    assert!(gemini.join("jetski-standalone-oauth-token").is_file());
    stage.cleanup().unwrap();
    assert!(!root.exists());
}
#[test]
fn headless_command_uses_private_home_and_only_selected_enterprise_project() {
    let p = TestPlatform::new();
    let stage = headless::Staging::new(&p.config_root()).unwrap();
    let gemini = stage
        .prepare(&token(), "person@example.invalid", &BTreeMap::new())
        .unwrap();
    let mut project = BTreeMap::new();
    project.insert("enterpriseGcpProjectId".into(), "fixture-project".into());
    let command = headless::command(
        std::path::Path::new("language_server"),
        &stage.root,
        &gemini,
        "csrf-fixture",
        &project,
    );
    let args: Vec<_> = command
        .get_args()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert!(args.contains(&"--standalone".into()));
    assert!(args.contains(&"--headless".into()));
    assert!(args.contains(&"--google_cloud_project=fixture-project".into()));
    assert_eq!(
        command
            .get_envs()
            .find(|(k, _)| *k == "HOME")
            .and_then(|(_, v)| v)
            .unwrap(),
        stage.root.as_os_str()
    );
}
#[test]
fn headless_port_parser_ignores_unrelated_and_invalid_lines() {
    assert_eq!(
        headless::port_from_line("listening on random port at 43210 for HTTPS (gRPC)"),
        Some(43210)
    );
    assert_eq!(
        headless::port_from_line("listening on random port at 0 for HTTPS (gRPC)"),
        None
    );
    assert_eq!(headless::port_from_line("random 43210"), None);
}
#[test]
fn callback_path_and_state_are_strict_for_antigravity_flow() {
    use crate::codex_accounts::protocol::Callback;
    let good="GET /oauth-callback?state=state-fixture&code=code-fixture HTTP/1.1\r\nHost: localhost:43210\r\n\r\n";
    assert!(matches!(
        protocol::callback_at(good, "state-fixture", 43210, "/oauth-callback"),
        Callback::Code(_)
    ));
    let wrong = good.replace("state-fixture", "wrong");
    assert!(matches!(
        protocol::callback_at(&wrong, "state-fixture", 43210, "/oauth-callback"),
        Callback::Ignore(400)
    ));
    assert!(matches!(
        protocol::callback_at(good, "state-fixture", 43210, "/auth/callback"),
        Callback::Ignore(404)
    ));
}
#[test]
fn cancel_without_session_returns_expired_instead_of_touching_other_state() {
    assert!(cancel("missing-session".into()).is_err());
}
