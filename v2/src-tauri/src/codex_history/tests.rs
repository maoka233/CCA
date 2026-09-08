use super::*;
use crate::native_test_support::TestPlatform;
fn setup(p: &TestPlatform) -> Connection {
    let connection = Connection::open(p.root.join("state_5.sqlite")).unwrap();
    connection.execute_batch("create table threads(id text primary key, rollout_path text, model_provider text, cwd text, archived integer default 0, has_user_event integer default 0, model text, reasoning_effort text, updated_at integer)").unwrap();
    connection
}
fn add(
    p: &TestPlatform,
    db: &Connection,
    id: &str,
    provider: &str,
    archived: bool,
    user: bool,
) -> PathBuf {
    let header = json!({"type":"session_meta","payload":{"id":id,"model_provider":provider,"model":"history-model","reasoning_effort":"xhigh"}});
    let path = p.write(
        &format!("sessions/{id}.jsonl"),
        format!(
            "{header}\n{}\n",
            json!({"type":"response_item","payload":{"role":"user","content":"synthetic chat"}})
        )
        .as_bytes(),
    );
    db.execute(
        "insert into threads values(?1,?2,?3,?4,?5,?6,'history-model','xhigh',100)",
        rusqlite::params![
            id,
            path.to_str().unwrap(),
            provider,
            p.root.join("work").to_str().unwrap(),
            archived as i64,
            user as i64
        ],
    )
    .unwrap();
    path
}
#[test]
fn hidden_provider_user_flags_and_project_index_are_recovered_without_model_changes() {
    let p = TestPlatform::new();
    let db = setup(&p);
    let path = add(&p, &db, "hidden", "old", false, false);
    let archived = add(&p, &db, "archived", "old", true, true);
    let before_archived = fs::read(&archived).unwrap();
    let report = repair(&p.root, &p.root.join("backups"), "openai");
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(
        (
            report.provider_rows_changed,
            report.rollout_files_changed,
            report.user_event_rows_changed,
            report.project_assignments_added
        ),
        (1, 1, 1, 1)
    );
    let row:(String,i64,String,String)=db.query_row("select model_provider,has_user_event,model,reasoning_effort from threads where id='hidden'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!(
        row,
        ("openai".into(), 1, "history-model".into(), "xhigh".into())
    );
    assert_eq!(fs::read(archived).unwrap(), before_archived);
    let first: Value =
        serde_json::from_str(fs::read_to_string(path).unwrap().lines().next().unwrap()).unwrap();
    assert_eq!(first["payload"]["model_provider"], "openai");
    let snapshot = Connection::open(
        Path::new(report.backup_path.as_ref().unwrap()).join("databases/0.sqlite"),
    )
    .unwrap();
    let old: String = snapshot
        .query_row(
            "select model_provider from threads where id='hidden'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old, "old");
    let index: Value =
        serde_json::from_slice(&fs::read(p.root.join(".codex-global-state.json")).unwrap())
            .unwrap();
    assert!(index["thread-project-assignments"].get("hidden").is_some());
    assert!(index["thread-project-assignments"]
        .get("archived")
        .is_none());
    let again = repair(&p.root, &p.root.join("backups"), "openai");
    assert!(again.warnings.is_empty());
    assert_eq!(
        (
            again.provider_rows_changed,
            again.rollout_files_changed,
            again.user_event_rows_changed,
            again.project_assignments_added
        ),
        (0, 0, 0, 0)
    );
    assert!(again.backup_path.is_none());
}
#[test]
fn missing_rollout_is_counted_but_existing_corrupt_rollout_is_not_overwritten() {
    let p = TestPlatform::new();
    let db = setup(&p);
    let missing = add(&p, &db, "missing", "old", false, true);
    fs::remove_file(&missing).unwrap();
    let broken = add(&p, &db, "broken", "old", false, false);
    fs::write(&broken, b"invalid-metadata\n").unwrap();
    let report = repair(&p.root, &p.root.join("backups"), "openai");
    assert_eq!(report.missing_rollout_files, 1);
    assert_eq!(report.provider_rows_changed, 1);
    assert!(!report.warnings.is_empty());
    assert_eq!(fs::read(broken).unwrap(), b"invalid-metadata\n");
    assert!(!missing.exists());
    let provider: String = db
        .query_row(
            "select model_provider from threads where id='broken'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(provider, "old");
}
#[test]
fn sql_failure_restores_rewritten_rollout_and_reports_failure() {
    let p = TestPlatform::new();
    let db = setup(&p);
    let path = add(&p, &db, "blocked", "old", false, true);
    let original = fs::read(&path).unwrap();
    db.execute_batch("create trigger stop_update before update on threads begin select raise(FAIL,'synthetic write rejection'); end;").unwrap();
    let report = repair(&p.root, &p.root.join("backups"), "openai");
    assert_eq!(report.provider_rows_changed, 0);
    assert_eq!(report.rollout_files_changed, 0);
    assert!(!report.warnings.is_empty());
    assert_eq!(fs::read(path).unwrap(), original);
    let provider: String = db
        .query_row("select model_provider from threads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(provider, "old");
}
#[test]
fn backup_failure_does_not_modify_database_or_rollout() {
    let p = TestPlatform::new();
    let db = setup(&p);
    let path = add(&p, &db, "kept", "old", false, false);
    let original = fs::read(&path).unwrap();
    let blocked = p.write("backups", b"not-directory");
    let report = repair(&p.root, &blocked, "openai");
    assert!(!report.warnings.is_empty());
    assert_eq!(fs::read(path).unwrap(), original);
    let provider: String = db
        .query_row("select model_provider from threads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(provider, "old");
}
#[test]
fn sqlite_backup_includes_uncheckpointed_wal_transactions() {
    let p = TestPlatform::new();
    let db = setup(&p);
    db.execute_batch("pragma journal_mode=WAL; pragma wal_autocheckpoint=0;")
        .unwrap();
    add(&p, &db, "wal-only", "old", false, true);
    let report = repair(&p.root, &p.root.join("backups"), "openai");
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let backup = Connection::open(
        Path::new(report.backup_path.as_ref().unwrap()).join("databases/0.sqlite"),
    )
    .unwrap();
    let value: String = backup
        .query_row(
            "select model_provider from threads where id='wal-only'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(value, "old");
}
#[test]
fn existing_projectless_assignments_and_user_index_keys_are_preserved() {
    let p = TestPlatform::new();
    let db = setup(&p);
    add(&p, &db, "manual", "old", false, true);
    add(&p, &db, "projectless", "old", false, true);
    add(&p, &db, "new", "old", false, true);
    let state = json!({"thread-project-assignments":{"manual":{"chosen":"user"}},"projectless-thread-ids":["projectless"],"user-settings":{"keep":true}});
    p.write(".codex-global-state.json", state.to_string().as_bytes());
    let report = repair(&p.root, &p.root.join("backups"), "openai");
    assert_eq!(report.project_assignments_added, 1);
    let saved: Value =
        serde_json::from_slice(&fs::read(p.root.join(".codex-global-state.json")).unwrap())
            .unwrap();
    assert_eq!(
        saved["thread-project-assignments"]["manual"],
        state["thread-project-assignments"]["manual"]
    );
    assert!(saved["thread-project-assignments"]
        .get("projectless")
        .is_none());
    assert_eq!(saved["user-settings"], state["user-settings"]);
}
#[test]
fn old_schema_without_user_event_or_archived_columns_is_supported() {
    let p = TestPlatform::new();
    let db = Connection::open(p.root.join("state.sqlite")).unwrap();
    db.execute_batch(
        "create table threads(id text primary key,rollout_path text,model_provider text,cwd text)",
    )
    .unwrap();
    let path=p.write("sessions/old.jsonl",b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"old\",\"model_provider\":\"legacy\"}}\n{\"payload\":{\"type\":\"user_message\"}}\n");
    db.execute(
        "insert into threads values('old',?1,'legacy',?2)",
        rusqlite::params![
            path.to_str().unwrap(),
            p.root.join("work").to_str().unwrap()
        ],
    )
    .unwrap();
    let report = repair(&p.root, &p.root.join("backups"), "openai");
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.provider_rows_changed, 1);
    assert_eq!(report.user_event_rows_changed, 0);
    assert_eq!(report.project_assignments_added, 1);
}
#[test]
fn invalid_global_index_remains_untouched_with_an_explicit_warning() {
    let p = TestPlatform::new();
    let db = setup(&p);
    add(&p, &db, "one", "old", false, true);
    let path = p.write(".codex-global-state.json", b"not-json-secret-must-not-echo");
    let report = repair(&p.root, &p.root.join("backups"), "openai");
    assert_eq!(report.provider_rows_changed, 1);
    assert_eq!(report.project_assignments_added, 0);
    assert!(report.warnings.iter().any(|s| s.contains("项目索引")));
    assert!(!report.warnings.join(" ").contains("must-not-echo"));
    assert_eq!(fs::read(path).unwrap(), b"not-json-secret-must-not-echo");
}
