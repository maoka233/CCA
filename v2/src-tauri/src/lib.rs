mod antigravity_accounts;
mod api_profiles;
mod claude_accounts;
mod claude_settings;
mod client_lifecycle;
mod codex_accounts;
mod codex_history;
mod core;
#[cfg(test)]
mod desktop_features_tests;
mod native_files;
#[cfg(test)]
mod native_test_support;
mod window_chrome;
use api_profiles::ApiProfileInput;
mod account_maintenance;
mod antigravity_maintenance;
mod antigravity_popup;
mod codex_orchestration;
mod migration;
mod network;
mod platform;
mod providers;

use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::PathBuf,
};

use core::{
    AccountIdentity, AppStateSnapshot, HealthState, OperationEvent, PersistedState, ProfileKind,
    ProfileRecord, ProfileRepository, RuntimeState, TargetState,
};
use platform::current_platform;
use providers::{adapter, ProviderAdapter};
use serde::{Deserialize, Serialize};
use tauri_plugin_updater::UpdaterExt;

#[derive(Debug, Serialize)]
struct BootstrapSnapshot {
    platform: String,
    config_root: String,
    services: Vec<AppStateSnapshot>,
    errors: Vec<String>,
    demo_mode: bool,
    demo_onboarding: bool,
}

#[derive(Debug, Deserialize)]
struct AccountCaptureInput {
    id: String,
    name: String,
}

#[derive(Debug, Serialize)]
struct ActionResult {
    ok: bool,
    output: String,
}

#[derive(Debug, Serialize)]
struct ClientDiscoveryRecord {
    service: String,
    found: bool,
    display_name: String,
    executable: Option<String>,
    data_root: Option<String>,
    launchable: bool,
}

#[derive(Debug, Serialize)]
struct CodexModelEntry {
    id: String,
    display_name: String,
    default_reasoning_level: Option<String>,
    supported_reasoning_levels: Vec<String>,
    default_service_tier: Option<String>,
}

#[derive(Debug, Serialize)]
struct CodexModelSettings {
    profile_id: String,
    base_url: String,
    catalog_path: String,
    selected_model: Option<String>,
    reasoning_effort: Option<String>,
    service_tier: Option<String>,
    auto_compact_limit: Option<String>,
    models: Vec<CodexModelEntry>,
}

#[derive(Debug, Deserialize)]
struct CodexModelSettingsInput {
    profile_id: String,
    model: String,
    reasoning_effort: String,
    service_tier: String,
    auto_compact_limit: String,
}

#[derive(Debug, Serialize)]
struct CodexModelSyncResult {
    profile_id: String,
    catalog_path: String,
    model_count: usize,
    added: usize,
}

#[derive(Debug, Serialize)]
struct ReleaseInfo {
    version: String,
    channel: String,
    update_endpoint: Option<String>,
    updater_ready: bool,
}

#[derive(Debug, Serialize)]
struct UpdateInstallResult {
    installed: bool,
    version: Option<String>,
    detail: String,
}

#[derive(Debug, Serialize)]
struct UpdateCheckResult {
    configured: bool,
    current_version: String,
    latest_version: Option<String>,
    update_available: bool,
    download_url: Option<String>,
    detail: String,
}

#[derive(Debug, Deserialize)]
struct RolloutRestoreInput {
    thread_id: String,
    backup_path: String,
    source_sha256: String,
    current_sha256: String,
}

fn demo_mode() -> bool {
    cfg!(debug_assertions)
        && std::env::var("CCA_V2_DEMO_MODE")
            .ok()
            .is_some_and(|value| value == "1")
}

fn demo_services() -> Vec<AppStateSnapshot> {
    [
        ("claude", Some("claude-work"), None, "anthropic-compatible"),
        (
            "codex",
            Some("personal-chatgpt"),
            Some("work-api"),
            "hybrid",
        ),
        ("antigravity", Some("personal-google"), None, "google"),
    ]
    .into_iter()
    .map(|(service, account, api, provider)| AppStateSnapshot {
        service: service.into(),
        desired: TargetState {
            account_profile: account.map(str::to_string),
            api_profile: api.map(str::to_string),
        },
        persisted: PersistedState {
            account_profile: account.map(str::to_string),
            api_profile: api.map(str::to_string),
            config_revision: Some("demo-revision".into()),
        },
        runtime: RuntimeState {
            identity: None,
            provider_id: Some(provider.into()),
            verified: service != "claude",
            running: service != "claude",
            reload_required: false,
        },
        health: HealthState::Healthy,
        detail: match service {
            "codex" => "Hybrid 路由与 owner-scoped native proxy 已确认。",
            "antigravity" => "运行中的后端身份已确认。",
            _ => "Profile 已准备；客户端将在下次启动时采用。",
        }
        .into(),
    })
    .collect()
}

#[tauri::command]
async fn bootstrap_snapshot() -> Result<BootstrapSnapshot, String> {
    // Native process/RPC probes must not block the WebView event loop during periodic refresh.
    tauri::async_runtime::spawn_blocking(collect_bootstrap_snapshot)
        .await
        .map_err(|error| format!("状态检测任务失败：{error}"))
}

fn collect_bootstrap_snapshot() -> BootstrapSnapshot {
    if demo_mode() {
        return BootstrapSnapshot {
            platform: "windows".into(),
            config_root: "C:\\Users\\demo\\AppData\\Local\\CCA".into(),
            services: demo_services(),
            errors: Vec::new(),
            demo_mode: true,
            demo_onboarding: std::env::var("CCA_V2_DEMO_ONBOARDING")
                .ok()
                .is_some_and(|value| value == "1"),
        };
    }
    let platform = current_platform();
    let adapters: Vec<Box<dyn ProviderAdapter>> = ["claude", "codex", "antigravity"]
        .into_iter()
        .filter_map(adapter)
        .collect();
    let mut services = Vec::new();
    let mut errors = Vec::new();
    for provider in adapters {
        match provider.inspect(platform.as_ref()) {
            Ok(snapshot) => services.push(snapshot),
            Err(error) => errors.push(format!("{}: {error}", provider.service_key())),
        }
    }
    BootstrapSnapshot {
        platform: platform.platform_name().into(),
        config_root: platform.config_root().display().to_string(),
        services,
        errors,
        demo_mode: false,
        demo_onboarding: false,
    }
}

fn running_client_fallback(
    platform: &dyn platform::PlatformAdapter,
    service: &str,
    ids: &[&str],
) -> Option<ClientDiscoveryRecord> {
    let pids = platform.process_ids(ids).ok()?;
    if pids.is_empty() {
        return None;
    }
    Some(ClientDiscoveryRecord {
        service: service.into(),
        found: true,
        display_name: format!("{} (running)", service_titles_fallback(service)),
        executable: None,
        data_root: service_data_root(service)
            .filter(|path| path.exists())
            .map(|path| path.display().to_string()),
        launchable: false,
    })
}

#[tauri::command]
async fn toggle_antigravity_popup_suppressor() -> Result<antigravity_popup::Status, String> {
    tauri::async_runtime::spawn_blocking(antigravity_popup::toggle)
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
fn antigravity_popup_status() -> antigravity_popup::Status {
    antigravity_popup::status()
}
#[tauri::command]
async fn reset_antigravity_login() -> Result<antigravity_maintenance::ResetReport, String> {
    tauri::async_runtime::spawn_blocking(|| {
        antigravity_popup::stop_all();
        antigravity_maintenance::reset_current(current_platform().as_ref())
    })
    .await
    .map_err(|e| format!("Antigravity 重置任务失败：{e}"))?
}

#[tauri::command]
async fn codex_orchestration_status() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        codex_orchestration::runtime_status(current_platform().as_ref())
    })
    .await
    .map_err(|e| format!("Native orchestration status failed: {e}"))
}

#[tauri::command]
async fn apply_codex_orchestration_settings(
    ultra_enabled: bool,
    proactive_enabled: bool,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<serde_json::Value, String> {
        codex_orchestration::apply(
            &providers::codex::codex_home(),
            ultra_enabled,
            proactive_enabled,
        )?;
        Ok(codex_orchestration::runtime_status(
            current_platform().as_ref(),
        ))
    })
    .await
    .map_err(|e| format!("Native orchestration update failed: {e}"))?
}

#[tauri::command]
async fn migrate_v1_profiles() -> Result<ActionResult, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let platform = current_platform();
        let report = migration::migrate(platform.as_ref(), &migration::discover_sources())?;
        let output = report.summary();
        if !report.failed.is_empty() {
            return Err(output);
        }
        Ok(ActionResult { ok: true, output })
    })
    .await
    .map_err(|e| format!("原生导入任务失败：{e}"))?
}

#[tauri::command]
fn open_data_dir(service: String) -> Result<String, String> {
    let path = match service.as_str() {
        "claude" => std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".claude"),
        "codex" => std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".codex"),
        "antigravity" => std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Antigravity"),
        _ => return Err(format!("unsupported service: {service}")),
    };
    #[cfg(target_os = "windows")]
    std::process::Command::new("explorer.exe")
        .arg(&path)
        .spawn()
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    std::process::Command::new("open")
        .arg(&path)
        .spawn()
        .map_err(|e| e.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    std::process::Command::new("xdg-open")
        .arg(&path)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

#[tauri::command]
fn discover_clients() -> Vec<ClientDiscoveryRecord> {
    if demo_mode() {
        return ["claude", "codex", "antigravity"]
            .into_iter()
            .map(|service| ClientDiscoveryRecord {
                service: service.into(),
                found: true,
                display_name: service_titles_fallback(service).into(),
                executable: Some(format!(
                    "C:\\Program Files\\{}\\{}.exe",
                    service_titles_fallback(service),
                    service_titles_fallback(service)
                )),
                data_root: service_data_root(service).map(|path| path.display().to_string()),
                launchable: true,
            })
            .collect();
    }
    let platform = current_platform();
    [
        ("claude", &["Claude", "claude"] as &[&str]),
        ("codex", &["ChatGPT", "Codex", "codex"] as &[&str]),
        ("antigravity", &["Antigravity", "antigravity"] as &[&str]),
    ]
    .into_iter()
    .map(|(service, ids)| match platform.discover_client(ids) {
        Ok(Some(client)) => ClientDiscoveryRecord {
            service: service.into(),
            found: true,
            display_name: client.display_name,
            executable: Some(client.executable.display().to_string()),
            data_root: client
                .data_root
                .map(|path| path.display().to_string())
                .or_else(|| {
                    service_data_root(service)
                        .filter(|path| path.exists())
                        .map(|path| path.display().to_string())
                }),
            launchable: client.launchable,
        },
        Ok(None) | Err(_) => running_client_fallback(platform.as_ref(), service, ids)
            .unwrap_or_else(|| {
                let data_root = service_data_root(service)
                    .filter(|path| path.exists())
                    .map(|path| path.display().to_string());
                ClientDiscoveryRecord {
                    service: service.into(),
                    found: false,
                    display_name: if data_root.is_some() {
                        format!("{} data directory", service_titles_fallback(service))
                    } else {
                        service_titles_fallback(service).into()
                    },
                    executable: None,
                    data_root,
                    launchable: false,
                }
            }),
    })
    .collect()
}

fn service_titles_fallback(service: &str) -> &str {
    match service {
        "claude" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => service,
    }
}

fn service_data_root(service: &str) -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    match service {
        "claude" => Some(home.join(".claude")),
        "codex" => Some(home.join(".codex")),
        "antigravity" => std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|root| root.join("Antigravity")),
        _ => None,
    }
}

fn service_client_ids(service: &str) -> Option<&'static [&'static str]> {
    match service {
        "claude" => Some(&["Claude", "claude"]),
        "codex" => Some(&["ChatGPT", "Codex", "codex"]),
        "antigravity" => Some(&["Antigravity", "antigravity"]),
        _ => None,
    }
}

#[tauri::command]
fn launch_client(service: String) -> Result<String, String> {
    let ids =
        service_client_ids(&service).ok_or_else(|| format!("unsupported service: {service}"))?;
    let platform = current_platform();
    let client = platform
        .discover_client(ids)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{} client was not found", service_titles_fallback(&service)))?;
    if !client.launchable {
        return Err(format!(
            "{} was detected as a CLI only; CCA will not launch it as a desktop app",
            client.display_name
        ));
    }
    platform
        .launch(&client.executable, &[])
        .map_err(|error| error.to_string())?;
    Ok(format!("已启动 {}。", client.display_name))
}

#[tauri::command]
fn restart_client(service: String) -> Result<String, String> {
    let ids =
        service_client_ids(&service).ok_or_else(|| format!("unsupported service: {service}"))?;
    let platform = current_platform();
    let client = platform
        .discover_client(ids)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{} client was not found", service_titles_fallback(&service)))?;
    if !client.launchable {
        return Err(format!(
            "{} was detected as a CLI only; CCA will not restart it as a desktop app",
            client.display_name
        ));
    }
    let pids = platform
        .process_ids(ids)
        .map_err(|error| error.to_string())?;
    for pid in pids {
        platform
            .stop_process_tree(pid)
            .map_err(|error| error.to_string())?;
    }
    std::thread::sleep(std::time::Duration::from_millis(350));
    platform
        .launch(&client.executable, &[])
        .map_err(|error| error.to_string())?;
    Ok(format!(
        "已重新启动 {}，请等待运行态重新确认。",
        client.display_name
    ))
}

fn update_endpoint_setting() -> Option<String> {
    std::env::var("CCA_UPDATE_MANIFEST_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| option_env!("CCA_UPDATE_MANIFEST_URL").map(ToOwned::to_owned))
        .filter(|value| !value.trim().is_empty())
}

fn update_pubkey_setting() -> Option<String> {
    std::env::var("CCA_UPDATE_PUBKEY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| option_env!("CCA_UPDATE_PUBKEY").map(ToOwned::to_owned))
        .filter(|value| !value.trim().is_empty())
}

#[tauri::command]
fn release_info() -> ReleaseInfo {
    let endpoint = update_endpoint_setting();
    ReleaseInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        channel: std::env::var("CCA_RELEASE_CHANNEL")
            .ok()
            .or_else(|| option_env!("CCA_RELEASE_CHANNEL").map(ToOwned::to_owned))
            .unwrap_or_else(|| "alpha".into()),
        update_endpoint: endpoint.clone(),
        updater_ready: endpoint.is_some() && update_pubkey_setting().is_some(),
    }
}

fn version_is_newer(candidate: &str, current: &str) -> bool {
    let candidate = candidate.trim_start_matches('v').trim_start_matches("2-v");
    let current = current.trim_start_matches('v').trim_start_matches("2-v");
    match (
        semver::Version::parse(candidate),
        semver::Version::parse(current),
    ) {
        (Ok(candidate), Ok(current)) => candidate > current,
        _ => false,
    }
}

#[tauri::command]
async fn check_for_update() -> Result<UpdateCheckResult, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let Some(endpoint) = update_endpoint_setting() else {
        return Ok(UpdateCheckResult {
            configured: false,
            current_version: current,
            latest_version: None,
            update_available: false,
            download_url: None,
            detail: "更新源尚未配置；正式 GitHub 仓库确定后只需设置 CCA_UPDATE_MANIFEST_URL。"
                .into(),
        });
    };

    let response = reqwest::Client::new()
        .get(&endpoint)
        .header(reqwest::header::USER_AGENT, "CCA-V2-Updater")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|error| format!("update check failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "update endpoint returned HTTP {}",
            response.status()
        ));
    }
    let body = response
        .bytes()
        .await
        .map_err(|error| format!("failed to read update manifest: {error}"))?;
    let payload: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|error| format!("invalid update manifest: {error}"))?;
    let latest = payload
        .get("version")
        .or_else(|| payload.get("tag_name"))
        .and_then(serde_json::Value::as_str)
        .map(|value| {
            value
                .trim_start_matches('v')
                .trim_start_matches("2-v")
                .to_string()
        });
    let download_url = payload
        .get("download_url")
        .or_else(|| payload.get("url"))
        .or_else(|| payload.get("html_url"))
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);
    let update_available = latest
        .as_deref()
        .is_some_and(|candidate| version_is_newer(candidate, &current));
    Ok(UpdateCheckResult {
        configured: true,
        current_version: current.clone(),
        latest_version: latest.clone(),
        update_available,
        download_url,
        detail: match latest {
            Some(version) if update_available => {
                format!("发现新版本 {version}。当前版本 {current}。")
            }
            Some(version) => format!("当前已是最新版本（远端 {version}）。"),
            None => "更新源可访问，但未提供 version/tag_name 字段。".into(),
        },
    })
}

#[tauri::command]
async fn install_verified_update(app: tauri::AppHandle) -> Result<UpdateInstallResult, String> {
    let endpoint = update_endpoint_setting().ok_or_else(|| "更新源尚未配置".to_string())?;
    let pubkey = update_pubkey_setting()
        .ok_or_else(|| "更新公钥尚未配置，CCA 不会安装未验签的更新".to_string())?;
    let endpoint = endpoint
        .parse()
        .map_err(|error| format!("invalid update endpoint: {error}"))?;
    let updater = app
        .updater_builder()
        .pubkey(pubkey)
        .endpoints(vec![endpoint])
        .map_err(|error| format!("invalid updater configuration: {error}"))?
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|error| format!("failed to initialize updater: {error}"))?;
    let Some(update) = updater
        .check()
        .await
        .map_err(|error| format!("update check failed: {error}"))?
    else {
        return Ok(UpdateInstallResult {
            installed: false,
            version: None,
            detail: "当前没有可安装的新版本。".into(),
        });
    };
    let version = update.version.clone();
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|error| format!("signed update install failed: {error}"))?;
    Ok(UpdateInstallResult {
        installed: true,
        version: Some(version),
        detail: if cfg!(target_os = "windows") {
            "更新已交给签名安装器；Windows 将自动退出并完成安装。".into()
        } else {
            "更新已安装；重新启动 CCA 后使用新版本。".into()
        },
    })
}

#[tauri::command]
fn list_profiles(service: String) -> Result<Vec<ProfileRecord>, String> {
    if demo_mode() {
        let mut records = Vec::new();
        match service.as_str() {
            "claude" => {
                records.push(ProfileRecord {
                    id: "claude-work".into(),
                    service: "claude".into(),
                    name: "Work API".into(),
                    kind: ProfileKind::Api,
                    account: None,
                    connection: BTreeMap::from([(
                        "ANTHROPIC_BASE_URL".into(),
                        "https://gateway.example.com".into(),
                    )]),
                    secret_ref: Some("demo-secret".into()),
                });
            }
            "codex" => {
                records.push(ProfileRecord {
                    id: "personal-chatgpt".into(),
                    service: "codex".into(),
                    name: "Personal ChatGPT".into(),
                    kind: ProfileKind::Account,
                    account: Some(AccountIdentity {
                        profile_id: "personal-chatgpt".into(),
                        subject: Some("demo-user".into()),
                        email: Some("demo@example.com".into()),
                        workspace_id: Some("demo-team".into()),
                    }),
                    connection: BTreeMap::new(),
                    secret_ref: Some("demo-account".into()),
                });
                records.push(ProfileRecord {
                    id: "work-api".into(),
                    service: "codex".into(),
                    name: "Work API".into(),
                    kind: ProfileKind::Api,
                    account: None,
                    connection: BTreeMap::from([(
                        "base_url".into(),
                        "https://api.example.com/v1".into(),
                    )]),
                    secret_ref: Some("demo-api".into()),
                });
            }
            "antigravity" => {
                records.push(ProfileRecord {
                    id: "personal-google".into(),
                    service: "antigravity".into(),
                    name: "Personal Google".into(),
                    kind: ProfileKind::Account,
                    account: Some(AccountIdentity {
                        profile_id: "personal-google".into(),
                        subject: None,
                        email: Some("demo@gmail.com".into()),
                        workspace_id: None,
                    }),
                    connection: BTreeMap::new(),
                    secret_ref: Some("demo-antigravity".into()),
                });
            }
            _ => return Err(format!("unsupported service: {service}")),
        }
        return Ok(records);
    }
    let platform = current_platform();
    ProfileRepository::new(platform.config_root())
        .list(&service)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn codex_session_summary() -> providers::codex_sessions::CodexSessionSummary {
    if demo_mode() {
        return providers::codex_sessions::CodexSessionSummary {
            sessions_dir_exists: true,
            archived_sessions_dir_exists: true,
            session_index_exists: true,
            state_db_count: 1,
            thread_rows: Some(24),
            thread_identity_sha256: Some("c41d9f30e8f3d2a2f6f0demo7e2d4a71".into()),
            error: None,
        };
    }
    providers::codex_sessions::summarize(&providers::codex::codex_home())
}

fn codex_session_backup_root() -> std::path::PathBuf {
    let platform = current_platform();
    platform
        .config_root()
        .join("backups")
        .join("codex-sessions")
}

#[tauri::command]
fn codex_threads() -> Result<Vec<providers::codex_sessions::ThreadRecord>, String> {
    providers::codex_sessions::list_threads(&providers::codex::codex_home())
}

#[tauri::command]
fn codex_rollout_inspect(
    thread_id: String,
) -> Result<providers::codex_sessions::RolloutMetadata, String> {
    providers::codex_sessions::inspect_rollout(&providers::codex::codex_home(), &thread_id)
}

#[tauri::command]
fn codex_rollout_newline_plan(
    thread_id: String,
) -> Result<providers::codex_sessions::NewlineRepairPlan, String> {
    providers::codex_sessions::plan_rollout_newline_repair(
        &providers::codex::codex_home(),
        &thread_id,
    )
}

#[tauri::command]
fn codex_apply_rollout_newline_repair(
    thread_id: String,
) -> Result<providers::codex_sessions::NewlineRepairApplyReport, String> {
    providers::codex_sessions::apply_rollout_newline_repair(
        &providers::codex::codex_home(),
        &codex_session_backup_root(),
        &thread_id,
    )
}

#[tauri::command]
fn codex_repair_rollout_provider(
    thread_id: String,
    provider_id: String,
) -> Result<providers::codex_sessions::ProviderRepairReport, String> {
    providers::codex_sessions::repair_rollout_provider(
        &providers::codex::codex_home(),
        &codex_session_backup_root(),
        &thread_id,
        &provider_id,
    )
}

#[tauri::command]
fn codex_restore_rollout_provider(
    input: RolloutRestoreInput,
) -> Result<providers::codex_sessions::ProviderRestoreReport, String> {
    providers::codex_sessions::restore_provider_repair(
        &providers::codex::codex_home(),
        &codex_session_backup_root(),
        &input.thread_id,
        std::path::Path::new(&input.backup_path),
        &input.source_sha256,
        &input.current_sha256,
    )
}

#[tauri::command]
fn capture_codex_account(input: AccountCaptureInput) -> Result<ProfileRecord, String> {
    let platform = current_platform();
    providers::codex::capture_live_account(platform.as_ref(), &input.id, &input.name)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn capture_antigravity_account(input: AccountCaptureInput) -> Result<ProfileRecord, String> {
    let platform = current_platform();
    providers::antigravity::capture_live_account(platform.as_ref(), &input.id, &input.name)
        .map_err(|error| error.to_string())
}

fn codex_catalog_path(profile: &ProfileRecord) -> PathBuf {
    profile
        .connection
        .get("model_catalog_json")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            service_data_root("codex")
                .unwrap_or_else(|| PathBuf::from(".codex"))
                .join("model-catalogs")
                .join(format!("{}.json", profile.id))
        })
}

fn parse_reasoning_levels(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.as_str().map(str::to_owned).or_else(|| {
                        item.get("effort")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tauri::command]
fn codex_model_settings(profile_id: String) -> Result<CodexModelSettings, String> {
    let platform = current_platform();
    let repository = ProfileRepository::new(platform.config_root());
    let profile = repository
        .load("codex", &profile_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("profile not found: codex/{profile_id}"))?;
    if profile.kind != ProfileKind::Api {
        return Err("model settings are only available for Codex API profiles".into());
    }
    let catalog_path = codex_catalog_path(&profile);
    let catalog: serde_json::Value = if catalog_path.is_file() {
        serde_json::from_slice(&fs::read(&catalog_path).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?
    } else {
        serde_json::json!({"models":[]})
    };
    let models = catalog
        .get("models")
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let id = row
                        .get("slug")
                        .or_else(|| row.get("id"))
                        .and_then(serde_json::Value::as_str)?
                        .to_owned();
                    Some(CodexModelEntry {
                        display_name: row
                            .get("display_name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or(&id)
                            .to_owned(),
                        default_reasoning_level: row
                            .get("default_reasoning_level")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned),
                        supported_reasoning_levels: row
                            .get("supported_reasoning_levels")
                            .map(parse_reasoning_levels)
                            .unwrap_or_default(),
                        default_service_tier: row
                            .get("default_service_tier")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned),
                        id,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(CodexModelSettings {
        profile_id: profile.id,
        base_url: profile
            .connection
            .get("base_url")
            .cloned()
            .unwrap_or_default(),
        catalog_path: catalog_path.display().to_string(),
        selected_model: profile.connection.get("model").cloned(),
        reasoning_effort: profile.connection.get("model_reasoning_effort").cloned(),
        service_tier: profile.connection.get("service_tier").cloned(),
        auto_compact_limit: profile
            .connection
            .get("model_auto_compact_token_limit")
            .cloned(),
        models,
    })
}

#[tauri::command]
fn codex_save_model_settings(input: CodexModelSettingsInput) -> Result<CodexModelSettings, String> {
    let platform = current_platform();
    let repository = ProfileRepository::new(platform.config_root());
    let mut profile = repository
        .load("codex", &input.profile_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("profile not found: codex/{}", input.profile_id))?;
    if profile.kind != ProfileKind::Api {
        return Err("model settings are only available for Codex API profiles".into());
    }
    for (key, value) in [
        ("model", input.model.trim()),
        ("model_reasoning_effort", input.reasoning_effort.trim()),
        ("service_tier", input.service_tier.trim()),
        (
            "model_auto_compact_token_limit",
            input.auto_compact_limit.trim(),
        ),
    ] {
        if value.is_empty() {
            profile.connection.remove(key);
        } else {
            profile.connection.insert(key.into(), value.into());
        }
    }
    let catalog_path = codex_catalog_path(&profile);
    profile.connection.insert(
        "model_catalog_json".into(),
        catalog_path.display().to_string(),
    );
    if !input.model.trim().is_empty() && catalog_path.is_file() {
        let mut catalog: serde_json::Value =
            serde_json::from_slice(&fs::read(&catalog_path).map_err(|error| error.to_string())?)
                .map_err(|error| error.to_string())?;
        if let Some(rows) = catalog
            .get_mut("models")
            .and_then(serde_json::Value::as_array_mut)
        {
            if let Some(row) = rows.iter_mut().find(|row| {
                row.get("slug")
                    .or_else(|| row.get("id"))
                    .and_then(serde_json::Value::as_str)
                    == Some(input.model.trim())
            }) {
                if let Some(map) = row.as_object_mut() {
                    if input.reasoning_effort.trim().is_empty() {
                        map.remove("default_reasoning_level");
                    } else {
                        map.insert(
                            "default_reasoning_level".into(),
                            serde_json::Value::String(input.reasoning_effort.trim().into()),
                        );
                    }
                    if input.service_tier.trim().is_empty() {
                        map.remove("default_service_tier");
                    } else {
                        map.insert(
                            "default_service_tier".into(),
                            serde_json::Value::String(input.service_tier.trim().into()),
                        );
                    }
                }
            }
        }
        if let Some(parent) = catalog_path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        fs::write(
            &catalog_path,
            serde_json::to_vec_pretty(&catalog).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
    }
    repository
        .save(&profile)
        .map_err(|error| error.to_string())?;
    codex_model_settings(input.profile_id)
}

#[tauri::command]
async fn codex_sync_models(profile_id: String) -> Result<CodexModelSyncResult, String> {
    let platform = current_platform();
    let repository = ProfileRepository::new(platform.config_root());
    let profile = repository
        .load("codex", &profile_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("profile not found: codex/{profile_id}"))?;
    if profile.kind != ProfileKind::Api {
        return Err("model sync is only available for Codex API profiles".into());
    }
    let secret_ref = profile
        .secret_ref
        .as_deref()
        .ok_or_else(|| "Codex API profile has no secret_ref".to_string())?;
    let secret = platform
        .load_secret(&secret_namespace("codex"), secret_ref)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Codex API secret is unavailable".to_string())?;
    let token =
        String::from_utf8(secret).map_err(|_| "Codex API secret is not UTF-8".to_string())?;
    let base = profile
        .connection
        .get("base_url")
        .cloned()
        .ok_or_else(|| "Codex API profile has no base_url".to_string())?;
    let url = format!("{}/models", base.trim_end_matches('/'));
    let response = reqwest::Client::new()
        .get(&url)
        .bearer_auth(token.trim())
        .send()
        .await
        .map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!(
            "upstream model discovery failed: HTTP {}",
            response.status()
        ));
    }
    let payload: serde_json::Value =
        serde_json::from_slice(&response.bytes().await.map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let upstream = payload
        .get("data")
        .or_else(|| payload.get("models"))
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "upstream /models response did not contain data/models array".to_string())?;
    let catalog_path = codex_catalog_path(&profile);
    let mut catalog: serde_json::Value = if catalog_path.is_file() {
        serde_json::from_slice(&fs::read(&catalog_path).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?
    } else {
        serde_json::json!({"models":[]})
    };
    let rows = catalog
        .as_object_mut()
        .ok_or_else(|| "model catalog root is not an object".to_string())?
        .entry("models")
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
        .ok_or_else(|| "model catalog models is not an array".to_string())?;
    let mut added = 0usize;
    for item in upstream {
        let Some(id) = item
            .as_str()
            .or_else(|| item.get("id").and_then(serde_json::Value::as_str))
            .or_else(|| item.get("slug").and_then(serde_json::Value::as_str))
        else {
            continue;
        };
        if rows.iter().any(|row| {
            row.get("slug")
                .or_else(|| row.get("id"))
                .and_then(serde_json::Value::as_str)
                == Some(id)
        }) {
            continue;
        }
        rows.push(serde_json::json!({"slug":id,"display_name":id,"supported_in_api":true,"visibility":"list"}));
        added += 1;
    }
    if let Some(parent) = catalog_path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let model_count = rows.len();
    let _ = rows;
    fs::write(
        &catalog_path,
        serde_json::to_vec_pretty(&catalog).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    Ok(CodexModelSyncResult {
        profile_id,
        catalog_path: catalog_path.display().to_string(),
        model_count,
        added,
    })
}

#[tauri::command]
fn save_api_profile(input: ApiProfileInput) -> Result<ProfileRecord, String> {
    api_profiles::save(current_platform().as_ref(), input)
}

#[tauri::command]
fn network_settings() -> Result<network::NetworkSettings, String> {
    network::load(&current_platform().config_root())
}

#[tauri::command]
fn save_network_settings(
    input: network::NetworkSettings,
) -> Result<network::NetworkSettings, String> {
    network::save(&current_platform().config_root(), input)
}

#[tauri::command]
async fn codex_quota(profile_id: String) -> Result<providers::quota::QuotaSnapshot, String> {
    let platform = current_platform();
    providers::quota::fetch_codex(platform.as_ref(), &profile_id).await
}

#[tauri::command]
async fn antigravity_quota(profile_id: String) -> Result<providers::quota::QuotaSnapshot, String> {
    let platform = current_platform();
    providers::quota::fetch_antigravity(platform.as_ref(), &profile_id).await
}

#[tauri::command]
fn update_codex_api_settings(
    input: providers::codex_models::CodexApiSettingsInput,
) -> Result<ProfileRecord, String> {
    let platform = current_platform();
    providers::codex_models::update_api_settings(platform.as_ref(), input)
}

#[tauri::command]
async fn sync_codex_upstream_models(
    profile_id: String,
) -> Result<providers::codex_models::CodexModelSyncResult, String> {
    let platform = current_platform();
    providers::codex_models::sync_upstream_models(platform.as_ref(), &profile_id).await
}

#[tauri::command]
fn delete_profile(service: String, id: String) -> Result<bool, String> {
    let platform = current_platform();
    let repository = ProfileRepository::new(platform.config_root());
    let Some(record) = repository
        .load(&service, &id)
        .map_err(|error| error.to_string())?
    else {
        return Ok(false);
    };

    let namespace = secret_namespace(&service);
    let backup = if let Some(secret_ref) = record.secret_ref.as_deref() {
        platform
            .load_secret(&namespace, secret_ref)
            .map_err(|error| error.to_string())?
    } else {
        None
    };
    if let Some(secret_ref) = record.secret_ref.as_deref() {
        platform
            .delete_secret(&namespace, secret_ref)
            .map_err(|error| error.to_string())?;
    }
    match repository.delete(&service, &id) {
        Ok(deleted) => Ok(deleted),
        Err(error) => {
            if let (Some(secret_ref), Some(secret)) =
                (record.secret_ref.as_deref(), backup.as_deref())
            {
                let _ = platform.store_secret(&namespace, secret_ref, secret);
            }
            Err(error.to_string())
        }
    }
}

#[tauri::command]
fn switch_hybrid(account_id: String, api_id: String) -> Result<Vec<OperationEvent>, String> {
    let platform = current_platform();
    let provider = adapter("codex").ok_or_else(|| "Codex provider unavailable".to_string())?;
    provider
        .switch(
            platform.as_ref(),
            TargetState {
                account_profile: Some(account_id),
                api_profile: Some(api_id),
            },
        )
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn switch_profile(service: String, id: String) -> Result<Vec<OperationEvent>, String> {
    let platform = current_platform();
    let repository = ProfileRepository::new(platform.config_root());
    let profile = repository
        .load(&service, &id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("profile not found: {service}/{id}"))?;
    let provider = adapter(&service).ok_or_else(|| format!("unsupported service: {service}"))?;
    let target = match profile.kind {
        ProfileKind::Account => TargetState {
            account_profile: Some(id),
            api_profile: None,
        },
        ProfileKind::Api => TargetState {
            account_profile: None,
            api_profile: Some(id),
        },
    };
    provider
        .switch(platform.as_ref(), target)
        .map_err(|error| error.to_string())
}

#[derive(Serialize)]
struct CodexLoginActivationResult {
    events: Vec<OperationEvent>,
    conversations: codex_history::Report,
}

#[tauri::command]
async fn activate_new_codex_account(
    account_id: String,
    api_id: Option<String>,
) -> Result<CodexLoginActivationResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let platform = current_platform();
        let repository = ProfileRepository::new(platform.config_root());
        let account = repository
            .load("codex", &account_id)
            .map_err(|e| e.to_string())?
            .ok_or("Saved Codex account is missing")?;
        if account.kind != ProfileKind::Account {
            return Err("Activation target is not a Codex account".into());
        }
        if let Some(id) = &api_id {
            if repository
                .load("codex", id)
                .map_err(|e| e.to_string())?
                .map_or(true, |p| p.kind != ProfileKind::Api)
            {
                return Err("Selected hybrid API profile is missing or is not an API".into());
            }
        }
        let provider = adapter("codex").ok_or("Codex adapter is unavailable")?;
        let mut conversations = codex_history::Report::default();
        let events = client_lifecycle::switch_codex(platform.as_ref(), || {
            let events = provider
                .switch(
                    platform.as_ref(),
                    TargetState {
                        account_profile: Some(account_id),
                        api_profile: api_id,
                    },
                )
                .map_err(|e| e.to_string())?;
            let home = providers::codex::codex_home();
            match fs::read_to_string(home.join("config.toml"))
                .map_err(|e| e.to_string())
                .and_then(|text| {
                    text.parse::<toml_edit::DocumentMut>()
                        .map_err(|e| e.to_string())
                }) {
                Ok(config) => {
                    let selected = config
                        .get("model_provider")
                        .and_then(toml_edit::Item::as_str)
                        .unwrap_or("openai");
                    conversations = codex_history::repair(
                        &home,
                        &platform.config_root().join("backups/codex-history"),
                        selected,
                    );
                }
                Err(_) => conversations
                    .warnings
                    .push("路由已写入，但无法重新确认目标服务商；未修改会话元数据。".into()),
            }
            Ok(events)
        })?;
        Ok(CodexLoginActivationResult {
            events,
            conversations,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn clear_current_login(
    service: String,
    lane: account_maintenance::Lane,
) -> Result<account_maintenance::Report, String> {
    tauri::async_runtime::spawn_blocking(move || {
        account_maintenance::clear(current_platform().as_ref(), &service, lane)
    })
    .await
    .map_err(|e| format!("清除登录任务失败：{e}"))?
}
#[tauri::command]
async fn import_claude_live_settings(
    input: account_maintenance::ImportInput,
) -> Result<account_maintenance::Report, String> {
    tauri::async_runtime::spawn_blocking(move || {
        account_maintenance::import_claude(current_platform().as_ref(), input)
    })
    .await
    .map_err(|e| format!("导入设置任务失败：{e}"))?
}
#[tauri::command]
async fn begin_antigravity_login(
    input: antigravity_accounts::LoginInput,
) -> Result<antigravity_accounts::LoginStatus, String> {
    tauri::async_runtime::spawn_blocking(move || antigravity_accounts::begin(input))
        .await
        .map_err(|e| format!("后台登录初始化失败：{e}"))?
}
#[tauri::command]
fn poll_antigravity_login(session_id: String) -> Result<antigravity_accounts::LoginStatus, String> {
    antigravity_accounts::poll(session_id)
}
#[tauri::command]
fn cancel_antigravity_login(
    session_id: String,
) -> Result<antigravity_accounts::LoginStatus, String> {
    antigravity_accounts::cancel(session_id)
}

#[tauri::command]
fn begin_codex_login(
    input: codex_accounts::LoginInput,
) -> Result<codex_accounts::LoginStatus, String> {
    codex_accounts::begin(input)
}
#[tauri::command]
fn poll_codex_login(session_id: String) -> Result<codex_accounts::LoginStatus, String> {
    codex_accounts::poll(session_id)
}
#[tauri::command]
fn cancel_codex_login(session_id: String) -> Result<codex_accounts::LoginStatus, String> {
    codex_accounts::cancel(session_id)
}

#[tauri::command]
async fn claude_global_settings_status() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| claude_settings::status(&claude_settings::home()?))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn apply_claude_global_settings(
    input: claude_settings::Input,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || claude_settings::apply_current(input))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn begin_claude_login(
    input: claude_accounts::LoginInput,
) -> Result<claude_accounts::LoginStatus, String> {
    claude_accounts::begin(input)
}
#[tauri::command]
fn poll_claude_login(session_id: String) -> Result<claude_accounts::LoginStatus, String> {
    claude_accounts::poll(session_id)
}
#[tauri::command]
fn cancel_claude_login(session_id: String) -> Result<(), String> {
    claude_accounts::cancel(session_id)
}
#[tauri::command]
fn capture_claude_account(input: claude_accounts::LoginInput) -> Result<ProfileRecord, String> {
    claude_accounts::capture(input)
}
#[tauri::command]
async fn switch_profile_and_activate(
    service: String,
    id: String,
) -> Result<Vec<OperationEvent>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let platform = current_platform();
        if service == "codex" {
            client_lifecycle::switch_codex(platform.as_ref(), || switch_profile(service, id))
        } else {
            switch_profile(service, id)
        }
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn switch_hybrid_and_activate(
    account_id: String,
    api_id: String,
) -> Result<Vec<OperationEvent>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        client_lifecycle::switch_codex(current_platform().as_ref(), || {
            switch_hybrid(account_id, api_id)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

fn secret_namespace(service: &str) -> String {
    core::secret::namespace(service)
}

/// Minimal non-GUI mode used by Claude Code's apiKeyHelper and by headless
/// migration/E2E checks. Secret output is restricted to credential-helper.
pub fn try_cli() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(status) = core::native_proxy::run_server_from_args(&args) {
        return Some(status);
    }
    match args.get(1).map(String::as_str) {
        Some("credential-store") => {
            let Some(service) = args.get(2) else {
                eprintln!(
                    "credential-store requires SERVICE PROFILE_ID and reads the secret from stdin"
                );
                return Some(2);
            };
            let Some(profile_id) = args.get(3) else {
                eprintln!(
                    "credential-store requires SERVICE PROFILE_ID and reads the secret from stdin"
                );
                return Some(2);
            };
            let mut secret = Vec::new();
            if std::io::stdin().read_to_end(&mut secret).is_err() {
                eprintln!("failed to read secret from stdin");
                return Some(1);
            }
            while secret
                .last()
                .is_some_and(|byte| matches!(byte, b'\n' | b'\r'))
            {
                secret.pop();
            }
            if secret.is_empty() {
                eprintln!("secret cannot be empty");
                return Some(2);
            }
            let platform = current_platform();
            let namespace = secret_namespace(service);
            match platform.store_secret(&namespace, profile_id, &secret) {
                Ok(()) => Some(0),
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("credential-delete") => {
            let Some(service) = args.get(2) else {
                eprintln!("credential-delete requires SERVICE PROFILE_ID");
                return Some(2);
            };
            let Some(profile_id) = args.get(3) else {
                eprintln!("credential-delete requires SERVICE PROFILE_ID");
                return Some(2);
            };
            let platform = current_platform();
            let namespace = secret_namespace(service);
            match platform.delete_secret(&namespace, profile_id) {
                Ok(()) => Some(0),
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("credential-helper") => {
            let Some(service) = args.get(2) else {
                eprintln!("credential-helper requires SERVICE PROFILE_ID");
                return Some(2);
            };
            let Some(profile_id) = args.get(3) else {
                eprintln!("credential-helper requires SERVICE PROFILE_ID");
                return Some(2);
            };
            let platform = current_platform();
            let namespace = secret_namespace(service);
            match platform.load_secret(&namespace, profile_id) {
                Ok(Some(secret)) => {
                    let mut stdout = std::io::stdout().lock();
                    if stdout.write_all(&secret).is_err() || stdout.write_all(b"\n").is_err() {
                        return Some(1);
                    }
                    Some(0)
                }
                Ok(None) => {
                    eprintln!("credential not found");
                    Some(1)
                }
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("discover-clients") => match serde_json::to_string_pretty(&discover_clients()) {
            Ok(text) => {
                println!("{text}");
                Some(0)
            }
            Err(error) => {
                eprintln!("{error}");
                Some(1)
            }
        },
        Some("inspect") => {
            let Some(service) = args.get(2) else {
                eprintln!("inspect requires SERVICE");
                return Some(2);
            };
            let platform = current_platform();
            let Some(provider) = adapter(service) else {
                eprintln!("unsupported service: {service}");
                return Some(2);
            };
            match provider.inspect(platform.as_ref()) {
                Ok(snapshot) => match serde_json::to_string_pretty(&snapshot) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("capture-codex-account") => {
            let Some(profile_id) = args.get(2) else {
                eprintln!("capture-codex-account requires PROFILE_ID NAME");
                return Some(2);
            };
            let Some(name) = args.get(3) else {
                eprintln!("capture-codex-account requires PROFILE_ID NAME");
                return Some(2);
            };
            let platform = current_platform();
            match providers::codex::capture_live_account(platform.as_ref(), profile_id, name) {
                Ok(profile) => match serde_json::to_string_pretty(&profile) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("capture-antigravity-account") => {
            let Some(profile_id) = args.get(2) else {
                eprintln!("capture-antigravity-account requires PROFILE_ID NAME");
                return Some(2);
            };
            let Some(name) = args.get(3) else {
                eprintln!("capture-antigravity-account requires PROFILE_ID NAME");
                return Some(2);
            };
            let platform = current_platform();
            match providers::antigravity::capture_live_account(platform.as_ref(), profile_id, name)
            {
                Ok(profile) => match serde_json::to_string_pretty(&profile) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("list-profiles") => {
            let Some(service) = args.get(2) else {
                eprintln!("list-profiles requires SERVICE");
                return Some(2);
            };
            match list_profiles(service.clone()) {
                Ok(profiles) => match serde_json::to_string_pretty(&profiles) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("codex-session-summary") => {
            let summary = codex_session_summary();
            match serde_json::to_string_pretty(&summary) {
                Ok(text) => {
                    println!("{text}");
                    Some(0)
                }
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("codex-rollout-inspect") => {
            let Some(thread_id) = args.get(2) else {
                eprintln!("codex-rollout-inspect requires THREAD_ID");
                return Some(2);
            };
            match codex_rollout_inspect(thread_id.clone()) {
                Ok(value) => match serde_json::to_string_pretty(&value) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("codex-rollout-newline-plan") => {
            let Some(thread_id) = args.get(2) else {
                eprintln!("codex-rollout-newline-plan requires THREAD_ID");
                return Some(2);
            };
            match codex_rollout_newline_plan(thread_id.clone()) {
                Ok(value) => match serde_json::to_string_pretty(&value) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("codex-rollout-repair-newlines") => {
            let Some(thread_id) = args.get(2) else {
                eprintln!("codex-rollout-repair-newlines requires THREAD_ID");
                return Some(2);
            };
            match codex_apply_rollout_newline_repair(thread_id.clone()) {
                Ok(value) => match serde_json::to_string_pretty(&value) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("codex-rollout-repair-provider") => {
            let Some(thread_id) = args.get(2) else {
                eprintln!("codex-rollout-repair-provider requires THREAD_ID PROVIDER_ID");
                return Some(2);
            };
            let Some(provider_id) = args.get(3) else {
                eprintln!("codex-rollout-repair-provider requires THREAD_ID PROVIDER_ID");
                return Some(2);
            };
            match codex_repair_rollout_provider(thread_id.clone(), provider_id.clone()) {
                Ok(value) => match serde_json::to_string_pretty(&value) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("codex-rollout-restore-provider") => {
            let Some(thread_id) = args.get(2) else {
                eprintln!("codex-rollout-restore-provider requires THREAD_ID BACKUP_PATH SOURCE_SHA256 CURRENT_SHA256");
                return Some(2);
            };
            let Some(backup_path) = args.get(3) else {
                eprintln!("codex-rollout-restore-provider requires THREAD_ID BACKUP_PATH SOURCE_SHA256 CURRENT_SHA256");
                return Some(2);
            };
            let Some(source_sha256) = args.get(4) else {
                eprintln!("codex-rollout-restore-provider requires THREAD_ID BACKUP_PATH SOURCE_SHA256 CURRENT_SHA256");
                return Some(2);
            };
            let Some(current_sha256) = args.get(5) else {
                eprintln!("codex-rollout-restore-provider requires THREAD_ID BACKUP_PATH SOURCE_SHA256 CURRENT_SHA256");
                return Some(2);
            };
            match codex_restore_rollout_provider(RolloutRestoreInput {
                thread_id: thread_id.clone(),
                backup_path: backup_path.clone(),
                source_sha256: source_sha256.clone(),
                current_sha256: current_sha256.clone(),
            }) {
                Ok(value) => match serde_json::to_string_pretty(&value) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("switch-hybrid") => {
            let Some(account_id) = args.get(2) else {
                eprintln!("switch-hybrid requires ACCOUNT_PROFILE API_PROFILE");
                return Some(2);
            };
            let Some(api_id) = args.get(3) else {
                eprintln!("switch-hybrid requires ACCOUNT_PROFILE API_PROFILE");
                return Some(2);
            };
            match switch_hybrid(account_id.clone(), api_id.clone()) {
                Ok(events) => match serde_json::to_string_pretty(&events) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some("switch-profile") => {
            let Some(service) = args.get(2) else {
                eprintln!("switch-profile requires SERVICE PROFILE_ID");
                return Some(2);
            };
            let Some(profile_id) = args.get(3) else {
                eprintln!("switch-profile requires SERVICE PROFILE_ID");
                return Some(2);
            };
            match switch_profile(service.clone(), profile_id.clone()) {
                Ok(events) => match serde_json::to_string_pretty(&events) {
                    Ok(text) => {
                        println!("{text}");
                        Some(0)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        Some(1)
                    }
                },
                Err(error) => {
                    eprintln!("{error}");
                    Some(1)
                }
            }
        }
        Some(_) => None,
        None => None,
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    use tauri::Manager as _;

    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            if let Ok(path) = std::env::var("CCA_STARTUP_TRACE") {
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    use std::io::Write as _;
                    let _ = writeln!(file, "setup");
                }
            }
            if let Some(window) = app.get_webview_window("main") {
                window.show()?;
                let _ = window.set_focus();
            } else {
                let window = tauri::WebviewWindowBuilder::new(
                    app,
                    "main",
                    tauri::WebviewUrl::App("index.html".into()),
                )
                .title("CCA")
                .inner_size(1180.0, 760.0)
                .min_inner_size(820.0, 600.0)
                .resizable(true)
                .visible(true)
                .build()?;
                window.show()?;
                let _ = window.set_focus();
            }
            window_chrome::setup(app)?;
            Ok(())
        })
        .on_window_event(|_, event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                claude_accounts::cancel_all();
                codex_accounts::cancel_all();
                antigravity_accounts::shutdown();
                antigravity_popup::stop_all();
            }
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap_snapshot,
            discover_clients,
            toggle_antigravity_popup_suppressor,
            antigravity_popup_status,
            reset_antigravity_login,
            migrate_v1_profiles,
            codex_orchestration_status,
            apply_codex_orchestration_settings,
            open_data_dir,
            launch_client,
            restart_client,
            release_info,
            check_for_update,
            install_verified_update,
            list_profiles,
            codex_session_summary,
            codex_model_settings,
            codex_save_model_settings,
            codex_sync_models,
            codex_threads,
            codex_rollout_inspect,
            codex_rollout_newline_plan,
            codex_apply_rollout_newline_repair,
            codex_repair_rollout_provider,
            codex_restore_rollout_provider,
            capture_codex_account,
            capture_antigravity_account,
            save_api_profile,
            network_settings,
            save_network_settings,
            codex_quota,
            antigravity_quota,
            update_codex_api_settings,
            sync_codex_upstream_models,
            switch_hybrid,
            delete_profile,
            switch_profile,
            switch_profile_and_activate,
            switch_hybrid_and_activate,
            activate_new_codex_account,
            clear_current_login,
            import_claude_live_settings,
            begin_antigravity_login,
            poll_antigravity_login,
            cancel_antigravity_login,
            begin_codex_login,
            poll_codex_login,
            cancel_codex_login,
            claude_global_settings_status,
            apply_claude_global_settings,
            begin_claude_login,
            poll_claude_login,
            cancel_claude_login,
            capture_claude_account,
        ])
        .run(tauri::generate_context!())
        .expect("error while running CCA V2");
}

#[cfg(test)]
mod release_tests {
    use super::version_is_newer;

    #[test]
    fn semver_update_order_handles_prerelease_versions() {
        assert!(version_is_newer("0.2.0", "0.2.0-1"));
        assert!(version_is_newer("v0.2.1", "0.2.0-1"));
        assert!(version_is_newer("v2-v0.3.0", "0.2.0-1"));
        assert!(!version_is_newer("0.2.0-1", "0.2.0"));
        assert!(!version_is_newer("not-a-version", "0.2.0-1"));
    }
}
