//! Native clear/import operations. Saved profiles and conversations are never deleted.
//! Backups containing credentials go to the OS vault, not plaintext report files.
mod claude;
mod codex;
#[cfg(test)]
mod tests;

use crate::{
    core::{ProfileRecord, ProfileRepository},
    native_files::{self, Edit},
    platform::{ClientInstall, PlatformAdapter},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

static LOCK: Mutex<()> = Mutex::new(());
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Account,
    Api,
}
#[derive(Serialize)]
pub struct Report {
    pub service: String,
    pub changed_files: usize,
    pub stopped_processes: usize,
    pub backup_ref: Option<String>,
    pub profile: Option<ProfileRecord>,
    pub warnings: Vec<String>,
    pub message: String,
}
impl Report {
    fn new(service: &str) -> Self {
        Self {
            service: service.into(),
            changed_files: 0,
            stopped_processes: 0,
            backup_ref: None,
            profile: None,
            warnings: vec![],
            message: String::new(),
        }
    }
}
/// Public filesystem paths make the pure operation testable without process-global HOME changes.
pub struct Paths {
    pub home: PathBuf,
    pub global: PathBuf,
    pub marker: PathBuf,
}
pub fn paths(platform: &dyn PlatformAdapter, service: &str) -> Result<Paths, String> {
    let marker = ProfileRepository::new(platform.config_root())
        .active_marker(service)
        .map_err(|e| e.to_string())?;
    match service {
        "codex" => {
            let home = crate::providers::codex::codex_home();
            Ok(Paths {
                global: home.join(".codex-global-state.json"),
                home,
                marker,
            })
        }
        "claude" => {
            let settings = crate::providers::claude::claude_settings_path();
            let home = settings
                .parent()
                .ok_or("Claude settings path has no parent")?
                .to_path_buf();
            let custom = std::env::var_os("CCA_V2_CLAUDE_HOME").is_some()
                || std::env::var_os("CLAUDE_CONFIG_DIR").is_some();
            let global = if custom {
                home.join(".claude.json")
            } else {
                home.parent().unwrap_or(&home).join(".claude.json")
            };
            Ok(Paths {
                home,
                global,
                marker,
            })
        }
        _ => Err("unsupported maintenance service".into()),
    }
}
fn json_edit(
    path: &Path,
    mut edit: impl FnMut(&mut Value) -> Result<(), String>,
) -> Result<Edit, String> {
    let before = native_files::read(path)?;
    let mut value = native_files::json(before.as_deref())?;
    edit(&mut value)?;
    let after = if before.is_none() && value.as_object().is_some_and(|o| o.is_empty()) {
        None
    } else {
        Some(serde_json::to_vec_pretty(&value).map_err(|_| "Cannot serialize configuration")?)
    };
    Ok(Edit {
        path: path.into(),
        before,
        after,
    })
}
fn backup(
    platform: &dyn PlatformAdapter,
    service: &str,
    edits: &[Edit],
    extra: &Value,
) -> Result<Option<String>, String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    if edits.iter().all(|e| e.before == e.after) && extra.is_null() {
        return Ok(None);
    }
    let id = format!("clear-{service}-{}", uuid::Uuid::new_v4());
    let records: Vec<_> = edits
        .iter()
        .filter(|e| e.before != e.after)
        .map(|e| json!({"path":e.path,"before_b64":e.before.as_ref().map(|v|STANDARD.encode(v))}))
        .collect();
    let bytes =
        serde_json::to_vec(&json!({"schema":1,"service":service,"files":records,"extra":extra}))
            .map_err(|_| "Cannot serialize backup")?;
    platform
        .store_secret("cca.native-maintenance.backups", &id, &bytes)
        .map_err(|_| "无法备份当前登录信息；未清除任何文件。")?;
    Ok(Some(id))
}
fn commit(
    platform: &dyn PlatformAdapter,
    service: &str,
    edits: &[Edit],
    extra: &Value,
) -> Result<Report, String> {
    let mut report = Report::new(service);
    report.backup_ref = backup(platform, service, edits, extra)?;
    native_files::commit(edits)?;
    report.changed_files = edits.iter().filter(|e| e.before != e.after).count();
    Ok(report)
}
fn stop_discovered(platform: &dyn PlatformAdapter, ids: &[&str]) -> Result<usize, String> {
    let Some(client) = platform.discover_client(ids).map_err(|e| e.to_string())? else {
        return Ok(0);
    };
    stop_install(platform, &client)
}
fn stop_install(platform: &dyn PlatformAdapter, client: &ClientInstall) -> Result<usize, String> {
    let pids = platform
        .client_process_ids(client)
        .map_err(|e| e.to_string())?;
    let count = pids.len();
    for pid in pids {
        if platform
            .client_process_ids(client)
            .map_err(|e| e.to_string())?
            .contains(&pid)
        {
            platform.stop_process_tree(pid).map_err(|e| e.to_string())?;
        }
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if platform
            .client_process_ids(client)
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            return Ok(count);
        }
        if std::time::Instant::now() >= until {
            return Err("客户端仍在运行，未修改登录文件。".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
pub fn clear(platform: &dyn PlatformAdapter, service: &str, lane: Lane) -> Result<Report, String> {
    let _guard = LOCK.lock().map_err(|_| "maintenance lock unavailable")?;
    let paths = paths(platform, service)?;
    match service {
        "codex" => {
            let edits = codex::plan(&paths, lane)?;
            let stopped = stop_discovered(platform, &["ChatGPT", "Codex", "codex"])?;
            let mut report = commit(platform, service, &edits, &Value::Null)?;
            report.stopped_processes = stopped;
            report.message = "Codex 当前登录已清除；保存的账号、API 和聊天记录未删除。".into();
            Ok(report)
        }
        "claude" => {
            let slot = claude::native_keychain_slot(&paths.home)?;
            let stopped = if let Ok(command) = crate::claude_accounts::cli_command() {
                let executable = PathBuf::from(command.get_program());
                let name = executable
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                // Match the resolved official native CLI only, never all Node or Claude Desktop processes.
                if executable.is_absolute() && matches!(name, "claude" | "claude.exe") {
                    stop_install(
                        platform,
                        &ClientInstall {
                            id: "claude-cli".into(),
                            display_name: "Claude Code CLI".into(),
                            executable,
                            data_root: Some(paths.home.clone()),
                            launchable: true,
                        },
                    )?
                } else {
                    0
                }
            } else {
                0
            };
            let mut report = claude::clear_at(platform, &paths, lane, slot.as_ref())?;
            report.stopped_processes = stopped;
            // Never terminate arbitrary Node/Claude Desktop processes. Already-running CLI sessions
            // may retain authentication; removing local auth is not remote token revocation.
            report.warnings.push(
                "现有 Claude Code 会话可能缓存登录；请结束并重新打开相关 CLI 会话以采用清除结果。"
                    .into(),
            );
            report.warnings.extend(claude::clear_user_env(lane));
            Ok(report)
        }
        _ => Err("unsupported maintenance service".into()),
    }
}
#[derive(Deserialize)]
pub struct ImportInput {
    pub id: String,
    pub name: String,
}
pub fn import_claude(platform: &dyn PlatformAdapter, input: ImportInput) -> Result<Report, String> {
    let _guard = LOCK.lock().map_err(|_| "maintenance lock unavailable")?;
    claude::import_at(platform, &paths(platform, "claude")?, input)
}
