use super::*;
use crate::{
    core::{secret, ProfileKind},
    native_test_support::TestPlatform,
};
use std::{collections::BTreeMap, fs, sync::atomic::Ordering};
fn paths(p: &TestPlatform, s: &str) -> Paths {
    Paths {
        home: p.root.join(s),
        global: p.root.join(s).join(".claude.json"),
        marker: ProfileRepository::new(p.config_root())
            .active_marker(s)
            .unwrap(),
    }
}
fn write(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}
fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn profile(p: &TestPlatform, service: &str, kind: ProfileKind) -> ProfileRecord {
    let record = ProfileRecord {
        id: "saved".into(),
        name: "Saved".into(),
        service: service.into(),
        kind,
        account: None,
        connection: BTreeMap::new(),
        secret_ref: Some("saved".into()),
    };
    ProfileRepository::new(p.config_root())
        .save(&record)
        .unwrap();
    p.store_secret(&secret::namespace(service), "saved", b"saved-secret")
        .unwrap();
    record
}
#[test]
fn codex_reset_preserves_unrelated_tables_and_removes_route() {
    let bytes=b"# user comment\nmodel_provider='custom'\npreferred_auth_method='apikey'\nmodel_catalog_json='old.json'\nmodel='my-model'\n[model_providers.codex_tool_api]\nbase_url='http://old'\n[model_providers.custom]\nbase_url='https://keep'\n[mcp_servers.test]\ncommand='keep'\n";
    let out = String::from_utf8(codex::reset_config(Some(bytes)).unwrap()).unwrap();
    let doc: toml_edit::DocumentMut = out.parse().unwrap();
    assert!(!doc.contains_key("model_provider"));
    assert!(!doc.contains_key("model_catalog_json"));
    assert_eq!(doc["model"].as_str(), Some("my-model"));
    assert!(doc["model_providers"].get("codex_tool_api").is_none());
    assert_eq!(
        doc["model_providers"]["custom"]["base_url"].as_str(),
        Some("https://keep")
    );
    assert!(out.contains("# user comment"));
    assert_eq!(doc["mcp_servers"]["test"]["command"].as_str(), Some("keep"));
}
#[test]
fn codex_clear_preserves_saved_profiles_and_chat_files() {
    let p = TestPlatform::new();
    let x = paths(&p, "codex");
    profile(&p, "codex", ProfileKind::Account);
    write(
        &x.home.join("auth.json"),
        &json!({"tokens":{"access_token":"fixture-live"}}),
    );
    let chat = p.write("codex/sessions/chat.jsonl", b"chat untouched");
    write(
        &x.marker,
        &json!({"account_profile":"saved","api_profile":null}),
    );
    let edits = codex::plan(&x, Lane::Account).unwrap();
    let report = commit(&p, "codex", &edits, &Value::Null).unwrap();
    assert!(report.backup_ref.is_some());
    assert!(!x.home.join("auth.json").exists());
    assert!(!x.marker.exists());
    assert_eq!(fs::read(chat).unwrap(), b"chat untouched");
    assert_eq!(p.secret("codex", "saved").unwrap(), b"saved-secret");
    assert!(ProfileRepository::new(p.config_root())
        .load("codex", "saved")
        .unwrap()
        .is_some());
    assert!(!serde_json::to_string(&report)
        .unwrap()
        .contains("fixture-live"));
}
#[test]
fn codex_clear_refuses_to_erase_the_other_lane() {
    let p = TestPlatform::new();
    let x = paths(&p, "codex");
    for lane in [Lane::Account, Lane::Api] {
        write(
            &x.marker,
            &json!({"account_profile":"saved","api_profile":"saved-api"}),
        );
        assert!(codex::plan(&x, lane).is_err());
    }
}
#[test]
fn malformed_config_refuses_before_removing_auth() {
    let p = TestPlatform::new();
    let x = paths(&p, "codex");
    write(&x.home.join("auth.json"), &json!({"token":"keep"}));
    fs::write(x.home.join("config.toml"), "[broken").unwrap();
    assert!(codex::plan(&x, Lane::Account).is_err());
    assert_eq!(read(&x.home.join("auth.json"))["token"], "keep");
}
#[test]
fn vault_backup_failure_leaves_live_files_unchanged() {
    let p = TestPlatform::new();
    let x = paths(&p, "codex");
    write(&x.home.join("auth.json"), &json!({"token":"keep"}));
    let edits = codex::plan(&x, Lane::Account).unwrap();
    p.fail_store.store(true, Ordering::SeqCst);
    assert!(commit(&p, "codex", &edits, &Value::Null).is_err());
    assert_eq!(read(&x.home.join("auth.json"))["token"], "keep");
}
#[test]
fn claude_api_clear_keeps_account_and_session_controls() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    profile(&p, "claude", ProfileKind::Account);
    write(&x.marker, &json!({"profile_id":"saved"}));
    let settings = json!({"env":{"ANTHROPIC_BASE_URL":"https://old","ANTHROPIC_API_KEY":"fixture-api","ANTHROPIC_DEFAULT_OPUS_MODEL_DESCRIPTION":"old","ANTHROPIC_MODEL":"session-model","ANTHROPIC_REASONING_MODEL":"reason","CLAUDE_CODE_EFFORT_LEVEL":"max","CLAUDE_CODE_MAX_CONTEXT_TOKENS":"200000","KEEP":"yes"},"apiKeyHelper":"old","fallbackModel":"old","effortLevel":"high","fastMode":true,"hooks":{"keep":true}});
    write(&x.home.join("settings.json"), &settings);
    write(
        &x.home.join(".credentials.json"),
        &json!({"claudeAiOauth":{"accessToken":"fixture"}}),
    );
    claude::clear_at(&p, &x, Lane::Api, None).unwrap();
    let after = read(&x.home.join("settings.json"));
    assert!(after["env"].get("ANTHROPIC_API_KEY").is_none());
    assert_eq!(after["env"]["ANTHROPIC_MODEL"], "session-model");
    assert_eq!(after["env"]["CLAUDE_CODE_EFFORT_LEVEL"], "max");
    assert_eq!(after["env"]["CLAUDE_CODE_MAX_CONTEXT_TOKENS"], "200000");
    assert_eq!(after["fastMode"], true);
    assert!(after.get("apiKeyHelper").is_none());
    assert_eq!(read(&x.marker)["profile_id"], "saved");
    assert!(x.home.join(".credentials.json").exists());
}
#[test]
fn claude_account_clear_keeps_api_mcp_secrets_and_other_metadata() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    profile(&p, "claude", ProfileKind::Api);
    write(&x.marker, &json!({"profile_id":"saved"}));
    write(
        &x.home.join("settings.json"),
        &json!({"env":{"ANTHROPIC_AUTH_TOKEN":"keep-api","CLAUDE_CODE_OAUTH_TOKEN":"remove"},"apiKeyHelper":"keep-helper"}),
    );
    write(
        &x.home.join(".credentials.json"),
        &json!({"claudeAiOauth":{"accessToken":"remove"},"mcpOAuth":{"keep":"value"}}),
    );
    write(
        &x.global,
        &json!({"oauthAccount":{"email":"fixture@test.invalid"},"projects":{"keep":true}}),
    );
    claude::clear_at(&p, &x, Lane::Account, None).unwrap();
    assert_eq!(
        read(&x.home.join("settings.json"))["env"]["ANTHROPIC_AUTH_TOKEN"],
        "keep-api"
    );
    assert_eq!(
        read(&x.home.join(".credentials.json")),
        json!({"mcpOAuth":{"keep":"value"}})
    );
    assert!(read(&x.global).get("oauthAccount").is_none());
    assert_eq!(read(&x.global)["projects"]["keep"], true);
    assert!(x.marker.exists());
}
#[test]
fn claude_account_marker_is_cleared_but_profile_remains() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    profile(&p, "claude", ProfileKind::Account);
    write(&x.marker, &json!({"profile_id":"saved"}));
    write(
        &x.home.join(".credentials.json"),
        &json!({"claudeAiOauth":{"accessToken":"fixture"}}),
    );
    claude::clear_at(&p, &x, Lane::Account, None).unwrap();
    assert!(!x.marker.exists());
    assert!(!x.home.join(".credentials.json").exists());
    assert_eq!(p.secret("claude", "saved").unwrap(), b"saved-secret");
}
#[test]
fn claude_keychain_clears_only_oauth_inside_selected_entry() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    let slot = claude::KeychainSlot {
        service: "Claude Code-credentials-fixture".into(),
        account: "test-user".into(),
    };
    p.store_secret(
        &slot.service,
        &slot.account,
        &serde_json::to_vec(
            &json!({"claudeAiOauth":{"accessToken":"remove"},"mcpOAuth":{"keep":true}}),
        )
        .unwrap(),
    )
    .unwrap();
    p.store_secret(
        "Claude Code-credentials",
        "test-user",
        b"untouched-other-login",
    )
    .unwrap();
    claude::clear_at(&p, &x, Lane::Account, Some(&slot)).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(
            &p.load_secret(&slot.service, &slot.account)
                .unwrap()
                .unwrap()
        )
        .unwrap(),
        json!({"mcpOAuth":{"keep":true}})
    );
    assert_eq!(
        p.load_secret("Claude Code-credentials", "test-user")
            .unwrap()
            .unwrap(),
        b"untouched-other-login"
    );
}
#[test]
fn malformed_keychain_does_not_clear_valid_file() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    let slot = claude::KeychainSlot {
        service: "test-keychain".into(),
        account: "test".into(),
    };
    p.store_secret(&slot.service, &slot.account, b"invalid JSON")
        .unwrap();
    write(
        &x.home.join(".credentials.json"),
        &json!({"claudeAiOauth":{"accessToken":"keep"}}),
    );
    assert!(claude::clear_at(&p, &x, Lane::Account, Some(&slot)).is_err());
    assert!(x.home.join(".credentials.json").exists());
}
#[test]
fn import_preserves_settings_and_uses_native_helper_without_plaintext_key() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    write(
        &x.home.join("settings.json"),
        &json!({"env":{"ANTHROPIC_BASE_URL":"https://example.invalid","ANTHROPIC_AUTH_TOKEN":"fixture-import","ANTHROPIC_DEFAULT_OPUS_MODEL":"gateway-model","ANTHROPIC_MODEL":"session-model","KEEP":"yes"},"effortLevel":"high","hooks":{"keep":true}}),
    );
    let report = claude::import_at(
        &p,
        &x,
        ImportInput {
            id: "new-api".into(),
            name: "Imported".into(),
        },
    )
    .unwrap();
    let record = report.profile.unwrap();
    assert_eq!(p.secret("claude", "new-api").unwrap(), b"fixture-import");
    assert!(!serde_json::to_string(&record)
        .unwrap()
        .contains("fixture-import"));
    assert!(!record.connection.contains_key("ANTHROPIC_MODEL"));
    assert_eq!(
        record.connection["ANTHROPIC_DEFAULT_OPUS_MODEL"],
        "gateway-model"
    );
    let live = read(&x.home.join("settings.json"));
    assert_eq!(live["env"]["ANTHROPIC_MODEL"], "session-model");
    assert_eq!(live["hooks"]["keep"], true);
    assert!(live["env"].get("ANTHROPIC_AUTH_TOKEN").is_none());
    assert_eq!(
        live["apiKeyHelper"].as_str(),
        Some(
            crate::providers::claude::helper_command("new-api")
                .unwrap()
                .as_str()
        )
    );
    assert!(live["apiKeyHelper"]
        .as_str()
        .unwrap()
        .contains("credential-helper"));
}
#[test]
fn import_never_executes_unknown_helper_or_overwrites_existing_profile() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    profile(&p, "claude", ProfileKind::Account);
    write(
        &x.home.join("settings.json"),
        &json!({"apiKeyHelper":"must-not-execute"}),
    );
    for id in ["saved", "new"] {
        assert!(claude::import_at(
            &p,
            &x,
            ImportInput {
                id: id.into(),
                name: id.into()
            }
        )
        .is_err());
    }
    assert_eq!(p.secret("claude", "saved").unwrap(), b"saved-secret");
}
#[test]
fn import_can_copy_its_own_native_api_helper_without_executing_it() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    profile(&p, "claude", ProfileKind::Api);
    write(&x.marker, &json!({"profile_id":"saved"}));
    write(
        &x.home.join("settings.json"),
        &json!({"apiKeyHelper":crate::providers::claude::helper_command("saved").unwrap(),"env":{"ANTHROPIC_BASE_URL":"https://example.invalid"}}),
    );
    claude::import_at(
        &p,
        &x,
        ImportInput {
            id: "copy".into(),
            name: "Copy".into(),
        },
    )
    .unwrap();
    assert_eq!(p.secret("claude", "copy").unwrap(), b"saved-secret");
}
#[test]
fn import_vault_failure_leaves_original_configuration() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    let value = json!({"env":{"ANTHROPIC_AUTH_TOKEN":"must-stay"}});
    write(&x.home.join("settings.json"), &value);
    p.fail_store.store(true, Ordering::SeqCst);
    assert!(claude::import_at(
        &p,
        &x,
        ImportInput {
            id: "new".into(),
            name: "New".into()
        }
    )
    .is_err());
    assert_eq!(read(&x.home.join("settings.json")), value);
    assert!(ProfileRepository::new(p.config_root())
        .load("claude", "new")
        .unwrap()
        .is_none());
}
#[test]
fn empty_claude_clear_does_not_create_account_files() {
    let p = TestPlatform::new();
    let x = paths(&p, "claude");
    claude::clear_at(&p, &x, Lane::Account, None).unwrap();
    assert!(!x.home.join(".credentials.json").exists());
    assert!(!x.global.exists());
    assert!(!x.marker.exists());
}

#[test]
fn keychain_service_isolated_directory_hash_never_falls_back_to_default() {
    assert_eq!(claude::keychain_service(None), "Claude Code-credentials");
    assert_eq!(
        claude::keychain_service(Some("abc")),
        "Claude Code-credentials-ba7816bf"
    );
    assert_ne!(
        claude::keychain_service(Some("/home/test/.claude")),
        claude::keychain_service(None)
    );
}
