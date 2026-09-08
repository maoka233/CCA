//! Offline native conversation visibility recovery used after a newly added Codex account.
//! Called only inside the existing stopped-desktop activation lifecycle.
mod projects;
mod rollout;
#[cfg(test)]
mod tests;
use crate::native_files::{self, Edit};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
static REPAIR_LOCK: Mutex<()> = Mutex::new(());
#[derive(Clone, Deserialize, Serialize)]
struct Thread {
    id: String,
    rollout: String,
    provider: String,
    cwd: String,
    archived: bool,
    has_user_event: bool,
}
#[derive(Default, Serialize)]
pub struct Report {
    pub provider_rows_changed: usize,
    pub rollout_files_changed: usize,
    pub missing_rollout_files: usize,
    pub user_event_rows_changed: usize,
    pub project_assignments_added: usize,
    pub project_roots_added: usize,
    pub backup_path: Option<String>,
    pub warnings: Vec<String>,
}
struct Database {
    path: PathBuf,
    connection: Connection,
    rows: Vec<Thread>,
    user_column: bool,
}
fn normalize(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        "openai".into()
    } else {
        value.into()
    }
}
fn database(path: PathBuf) -> Result<Database, String> {
    if fs::symlink_metadata(&path)
        .map_err(|e| e.to_string())?
        .file_type()
        .is_symlink()
    {
        return Err("会话数据库是链接，未修改。".into());
    }
    let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| format!("无法打开会话数据库：{e}"))?;
    connection
        .busy_timeout(Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    let columns: BTreeSet<String> = {
        let mut query = connection
            .prepare("pragma table_info(threads)")
            .map_err(|e| e.to_string())?;
        let result = query
            .query_map([], |r| r.get(1))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        result
    };
    if columns.is_empty() {
        return Ok(Database {
            path,
            connection,
            rows: Vec::new(),
            user_column: false,
        });
    }
    if !["id", "model_provider", "rollout_path"]
        .iter()
        .all(|name| columns.contains(*name))
    {
        return Err("会话数据库结构不支持当前修复，原数据库未修改。".into());
    }
    let field = |name: &str, default: &str| {
        if columns.contains(name) {
            format!("coalesce({name},{default})")
        } else {
            default.into()
        }
    };
    let sql=format!("select id,coalesce(rollout_path,''),coalesce(model_provider,''),{},{},{} from threads order by {}",field("cwd","''"),field("archived","0"),field("has_user_event","0"),if columns.contains("updated_at"){"updated_at desc,id"}else{"id"});
    let rows = {
        let mut query = connection.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = query
            .query_map([], |r| {
                Ok(Thread {
                    id: r.get(0)?,
                    rollout: r.get(1)?,
                    provider: normalize(&r.get::<_, String>(2)?),
                    cwd: r.get(3)?,
                    archived: r.get::<_, i64>(4)? != 0,
                    has_user_event: r.get::<_, i64>(5)? != 0,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        rows
    };
    Ok(Database {
        path,
        connection,
        rows,
        user_column: columns.contains("has_user_event"),
    })
}
fn backup_database(connection: &Connection, path: &Path) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    let mut destination = Connection::open(path).map_err(|e| e.to_string())?;
    let result = (|| {
        let backup = rusqlite::backup::Backup::new(connection, &mut destination)
            .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match backup.step(128).map_err(|e| e.to_string())? {
                rusqlite::backup::StepResult::Done => return Ok(()),
                _ if Instant::now() >= deadline => {
                    return Err("会话数据库备份超时，没有写入此数据库。".into())
                }
                _ => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    })();
    drop(destination);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}
fn private_directory(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(())
}
pub fn repair(home: &Path, backups: &Path, provider: &str) -> Report {
    let mut report = Report::default();
    let Ok(_guard) = REPAIR_LOCK.lock() else {
        report
            .warnings
            .push("会话修复锁不可用，本次未恢复隐藏会话。".into());
        return report;
    };
    let provider = normalize(provider);
    let root = backups.join(format!("native-switch-{}", uuid::Uuid::new_v4()));
    let mut project_rows = Vec::new();
    let mut manifest_rows = Vec::new();
    let dbs = crate::providers::codex_sessions::state_db_paths(home);
    for (db_index, db_path) in dbs.into_iter().enumerate() {
        let mut db = match database(db_path) {
            Ok(db) => db,
            Err(error) => {
                report.warnings.push(error);
                continue;
            }
        };
        let db_backup = root.join("databases").join(format!("{db_index}.sqlite"));
        for row in &mut db.rows {
            let hidden = !row.archived && row.provider != provider;
            // Existing user flags avoid reading complete bodies. Hidden rows still validate the header.
            if !hidden && row.has_user_event {
                project_rows.push(row.clone());
                continue;
            }
            let observed = match rollout::inspect(home, &row.rollout, &row.id, row.has_user_event) {
                Ok(value) => value,
                Err(error) => {
                    report.warnings.push(format!("会话 {}：{error}", row.id));
                    project_rows.push(row.clone());
                    continue;
                }
            };
            let user_changed = db.user_column && !row.has_user_event && observed.has_user_event;
            if !hidden && !user_changed {
                row.has_user_event = observed.has_user_event;
                project_rows.push(row.clone());
                continue;
            }
            if let Err(error) =
                private_directory(&root).and_then(|_| backup_database(&db.connection, &db_backup))
            {
                report.warnings.push(format!("会话数据库备份失败：{error}"));
                break;
            }
            report.backup_path = Some(root.display().to_string());
            let change = if hidden {
                if let Some(path) = observed.path.as_deref() {
                    match rollout::update(path, &row.id, &provider, &root) {
                        Ok(change) => Some(change),
                        Err(error) => {
                            report.warnings.push(format!("会话 {}：{error}", row.id));
                            project_rows.push(row.clone());
                            continue;
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            };
            let update = (|| {
                let transaction = db.connection.transaction().map_err(|e| e.to_string())?;
                if hidden {
                    let n=transaction.execute("update threads set model_provider=?1 where id=?2 and coalesce(archived,0)=0",rusqlite::params![provider,row.id]).or_else(|error|{
                    // Some older schemas have no archived column; their rows are treated as active.
                    if error.to_string().contains("no such column: archived"){transaction.execute("update threads set model_provider=?1 where id=?2",rusqlite::params![provider,row.id])}else{Err(error)}
                }).map_err(|e|e.to_string())?;
                    if n == 0 {
                        return Err("会话记录在修复期间已变化".into());
                    }
                }
                if user_changed {
                    transaction
                        .execute("update threads set has_user_event=1 where id=?1", [&row.id])
                        .map_err(|e| e.to_string())?;
                }
                transaction.commit().map_err(|e| e.to_string())
            })();
            if let Err(error) = update {
                if let Some(change) = &change {
                    if let Err(rollback) = rollout::restore(change) {
                        report
                            .warnings
                            .push(format!("会话 {} 回滚失败：{rollback}", row.id));
                    }
                }
                report
                    .warnings
                    .push(format!("会话 {} 数据库更新失败：{error}", row.id));
                project_rows.push(row.clone());
                continue;
            }
            manifest_rows.push(json!({"thread_id":row.id,"source_database":db.path.display().to_string(),"database_backup":db_backup.display().to_string(),"rollout_path":row.rollout,"previous_provider":row.provider,"previous_user_event":row.has_user_event,"rollout_backup":change.as_ref().filter(|c|c.changed).map(|c|c.backup.display().to_string())}));
            if hidden {
                row.provider = provider.clone();
                report.provider_rows_changed += 1;
                if observed.path.is_none() {
                    report.missing_rollout_files += 1;
                }
            }
            if change.as_ref().is_some_and(|c| c.changed) {
                report.rollout_files_changed += 1;
            }
            if user_changed {
                report.user_event_rows_changed += 1;
            }
            row.has_user_event = observed.has_user_event;
            project_rows.push(row.clone());
        }
    }
    let index = home.join(".codex-global-state.json");
    let plan = (|| {
        let before = native_files::read(&index)?;
        let state = native_files::json(before.as_deref())?;
        let (state, assignments, roots) =
            projects::plan(state, &project_rows, &provider, cfg!(windows))?;
        if assignments == 0 && roots == 0 {
            return Ok((0, 0));
        }
        private_directory(&root)?;
        if let Some(bytes) = &before {
            crate::core::repository::atomic_write(&root.join("global-state-before.json"), bytes)
                .map_err(|e| e.to_string())?;
        }
        let after = serde_json::to_vec_pretty(&state).map_err(|e| e.to_string())?;
        native_files::commit(&[Edit {
            path: index,
            before,
            after: Some(after),
        }])?;
        Ok::<_, String>((assignments, roots))
    })();
    match plan {
        Ok((assignments, roots)) => {
            report.project_assignments_added = assignments;
            report.project_roots_added = roots;
            if assignments > 0 || roots > 0 {
                report.backup_path = Some(root.display().to_string());
            }
        }
        Err(error) => report.warnings.push(format!("项目索引未修复：{error}")),
    };
    if report.backup_path.is_some() {
        let manifest = json!({"schema_version":1,"purpose":"native Codex conversation visibility recovery","provider":provider,"rows":manifest_rows,"report":&report});
        if let Err(error) = crate::core::repository::atomic_write(
            &root.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
        ) {
            report.warnings.push(format!("备份清单写入失败：{error}"));
        }
    }
    report
}
