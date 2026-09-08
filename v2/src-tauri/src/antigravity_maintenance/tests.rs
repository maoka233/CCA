use super::*;
use crate::native_test_support::TestPlatform;
use std::sync::atomic::Ordering;
fn app(p: &TestPlatform) -> PathBuf {
    let app = p.root.join("Antigravity");
    fs::create_dir_all(app.join("User/globalStorage")).unwrap();
    app
}
fn db_fixture(path: &Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE ItemTable(key TEXT PRIMARY KEY,value); INSERT INTO ItemTable VALUES ('chat.session',X'001122'),('machineid','keep-machine'),('telemetry.id','keep-telemetry'),('custom.setting',NULL);").unwrap();
    for key in DB_KEYS {
        conn.execute(
            "INSERT INTO ItemTable(key,value) VALUES (?1,'fixture-auth')",
            [key],
        )
        .unwrap();
    }
    conn
}
fn value(path: &Path, key: &str) -> Option<rusqlite::types::Value> {
    let c = Connection::open(path).unwrap();
    use rusqlite::OptionalExtension;
    c.query_row("SELECT value FROM ItemTable WHERE key=?1", [key], |r| {
        r.get(0)
    })
    .optional()
    .unwrap()
}
#[test]
fn reset_only_removes_auth_keys_and_preserves_typed_chat_values() {
    let p = TestPlatform::new();
    let a = app(&p);
    let path = a.join("User/globalStorage/state.vscdb");
    let conn = db_fixture(&path);
    let before = preserved_digest(&conn).unwrap();
    drop(conn);
    p.write(
        "Antigravity/User/workspaceStorage/workspace/file",
        b"workspace-state",
    );
    p.write("Antigravity/User/settings.json", b"{\"theme\":\"keep\"}");
    p.write(
        "Antigravity/AccountProfiles/saved/db_items.json",
        b"saved-account",
    );
    p.write(".gemini/unrelated.json", b"keep-gemini-setting");
    p.write(".gemini/oauth_creds.json", b"fixture-token");
    p.write("Antigravity/Network/Cookies", b"fixture-cookie");
    p.write("Antigravity/Cache/entry", b"cache");
    let report = reset_at(&p, &a, &p.root, false).unwrap();
    assert_eq!(report.database_keys_cleared, 7);
    assert_eq!(report.runtime_paths_moved, 2);
    assert_eq!(report.gemini_files_cleared, 1);
    assert!(report.chat_and_settings_verified);
    assert_eq!(
        preserved_digest(&Connection::open(&path).unwrap()).unwrap(),
        before
    );
    assert_eq!(
        value(&path, "chat.session"),
        Some(rusqlite::types::Value::Blob(vec![0, 17, 34]))
    );
    assert!(value(&path, DB_KEYS[0]).is_none());
    assert!(!a.join("Network").exists());
    assert_eq!(
        fs::read(a.join("User/workspaceStorage/workspace/file")).unwrap(),
        b"workspace-state"
    );
    assert_eq!(
        fs::read(a.join("User/settings.json")).unwrap(),
        b"{\"theme\":\"keep\"}"
    );
    assert_eq!(
        fs::read(a.join("AccountProfiles/saved/db_items.json")).unwrap(),
        b"saved-account"
    );
    assert_eq!(
        fs::read(p.root.join(".gemini/unrelated.json")).unwrap(),
        b"keep-gemini-setting"
    );
    let manifest: Value = serde_json::from_slice(
        &fs::read(Path::new(&report.backup_dir).join("manifest.json")).unwrap(),
    )
    .unwrap();
    assert!(!manifest.to_string().contains("fixture-token"));
    assert!(!serde_json::to_string(&report)
        .unwrap()
        .contains("fixture-cookie"));
    assert_eq!(
        value(
            Path::new(&report.backup_dir)
                .join("state-0.sqlite")
                .as_path(),
            DB_KEYS[0]
        ),
        Some(rusqlite::types::Value::Text("fixture-auth".into()))
    );
}
#[test]
fn committed_wal_content_is_in_backup_and_retained_live() {
    let p = TestPlatform::new();
    let a = app(&p);
    let path = a.join("User/globalStorage/state.vscdb");
    let c = db_fixture(&path);
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; INSERT INTO ItemTable VALUES('chat.wal','committed-wal');").unwrap();
    let r = reset_at(&p, &a, &p.root, false).unwrap();
    assert_eq!(
        value(
            Path::new(&r.backup_dir).join("state-0.sqlite").as_path(),
            "chat.wal"
        ),
        Some(rusqlite::types::Value::Text("committed-wal".into()))
    );
    assert_eq!(
        value(&path, "chat.wal"),
        Some(rusqlite::types::Value::Text("committed-wal".into()))
    );
    drop(c);
}
#[test]
fn second_database_failure_restores_first_database_and_runtime() {
    let p = TestPlatform::new();
    let a = app(&p);
    let first = a.join("User/globalStorage/state.vscdb");
    drop(db_fixture(&first));
    let second = a.join("User/globalStorage/state.vscdb.backup");
    let c = db_fixture(&second);
    c.execute_batch("CREATE TRIGGER fail_delete BEFORE DELETE ON ItemTable BEGIN SELECT RAISE(ABORT,'injected reset failure'); END;").unwrap();
    drop(c);
    p.write("Antigravity/Network/Cookies", b"restore-cookie");
    p.write(".gemini/oauth_creds.json", b"must-stay");
    let error = reset_at(&p, &a, &p.root, false).err().unwrap();
    assert!(error.contains("回滚"));
    assert!(value(&first, DB_KEYS[0]).is_some());
    assert!(value(&second, DB_KEYS[0]).is_some());
    assert_eq!(
        fs::read(a.join("Network/Cookies")).unwrap(),
        b"restore-cookie"
    );
    assert_eq!(
        fs::read(p.root.join(".gemini/oauth_creds.json")).unwrap(),
        b"must-stay"
    );
}
#[test]
fn vault_failure_leaves_database_runtime_and_files_untouched() {
    let p = TestPlatform::new();
    let a = app(&p);
    let path = a.join("User/globalStorage/state.vscdb");
    drop(db_fixture(&path));
    p.write("Antigravity/Network/Cookies", b"keep");
    p.fail_store.store(true, Ordering::SeqCst);
    assert!(reset_at(&p, &a, &p.root, false).is_err());
    assert!(value(&path, DB_KEYS[0]).is_some());
    assert_eq!(fs::read(a.join("Network/Cookies")).unwrap(), b"keep");
}
#[test]
fn malformed_storage_aborts_before_clear() {
    let p = TestPlatform::new();
    let a = app(&p);
    let path = a.join("User/globalStorage/state.vscdb");
    drop(db_fixture(&path));
    p.write("Antigravity/User/globalStorage/storage.json", b"{broken");
    assert!(reset_at(&p, &a, &p.root, false).is_err());
    assert!(value(&path, DB_KEYS[0]).is_some());
}
#[test]
fn reset_storage_preserves_unknown_keys_and_profile_associations() {
    let p = TestPlatform::new();
    let a = app(&p);
    let mut obj = serde_json::Map::new();
    for key in STORAGE_KEYS {
        obj.insert((*key).into(), json!(true));
    }
    obj.insert("profileAssociations".into(), json!({"workspace":"keep"}));
    obj.insert("user.setting".into(), json!("keep"));
    p.write(
        "Antigravity/User/globalStorage/storage.json",
        &serde_json::to_vec(&obj).unwrap(),
    );
    reset_at(&p, &a, &p.root, false).unwrap();
    let after: Value =
        serde_json::from_slice(&fs::read(a.join("User/globalStorage/storage.json")).unwrap())
            .unwrap();
    assert_eq!(
        after,
        json!({"profileAssociations":{"workspace":"keep"},"user.setting":"keep"})
    );
}
#[test]
fn missing_client_database_does_not_create_one() {
    let p = TestPlatform::new();
    let a = app(&p);
    let r = reset_at(&p, &a, &p.root, false).unwrap();
    assert_eq!(r.database_keys_cleared, 0);
    assert!(!a.join("User/globalStorage/state.vscdb").exists());
}
#[test]
fn existing_cca_account_metadata_and_secrets_are_not_deleted() {
    let p = TestPlatform::new();
    let a = app(&p);
    p.write("cca/profiles/antigravity/saved.json", b"saved metadata");
    p.store_secret("cca.antigravity", "saved", b"saved-secret")
        .unwrap();
    let marker = ProfileRepository::new(p.config_root())
        .active_marker("antigravity")
        .unwrap();
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(&marker, b"{\"profile_id\":\"saved\"}").unwrap();
    reset_at(&p, &a, &p.root, false).unwrap();
    assert!(!marker.exists());
    assert_eq!(
        fs::read(p.root.join("cca/profiles/antigravity/saved.json")).unwrap(),
        b"saved metadata"
    );
    assert_eq!(
        p.load_secret("cca.antigravity", "saved").unwrap().unwrap(),
        b"saved-secret"
    );
}
#[cfg(unix)]
#[test]
fn symlinked_runtime_or_storage_is_not_followed() {
    let p = TestPlatform::new();
    let a = app(&p);
    let other = p.root.join("other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("keep"), b"original").unwrap();
    std::os::unix::fs::symlink(&other, a.join("Network")).unwrap();
    assert!(reset_at(&p, &a, &p.root, false).is_err());
    assert_eq!(fs::read(other.join("keep")).unwrap(), b"original");
}
