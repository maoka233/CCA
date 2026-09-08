use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::{
    core::{
        operation::{OperationPhase, OperationState},
        repository::atomic_write,
        AppStateSnapshot, HealthState, OperationEvent, PersistedState, ProfileKind,
        ProfileRepository, RuntimeState, TargetState,
    },
    platform::PlatformAdapter,
};

use super::{ProviderAdapter, ProviderError};

const SERVICE: &str = "claude";
const MANAGED_ENV_KEYS: &[&str] = &[
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_REASONING_MODEL",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
    "ANTHROPIC_CUSTOM_MODEL_OPTION",
    "ANTHROPIC_CUSTOM_MODEL_OPTION_NAME",
    "CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY",
];

#[derive(Default)]
pub struct ClaudeProvider;

#[derive(Debug, Serialize, Deserialize)]
struct ActiveMarker {
    profile_id: String,
}

impl ProviderAdapter for ClaudeProvider {
    fn service_key(&self) -> &'static str {
        SERVICE
    }

    fn inspect(&self, platform: &dyn PlatformAdapter) -> Result<AppStateSnapshot, ProviderError> {
        let repository = ProfileRepository::new(platform.config_root());
        let marker = read_active_marker(&repository).map_err(provider_io)?;
        let profile = match marker.as_deref() {
            Some(id) => repository.load(SERVICE, id).map_err(provider_error)?,
            None => None,
        };
        let settings = read_json_object(&claude_settings_path()).map_err(provider_io)?;
        let aligned = profile.as_ref().is_some_and(|record| {
            if record.kind == ProfileKind::Account {
                oauth_matches_live(platform, record, &settings)
            } else {
                profile_matches_settings(record, &settings)
            }
        });
        let active = profile.as_ref().map(|record| record.id.clone());
        let running = platform
            .client_running(&["claude", "claude.exe"])
            .unwrap_or(false);
        Ok(AppStateSnapshot {
            service: SERVICE.into(),
            desired: TargetState {
                account_profile: if profile
                    .as_ref()
                    .is_some_and(|p| p.kind == ProfileKind::Account)
                {
                    active.clone()
                } else {
                    None
                },
                api_profile: if profile.as_ref().is_some_and(|p| p.kind == ProfileKind::Api) {
                    active.clone()
                } else {
                    None
                },
            },
            persisted: PersistedState {
                account_profile: if profile
                    .as_ref()
                    .is_some_and(|p| p.kind == ProfileKind::Account)
                {
                    active.clone()
                } else {
                    None
                },
                api_profile: if profile.as_ref().is_some_and(|p| p.kind == ProfileKind::Api) {
                    active
                } else {
                    None
                },
                config_revision: None,
            },
            // Claude Code reloads apiKeyHelper/live settings on later requests, but V2
            // deliberately does not call that "runtime verified" without a runtime probe.
            runtime: RuntimeState {
                identity: None,
                provider_id: None,
                verified: false,
                running,
                reload_required: running && aligned,
            },
            health: if aligned {
                HealthState::Healthy
            } else if profile.is_some() {
                HealthState::Warning
            } else {
                HealthState::Unknown
            },
            detail: if aligned {
                "Claude live settings match the active V2 profile; runtime adoption is checked separately.".into()
            } else if profile.is_some() {
                "The active V2 Claude profile does not match ~/.claude/settings.json.".into()
            } else {
                "No native V2 Claude profile is active yet.".into()
            },
        })
    }

    fn switch(
        &self,
        platform: &dyn PlatformAdapter,
        target: TargetState,
    ) -> Result<Vec<OperationEvent>, ProviderError> {
        if let Some(id) = target.account_profile.as_deref() {
            if target.api_profile.is_some() {
                return Err(ProviderError::Unsupported(
                    "Claude OAuth 与 API 不能作为同一路由同时应用。".into(),
                ));
            }
            return switch_oauth_account(platform, id);
        }
        let profile_id = target
            .api_profile
            .as_deref()
            .ok_or_else(|| ProviderError::Failed("请选择 Claude 账号或 API。".into()))?;
        let repository = ProfileRepository::new(platform.config_root());
        let profile = repository
            .load(SERVICE, profile_id)
            .map_err(provider_error)?
            .ok_or_else(|| {
                ProviderError::Failed(format!("Claude profile not found: {profile_id}"))
            })?;
        if profile.kind != ProfileKind::Api {
            return Err(ProviderError::Unsupported(
                "native Claude account switching is not migrated yet".into(),
            ));
        }
        let secret_ref = profile
            .secret_ref
            .as_deref()
            .ok_or_else(|| ProviderError::Failed("profile has no secret reference".into()))?;
        if platform
            .load_secret(&crate::core::secret::namespace(SERVICE), secret_ref)
            .map_err(platform_error)?
            .is_none()
        {
            return Err(ProviderError::Failed(
                "profile secret is missing from the OS credential store".into(),
            ));
        }

        let operation_id = Uuid::new_v4();
        let mut events = vec![event(
            operation_id,
            OperationPhase::Prepare,
            OperationState::Running,
            "Validated Claude profile and OS credential",
            true,
            1,
            3,
        )];
        let helper = helper_command(profile_id).map_err(provider_io)?;
        let settings_path = claude_settings_path();
        let mut settings = read_json_object(&settings_path).map_err(provider_io)?;
        apply_profile_to_settings(&profile.connection, &helper, &mut settings);
        atomic_write(
            &settings_path,
            &serde_json::to_vec_pretty(&settings)
                .map_err(|e| ProviderError::Failed(e.to_string()))?,
        )
        .map_err(provider_io)?;
        events.push(event(
            operation_id,
            OperationPhase::Commit,
            OperationState::Running,
            "Committed Claude live settings",
            false,
            2,
            3,
        ));
        write_active_marker(&repository, profile_id).map_err(provider_io)?;
        events.push(event(
            operation_id,
            OperationPhase::Complete,
            OperationState::Succeeded,
            "Claude API profile applied; runtime adoption remains observable state",
            false,
            3,
            3,
        ));
        Ok(events)
    }
}

fn oauth_matches_live(
    platform: &dyn PlatformAdapter,
    profile: &crate::core::ProfileRecord,
    settings: &Map<String, Value>,
) -> bool {
    if settings.contains_key("apiKeyHelper") {
        return false;
    }
    if settings
        .get("env")
        .and_then(Value::as_object)
        .is_some_and(|env| {
            [
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN",
            ]
            .iter()
            .any(|key| {
                env.get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            })
        })
    {
        return false;
    }
    let check = (|| -> Option<bool> {
        let live: Value = serde_json::from_slice(&fs::read(oauth_paths().0).ok()?).ok()?;
        let saved: Value = serde_json::from_slice(
            &platform
                .load_secret(
                    &crate::core::secret::namespace(SERVICE),
                    profile.secret_ref.as_deref()?,
                )
                .ok()??,
        )
        .ok()?;
        let a = live.get("claudeAiOauth")?;
        let b = crate::claude_accounts::credentials(&saved).get("claudeAiOauth")?;
        Some(["refreshToken", "accessToken"].iter().any(|key| {
            a.get(*key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .is_some_and(|s| b.get(*key).and_then(Value::as_str) == Some(s))
        }))
    })();
    check.unwrap_or(false)
}

fn oauth_paths() -> (PathBuf, PathBuf) {
    let settings = claude_settings_path();
    let home = settings.parent().unwrap_or(Path::new("."));
    let custom =
        env::var_os("CCA_V2_CLAUDE_HOME").is_some() || env::var_os("CLAUDE_CONFIG_DIR").is_some();
    let global = if custom {
        home.join(".claude.json")
    } else {
        home.parent().unwrap_or(home).join(".claude.json")
    };
    (home.join(".credentials.json"), global)
}

pub(crate) fn account_settings(settings: &mut Map<String, Value>) {
    let env = settings
        .entry("env")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(env) = env.as_object_mut() {
        for key in MANAGED_ENV_KEYS {
            env.remove(*key);
        }
        for key in [
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
        ] {
            env.remove(key);
        }
    }
    settings.remove("apiKeyHelper");
}

fn switch_oauth_account(
    platform: &dyn PlatformAdapter,
    profile_id: &str,
) -> Result<Vec<OperationEvent>, ProviderError> {
    let (auth_path, global_path) = oauth_paths();
    switch_oauth_account_at(
        platform,
        profile_id,
        claude_settings_path(),
        auth_path,
        global_path,
    )
}

pub(crate) fn switch_oauth_account_at(
    platform: &dyn PlatformAdapter,
    profile_id: &str,
    settings_path: PathBuf,
    auth_path: PathBuf,
    global_path: PathBuf,
) -> Result<Vec<OperationEvent>, ProviderError> {
    let repository = ProfileRepository::new(platform.config_root());
    let profile = repository
        .load(SERVICE, profile_id)
        .map_err(provider_error)?
        .ok_or_else(|| ProviderError::Failed("找不到 Claude 账号。".into()))?;
    if profile.kind != ProfileKind::Account {
        return Err(ProviderError::Failed("所选配置不是 OAuth 账号。".into()));
    }
    let key = profile
        .secret_ref
        .as_deref()
        .ok_or_else(|| ProviderError::Failed("账号未关联凭据。".into()))?;
    let bytes = platform
        .load_secret(&crate::core::secret::namespace(SERVICE), key)
        .map_err(platform_error)?
        .ok_or_else(|| ProviderError::Failed("系统凭据库中找不到此账号，请重新授权。".into()))?;
    let bundle: Value = serde_json::from_slice(&bytes).map_err(provider_error)?;
    let auth = crate::claude_accounts::credentials(&bundle);
    crate::claude_accounts::validate_credentials(auth).map_err(ProviderError::Failed)?;
    let marker = repository.active_marker(SERVICE).map_err(provider_error)?;
    let mut settings = read_json_object(&settings_path).map_err(provider_io)?;
    account_settings(&mut settings);
    let mut live = read_json_object(&auth_path).map_err(provider_io)?;
    live.insert("claudeAiOauth".into(), auth["claudeAiOauth"].clone());
    let mut global = read_json_object(&global_path).map_err(provider_io)?;
    if let Some(account) = bundle
        .get("oauth_account")
        .filter(|a| a.is_object() && !a.as_object().unwrap().is_empty())
    {
        global.insert("oauthAccount".into(), account.clone());
    } else {
        global.remove("oauthAccount");
    }
    let batch = crate::core::transaction::FileBatch::capture([
        settings_path.clone(),
        auth_path.clone(),
        global_path.clone(),
        marker.clone(),
    ])
    .map_err(provider_io)?;
    let writes = vec![
        (
            settings_path,
            serde_json::to_vec_pretty(&settings).map_err(provider_error)?,
        ),
        (
            auth_path.clone(),
            serde_json::to_vec_pretty(&live).map_err(provider_error)?,
        ),
        (
            global_path,
            serde_json::to_vec_pretty(&global).map_err(provider_error)?,
        ),
        (
            marker,
            serde_json::to_vec_pretty(&ActiveMarker {
                profile_id: profile_id.into(),
            })
            .map_err(provider_error)?,
        ),
    ];
    batch.apply(&writes).map_err(provider_io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&auth_path, fs::Permissions::from_mode(0o600)).map_err(provider_io)?;
    }
    let id = Uuid::new_v4();
    Ok(vec![event(id,OperationPhase::Complete,OperationState::Succeeded,"Claude OAuth 账号已应用；API 连接与 apiKeyHelper 已清理。请重新打开现有 Claude Code 会话以采用新账号。",false,1,1)])
}

pub fn secret_namespace() -> String {
    crate::core::secret::namespace(SERVICE)
}

pub fn claude_settings_path() -> PathBuf {
    if let Some(home) = env::var_os("CCA_V2_CLAUDE_HOME")
        .or_else(|| env::var_os("CLAUDE_CONFIG_DIR"))
        .map(PathBuf::from)
    {
        return home.join("settings.json");
    }
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".claude/settings.json")
}

pub(crate) fn helper_command(profile_id: &str) -> std::io::Result<String> {
    let executable = env::current_exe()?;
    let path = executable.to_string_lossy();
    #[cfg(target_os = "windows")]
    return Ok(format!(
        "\"{}\" credential-helper {} {}",
        path.replace('"', "\""),
        SERVICE,
        profile_id
    ));
    #[cfg(not(target_os = "windows"))]
    return Ok(format!(
        "{} credential-helper {} {}",
        shell_quote(&path),
        SERVICE,
        shell_quote(profile_id)
    ));
}

#[cfg(not(target_os = "windows"))]
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn read_json_object(path: &Path) -> std::io::Result<Map<String, Value>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Map<String, Value>>(&bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error),
    }
}

fn apply_profile_to_settings(
    connection: &BTreeMap<String, String>,
    helper: &str,
    settings: &mut Map<String, Value>,
) {
    let mut env = settings
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in MANAGED_ENV_KEYS {
        env.remove(*key);
    }
    for (key, value) in connection {
        if MANAGED_ENV_KEYS.contains(&key.as_str()) && !value.trim().is_empty() {
            env.insert(key.clone(), Value::String(value.clone()));
        }
    }
    // The auth value comes from Keychain/Credential Manager through the helper.
    env.remove("ANTHROPIC_API_KEY");
    env.remove("ANTHROPIC_AUTH_TOKEN");
    settings.insert("env".into(), Value::Object(env));
    settings.insert("apiKeyHelper".into(), Value::String(helper.into()));
}

fn profile_matches_settings(
    profile: &crate::core::ProfileRecord,
    settings: &Map<String, Value>,
) -> bool {
    let Some(helper) = settings.get("apiKeyHelper").and_then(Value::as_str) else {
        return false;
    };
    if !helper.contains(&profile.id) {
        return false;
    }
    let env = settings.get("env").and_then(Value::as_object);
    profile
        .connection
        .iter()
        .filter(|(key, _)| MANAGED_ENV_KEYS.contains(&key.as_str()))
        .all(|(key, value)| {
            env.and_then(|map| map.get(key)).and_then(Value::as_str) == Some(value.as_str())
        })
}

fn read_active_marker(repository: &ProfileRepository) -> std::io::Result<Option<String>> {
    let path = repository
        .active_marker(SERVICE)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    match fs::read(path) {
        Ok(bytes) => {
            let marker: ActiveMarker = serde_json::from_slice(&bytes)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            Ok(Some(marker.profile_id))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write_active_marker(repository: &ProfileRepository, profile_id: &str) -> std::io::Result<()> {
    let path = repository
        .active_marker(SERVICE)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let bytes = serde_json::to_vec_pretty(&ActiveMarker {
        profile_id: profile_id.into(),
    })
    .map_err(std::io::Error::other)?;
    atomic_write(&path, &bytes)
}

fn event(
    id: Uuid,
    phase: OperationPhase,
    state: OperationState,
    message: &str,
    cancellable: bool,
    completed: u32,
    total: u32,
) -> OperationEvent {
    OperationEvent {
        operation_id: id,
        service: SERVICE.into(),
        phase,
        state,
        message: message.into(),
        completed_steps: Some(completed),
        total_steps: Some(total),
        cancellable,
    }
}

fn provider_io(error: std::io::Error) -> ProviderError {
    ProviderError::Failed(error.to_string())
}
fn provider_error(error: impl std::fmt::Display) -> ProviderError {
    ProviderError::Failed(error.to_string())
}
fn platform_error(error: impl std::fmt::Display) -> ProviderError {
    ProviderError::Failed(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{ProfileKind, ProfileRecord};

    fn profile() -> ProfileRecord {
        ProfileRecord {
            id: "work-api".into(),
            service: SERVICE.into(),
            name: "Work".into(),
            kind: ProfileKind::Api,
            account: None,
            connection: BTreeMap::from([
                (
                    "ANTHROPIC_BASE_URL".into(),
                    "https://api.example.invalid".into(),
                ),
                (
                    "ANTHROPIC_DEFAULT_SONNET_MODEL".into(),
                    "example-sonnet".into(),
                ),
            ]),
            secret_ref: Some("work-api".into()),
        }
    }

    #[test]
    fn live_settings_never_contain_the_api_secret() {
        let mut settings = Map::from_iter([
            ("theme".into(), Value::String("dark".into())),
            (
                "env".into(),
                serde_json::json!({"ANTHROPIC_API_KEY":"old-secret", "UNMANAGED":"keep"}),
            ),
        ]);
        apply_profile_to_settings(
            &profile().connection,
            "'/Applications/CCA.app/cca-v2' credential-helper claude work-api",
            &mut settings,
        );
        let text = serde_json::to_string(&settings).unwrap();
        assert!(!text.contains("old-secret"));
        assert_eq!(settings["env"]["UNMANAGED"], "keep");
        assert_eq!(settings["theme"], "dark");
        assert!(profile_matches_settings(&profile(), &settings));
    }
}
