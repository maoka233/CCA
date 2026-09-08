//! Antigravity reset without Python. Only the V1 aggressive-reset allowlist is changed.
//! Database snapshots include WAL; runtime directories are moved, never recursively deleted.
use crate::{
    core::ProfileRepository,
    native_files::{self, Edit},
    platform::PlatformAdapter,
};
use rusqlite::{types::ValueRef, Connection, OpenFlags};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

#[cfg(test)]
mod tests;
static LOCK: Mutex<()> = Mutex::new(());
const DB_KEYS: &[&str] = &[
    "antigravityUnifiedStateSync.oauthToken",
    "antigravityUnifiedStateSync.userStatus",
    "antigravityUnifiedStateSync.modelCredits",
    "antigravity.profileUrl",
    "antigravityOnboarding",
    "antigravityUnifiedStateSync.browserPreferences",
    "antigravityUnifiedStateSync.enterprisePreferences",
];
const STORAGE_KEYS: &[&str] = &[
    "antigravityUnifiedStateSync.browserPreferences.hasAddedLocalhostToAllowlist",
    "antigravityUnifiedStateSync.browserPreferences.hasBrowserAllowlistMigrated",
    "antigravityUnifiedStateSync.oauthToken.hasLegacyMigrated",
    "unifiedStateSync.hasUserStatusMigrated",
    "antigravityUnifiedStateSync.seenNuxOneTimeMigration",
];
const RUNTIME: &[&str] = &[
    "Network",
    "Local Storage",
    "Session Storage",
    "blob_storage",
    "SharedStorage",
    "SharedStorage-wal",
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "Shared Dictionary",
    "DIPS",
    "DIPS-wal",
    "Local State",
    "Preferences",
    "CachedData",
    "CachedProfilesData",
    "Service Worker",
];
const GEMINI: &[&str] = &[
    ".gemini/oauth_creds.json",
    ".gemini/google_accounts.json",
    ".gemini/jetski-standalone-oauth-token",
];
const NAMED: &str = "gemini:antigravity";
#[derive(Serialize)]
pub struct ResetReport {
    pub message: String,
    pub warnings: Vec<String>,
    pub backup_ref: Option<String>,
    pub backup_dir: String,
    pub database_keys_cleared: usize,
    pub runtime_paths_moved: usize,
    pub gemini_files_cleared: usize,
    pub chat_and_settings_verified: bool,
    pub restarted: bool,
}
struct DbSnapshot {
    source: PathBuf,
    backup: PathBuf,
    preserved_digest: Vec<u8>,
    original_digest: Vec<u8>,
}
fn io(e: std::io::Error) -> String {
    format!("文件操作失败：{}", e.kind())
}
fn db(e: rusqlite::Error) -> String {
    format!("数据库操作失败：{e}")
}
fn private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(io)?;
    }
    Ok(())
}
fn plain_path(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("不通过链接重置账号：{}", path.display()))
        }
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io(e)),
    }
}
fn copy_db(source: &Path, destination: &Path) -> Result<(), String> {
    let source =
        Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(db)?;
    let mut dest = Connection::open(destination).map_err(db)?;
    rusqlite::backup::Backup::new(&source, &mut dest)
        .map_err(db)?
        .run_to_completion(64, Duration::from_millis(5), None)
        .map_err(db)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(destination, fs::Permissions::from_mode(0o600)).map_err(io)?;
    }
    Ok(())
}
fn preserved_digest(connection: &Connection) -> Result<Vec<u8>, String> {
    state_digest(connection, true)
}
fn state_digest(connection: &Connection, exclude_auth: bool) -> Result<Vec<u8>, String> {
    let mut query = connection
        .prepare("SELECT key,value FROM ItemTable ORDER BY key")
        .map_err(db)?;
    let mut rows = query.query([]).map_err(db)?;
    let mut digest = Sha256::new();
    while let Some(row) = rows.next().map_err(db)? {
        let key: String = row.get(0).map_err(db)?;
        if exclude_auth && DB_KEYS.contains(&key.as_str()) {
            continue;
        }
        digest.update((key.len() as u64).to_le_bytes());
        digest.update(key.as_bytes());
        let (kind, bytes) = match row.get_ref(1).map_err(db)? {
            ValueRef::Null => (0, vec![]),
            ValueRef::Integer(i) => (1, i.to_le_bytes().to_vec()),
            ValueRef::Real(f) => (2, f.to_bits().to_le_bytes().to_vec()),
            ValueRef::Text(s) => (3, s.to_vec()),
            ValueRef::Blob(b) => (4, b.to_vec()),
        };
        digest.update([kind]);
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    Ok(digest.finalize().to_vec())
}
fn snapshots(app: &Path, backup: &Path) -> Result<Vec<DbSnapshot>, String> {
    let mut out = vec![];
    for (index, name) in [
        "User/globalStorage/state.vscdb",
        "User/globalStorage/state.vscdb.backup",
    ]
    .iter()
    .enumerate()
    {
        let path = app.join(name);
        if !plain_path(&path)? {
            continue;
        }
        let conn =
            Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(db)?;
        let digest = preserved_digest(&conn)?;
        let original_digest = state_digest(&conn, false)?;
        drop(conn);
        let dst = backup.join(format!("state-{index}.sqlite"));
        copy_db(&path, &dst)?;
        out.push(DbSnapshot {
            source: path,
            backup: dst,
            preserved_digest: digest,
            original_digest,
        });
    }
    Ok(out)
}
pub(crate) fn reset_at(
    platform: &dyn PlatformAdapter,
    app: &Path,
    home: &Path,
    use_named: bool,
) -> Result<ResetReport, String> {
    let _guard = LOCK
        .lock()
        .map_err(|_| "Antigravity reset lock unavailable")?;
    if !app.is_dir() {
        return Err("Antigravity 数据目录不存在，未执行重置。".into());
    }
    // Validate every parent we traverse; a redirected User/globalStorage must not mutate another profile.
    for path in [
        app.to_path_buf(),
        app.join("User"),
        app.join("User/globalStorage"),
        home.join(".gemini"),
    ] {
        plain_path(&path)?;
    }
    let backup = app
        .join("Backups")
        .join(format!("native-reset-{}", uuid::Uuid::new_v4()));
    plain_path(&app.join("Backups"))?;
    private_dir(&backup)?;
    let dbs = snapshots(app, &backup)?;
    let storage = app.join("User/globalStorage/storage.json");
    let before = native_files::read(&storage)?;
    let mut storage_json = native_files::json(before.as_deref())?;
    for key in STORAGE_KEYS {
        storage_json.as_object_mut().unwrap().remove(*key);
    }
    let after = if before.is_some() {
        Some(
            serde_json::to_vec_pretty(&storage_json)
                .map_err(|_| "storage JSON serialization failed")?,
        )
    } else {
        None
    };
    let mut edits = vec![Edit {
        path: storage,
        before,
        after,
    }];
    let mut gemini_count = 0;
    for name in GEMINI {
        let path = home.join(name);
        let before = native_files::read(&path)?;
        if before.is_some() {
            gemini_count += 1;
        }
        edits.push(Edit {
            path,
            before,
            after: None,
        });
    }
    let marker = ProfileRepository::new(platform.config_root())
        .active_marker("antigravity")
        .map_err(|e| e.to_string())?;
    edits.push(Edit {
        before: native_files::read(&marker)?,
        path: marker,
        after: None,
    });
    let named = if use_named {
        platform
            .load_named_credential(NAMED)
            .map_err(|_| "无法备份 Antigravity 系统登录凭据，未清除账号。")?
    } else {
        None
    };
    let runtime: Vec<PathBuf> = RUNTIME.iter().map(|name| app.join(name)).collect();
    for path in &runtime {
        plain_path(path)?;
    }
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let backup_id = format!("ag-reset-{}", uuid::Uuid::new_v4());
    let saved: Vec<_> = edits
        .iter()
        .map(|e| json!({"path":e.path,"before_b64":e.before.as_ref().map(|b|STANDARD.encode(b))}))
        .collect();
    let bytes = serde_json::to_vec(
        &json!({"files":saved,"named_credential_b64":named.as_ref().map(|b|STANDARD.encode(b))}),
    )
    .map_err(|_| "Cannot serialize reset backup")?;
    platform
        .store_secret("cca.native-maintenance.backups", &backup_id, &bytes)
        .map_err(|_| "无法将登录备份存入系统凭据库；未重置。")?;
    let mut moved: Vec<(PathBuf, PathBuf)> = vec![];
    let mut changed_dbs: Vec<&DbSnapshot> = vec![];
    let mut files_applied = false;
    let mut named_changed = false;
    let mut cleared = 0;
    let result = (|| -> Result<(), String> {
        for (index, path) in runtime.iter().enumerate() {
            if plain_path(path)? {
                let destination = backup.join(format!("runtime-{index}"));
                fs::rename(path, &destination).map_err(io)?;
                moved.push((path.clone(), destination));
            }
        }
        for snapshot in &dbs {
            let mut conn =
                Connection::open_with_flags(&snapshot.source, OpenFlags::SQLITE_OPEN_READ_WRITE)
                    .map_err(db)?;
            conn.busy_timeout(Duration::from_secs(3)).map_err(db)?;
            let transaction = conn.transaction().map_err(db)?;
            if state_digest(&transaction, false)? != snapshot.original_digest {
                return Err("Antigravity 数据库在重置准备期间被修改，已停止操作。".into());
            }
            for key in DB_KEYS {
                cleared += transaction
                    .execute("DELETE FROM ItemTable WHERE key=?1", [key])
                    .map_err(db)?;
            }
            if preserved_digest(&transaction)? != snapshot.preserved_digest {
                return Err("聊天或非登录设置验证失败，数据库事务未提交。".into());
            }
            transaction.commit().map_err(db)?;
            changed_dbs.push(snapshot);
        }
        native_files::commit(&edits)?;
        files_applied = true;
        if named.is_some() {
            platform
                .delete_named_credential(NAMED)
                .map_err(|_| "系统登录凭据清除失败")?;
            named_changed = true;
        }
        for snapshot in &dbs {
            let conn =
                Connection::open_with_flags(&snapshot.source, OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .map_err(db)?;
            if preserved_digest(&conn)? != snapshot.preserved_digest {
                return Err("重置后非登录数据校验失败。".into());
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut failures = vec![];
        if named_changed {
            if let Some(bytes) = &named {
                if platform
                    .store_named_credential(NAMED, "antigravity", bytes)
                    .is_err()
                {
                    failures.push("系统凭据".to_owned());
                }
            }
        }
        if files_applied {
            let rollback: Vec<_> = edits
                .iter()
                .map(|e| Edit {
                    path: e.path.clone(),
                    before: e.after.clone(),
                    after: e.before.clone(),
                })
                .collect();
            if native_files::commit(&rollback).is_err() {
                failures.push("配置文件".into());
            }
        }
        for snapshot in changed_dbs.iter().rev() {
            if copy_db(&snapshot.backup, &snapshot.source).is_err() {
                failures.push(snapshot.source.display().to_string());
            }
        }
        for (source, destination) in moved.iter().rev() {
            if source.exists() || fs::rename(destination, source).is_err() {
                failures.push(source.display().to_string());
            }
        }
        return Err(if failures.is_empty() {
            format!("{error}；已回滚本次修改，备份：{}", backup.display())
        } else {
            format!(
                "{error}；以下项目回滚未完成：{}；备份：{}",
                failures.join("，"),
                backup.display()
            )
        });
    }
    let manifest = json!({"schema":1,"mode":"native-antigravity-reset","vault_backup":backup_id,"databases":dbs.iter().map(|s|json!({"source":s.source,"backup":s.backup})).collect::<Vec<_>>(),"runtime_paths":moved.iter().map(|(s,d)|json!({"source":s,"backup":d})).collect::<Vec<_>>(),"chat_and_settings_verified":true});
    let mut warnings = vec![];
    if crate::core::repository::atomic_write(
        &backup.join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .is_err()
    {
        warnings.push("重置完成，但备份清单写入失败；原始备份仍保留。".into());
    }
    Ok(ResetReport {
        message: "Antigravity 登录与缓存已重置；聊天、工作区、账号列表和非登录设置保留。".into(),
        warnings,
        backup_ref: Some(backup_id),
        backup_dir: backup.display().to_string(),
        database_keys_cleared: cleared,
        runtime_paths_moved: moved.len(),
        gemini_files_cleared: gemini_count,
        chat_and_settings_verified: true,
        restarted: false,
    })
}
pub fn reset_current(platform: &dyn PlatformAdapter) -> Result<ResetReport, String> {
    let app = crate::providers::antigravity_state::discover_app_root()
        .ok_or("未找到 Antigravity 数据目录。")?;
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or("用户目录不可用。")?;
    let client = platform
        .discover_client(&["Antigravity", "antigravity"])
        .map_err(|e| e.to_string())?
        .ok_or("未找到 Antigravity 客户端，未执行重置。")?;
    let pids = platform
        .client_process_ids(&client)
        .map_err(|e| e.to_string())?;
    for pid in pids {
        if platform
            .client_process_ids(&client)
            .map_err(|e| e.to_string())?
            .contains(&pid)
        {
            platform.stop_process_tree(pid).map_err(|e| e.to_string())?;
        }
    }
    let until = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        if platform
            .client_process_ids(&client)
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            break;
        }
        if std::time::Instant::now() >= until {
            return Err("Antigravity 仍在运行，未重置。".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut report = match reset_at(platform, &app, &home, cfg!(target_os = "windows")) {
        Ok(r) => r,
        Err(e) => {
            let _ = platform.launch(&client.executable, &[]);
            return Err(e);
        }
    };
    match platform.launch(&client.executable, &[]) {
        Ok(()) => report.restarted = true,
        Err(_) => report
            .warnings
            .push("重置已完成，但客户端重新启动失败；请手动打开 Antigravity。".into()),
    };
    Ok(report)
}
