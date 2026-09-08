use std::{
    env, fs,
    path::{Path, PathBuf},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use toml_edit::{value, DocumentMut, Item, Table};
use uuid::Uuid;

use crate::{
    core::{
        native_proxy::NativeCredentialProxy,
        operation::{OperationPhase, OperationState},
        proxy::{CredentialProxy, ProxyRequest},
        transaction::FileBatch,
        AccountIdentity, AppStateSnapshot, HealthState, IdentityMatch, OperationEvent,
        PersistedState, ProfileKind, ProfileRecord, ProfileRepository, RuntimeState, TargetState,
    },
    platform::PlatformAdapter,
};

use super::{ProviderAdapter, ProviderError};

const SERVICE: &str = "codex";

fn observed_runtime(
    running: bool,
    disk_aligned: bool,
    provider_id: Option<String>,
) -> RuntimeState {
    RuntimeState {
        identity: None,
        provider_id,
        verified: false,
        running,
        // Lack of a runtime probe is not evidence of a mismatch. Request review
        // only when an observed running client's disk configuration is misaligned.
        reload_required: running && !disk_aligned,
    }
}

#[cfg(test)]
mod runtime_observation_tests {
    use super::*;
    #[test]
    fn aligned_running_desktop_is_unverified_not_mismatched() {
        let state = observed_runtime(true, true, Some("test-api".into()));
        assert!(state.running && !state.verified && !state.reload_required);
    }
    #[test]
    fn disk_mismatch_and_stopped_client_remain_distinct() {
        assert!(observed_runtime(true, false, None).reload_required);
        let stopped = observed_runtime(false, false, None);
        assert!(!stopped.running && !stopped.verified && !stopped.reload_required);
    }
}

fn credential_proxy() -> Result<Box<dyn CredentialProxy>, ProviderError> {
    // The credential proxy is always native; old environment settings cannot revive Python.
    Ok(Box::new(NativeCredentialProxy::new(codex_home())))
}

#[derive(Default)]
pub struct CodexProvider;

#[derive(Debug, Serialize, Deserialize)]
struct ActiveMarker {
    account_profile: Option<String>,
    api_profile: Option<String>,
}

impl ProviderAdapter for CodexProvider {
    fn service_key(&self) -> &'static str {
        SERVICE
    }

    fn inspect(&self, platform: &dyn PlatformAdapter) -> Result<AppStateSnapshot, ProviderError> {
        let repository = ProfileRepository::new(platform.config_root());
        let marker = read_active_marker(&repository).map_err(provider_io)?;
        let config = read_config(&config_path()).map_err(provider_io)?;
        let auth = read_auth(&auth_path()).map_err(provider_io)?;

        let api_profile = marker.as_ref().and_then(|item| item.api_profile.clone());
        let account_profile = marker
            .as_ref()
            .and_then(|item| item.account_profile.clone());
        let hybrid_selected = account_profile.is_some() && api_profile.is_some();
        let aligned = if let (Some(account_id), Some(api_id)) =
            (account_profile.as_deref(), api_profile.as_deref())
        {
            match (
                repository
                    .load(SERVICE, account_id)
                    .map_err(provider_error)?,
                repository.load(SERVICE, api_id).map_err(provider_error)?,
            ) {
                (Some(account), Some(api)) => hybrid_profiles_match_live(
                    &account,
                    &api,
                    &config,
                    &auth,
                    configured_provider_base_url(&api, &config)
                        .unwrap_or_default()
                        .as_str(),
                ),
                _ => false,
            }
        } else if let Some(id) = api_profile.as_deref() {
            repository
                .load(SERVICE, id)
                .map_err(provider_error)?
                .is_some_and(|profile| api_profile_matches_live(&profile, &config, &auth))
        } else if let Some(id) = account_profile.as_deref() {
            repository
                .load(SERVICE, id)
                .map_err(provider_error)?
                .is_some_and(|profile| account_profile_matches_live(&profile, &config, &auth))
        } else {
            false
        };
        let running = platform
            .discover_client(&["Codex", "ChatGPT"])
            .ok()
            .flatten()
            .filter(|client| client.launchable)
            .and_then(|client| platform.client_process_ids(&client).ok())
            .is_some_and(|pids| !pids.is_empty());
        let proxy_verified = if aligned && hybrid_selected {
            api_profile
                .as_deref()
                .and_then(|id| repository.load(SERVICE, id).ok().flatten())
                .is_some_and(|profile| hybrid_proxy_verified(platform, &profile))
        } else {
            true
        };

        Ok(AppStateSnapshot {
            service: SERVICE.into(),
            desired: TargetState {
                account_profile: account_profile.clone(),
                api_profile: api_profile.clone(),
            },
            persisted: PersistedState {
                account_profile,
                api_profile,
                config_revision: None,
            },
            // V2 does not claim Desktop/app-server runtime adoption until a native
            // runtime probe is migrated. Disk alignment is deliberately separate.
            runtime: observed_runtime(running, aligned, selected_provider(&config)),
            health: if aligned && proxy_verified {
                HealthState::Healthy
            } else if marker.is_some() {
                HealthState::Warning
            } else {
                HealthState::Unknown
            },
            detail: if aligned && hybrid_selected && proxy_verified {
                "Codex Hybrid auth/config and owner-scoped credential proxy are verified; Desktop runtime adoption is not yet verified.".into()
            } else if aligned && hybrid_selected {
                "Codex Hybrid auth/config match, but the owner-scoped credential proxy is not currently verified.".into()
            } else if aligned {
                "Codex auth.json/config.toml match the active V2 route; runtime adoption is not yet verified.".into()
            } else if marker.is_some() {
                "The active V2 Codex route does not fully match auth.json/config.toml.".into()
            } else {
                "No native V2 Codex route is active yet.".into()
            },
        })
    }

    fn switch(
        &self,
        platform: &dyn PlatformAdapter,
        target: TargetState,
    ) -> Result<Vec<OperationEvent>, ProviderError> {
        if let (Some(account_profile), Some(api_profile)) = (
            target.account_profile.as_deref(),
            target.api_profile.as_deref(),
        ) {
            return switch_hybrid(platform, account_profile, api_profile);
        }
        if let Some(account_profile) = target.account_profile.as_deref() {
            return switch_account(platform, account_profile);
        }
        let profile_id = target.api_profile.as_deref().ok_or_else(|| {
            ProviderError::Unsupported("Codex V2 currently requires an API profile target".into())
        })?;
        let repository = ProfileRepository::new(platform.config_root());
        let profile = repository
            .load(SERVICE, profile_id)
            .map_err(provider_error)?
            .ok_or_else(|| {
                ProviderError::Failed(format!("Codex profile not found: {profile_id}"))
            })?;
        if profile.kind != ProfileKind::Api {
            return Err(ProviderError::Unsupported(
                "native Codex account switching is not migrated yet".into(),
            ));
        }
        let secret_ref = profile
            .secret_ref
            .as_deref()
            .ok_or_else(|| ProviderError::Failed("profile has no secret reference".into()))?;
        let namespace = crate::core::secret::namespace(SERVICE);
        let secret = platform
            .load_secret(&namespace, secret_ref)
            .map_err(platform_error)?
            .ok_or_else(|| {
                ProviderError::Failed(
                    "profile secret is missing from the OS credential store".into(),
                )
            })?;
        let api_key = String::from_utf8(secret)
            .map_err(|_| ProviderError::Failed("Codex API secret is not valid UTF-8".into()))?;
        validate_api_key(&api_key)?;

        let operation_id = Uuid::new_v4();
        let mut events = vec![event(
            operation_id,
            OperationPhase::Prepare,
            OperationState::Running,
            "Validated Codex API profile and OS credential",
            true,
            1,
            4,
        )];

        let auth_path = auth_path();
        let config_path = config_path();
        let marker_path = repository.active_marker(SERVICE).map_err(provider_error)?;
        let auth_bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "auth_mode": "apikey",
            "OPENAI_API_KEY": api_key,
            "tokens": Value::Null,
        }))
        .map_err(provider_error)?;
        let config_bytes = build_api_config(&config_path, &profile).map_err(provider_io)?;
        let marker_bytes = serde_json::to_vec_pretty(&ActiveMarker {
            account_profile: None,
            api_profile: Some(profile_id.into()),
        })
        .map_err(provider_error)?;

        let batch =
            FileBatch::capture([auth_path.clone(), config_path.clone(), marker_path.clone()])
                .map_err(provider_io)?;
        batch
            .apply(&[
                (auth_path.clone(), auth_bytes),
                (config_path.clone(), config_bytes),
                (marker_path.clone(), marker_bytes),
            ])
            .map_err(provider_io)?;
        events.push(event(
            operation_id,
            OperationPhase::Commit,
            OperationState::Running,
            "Committed Codex auth/config/route atomically within the running process",
            false,
            2,
            4,
        ));

        let config = read_config(&config_path).map_err(provider_io)?;
        let auth = read_auth(&auth_path).map_err(provider_io)?;
        if !api_profile_matches_live(&profile, &config, &auth) {
            return match batch.restore_all() {
                Ok(()) => Err(ProviderError::Failed(
                    "Codex persisted postcondition failed after commit; previous live files were restored".into(),
                )),
                Err(rollback_error) => Err(ProviderError::Failed(format!(
                    "Codex persisted postcondition failed after commit and rollback was incomplete: {rollback_error}"
                ))),
            };
        }
        events.push(event(
            operation_id,
            OperationPhase::Validate,
            OperationState::Running,
            "Verified persisted Codex API route",
            false,
            3,
            4,
        ));
        events.push(event(
            operation_id,
            OperationPhase::Complete,
            OperationState::Succeeded,
            "Codex API route applied; Desktop runtime adoption remains independently observable",
            false,
            4,
            4,
        ));
        Ok(events)
    }
}

fn switch_hybrid(
    platform: &dyn PlatformAdapter,
    account_profile_id: &str,
    api_profile_id: &str,
) -> Result<Vec<OperationEvent>, ProviderError> {
    let repository = ProfileRepository::new(platform.config_root());
    let account_profile = repository
        .load(SERVICE, account_profile_id)
        .map_err(provider_error)?
        .ok_or_else(|| {
            ProviderError::Failed(format!(
                "Codex account profile not found: {account_profile_id}"
            ))
        })?;
    let api_profile = repository
        .load(SERVICE, api_profile_id)
        .map_err(provider_error)?
        .ok_or_else(|| {
            ProviderError::Failed(format!("Codex API profile not found: {api_profile_id}"))
        })?;
    if account_profile.kind != ProfileKind::Account || api_profile.kind != ProfileKind::Api {
        return Err(ProviderError::Failed(
            "Hybrid routing requires one account profile and one API profile".into(),
        ));
    }

    let namespace = crate::core::secret::namespace(SERVICE);
    let account_secret_ref = account_profile.secret_ref.as_deref().ok_or_else(|| {
        ProviderError::Failed("account profile has no credential reference".into())
    })?;
    let api_secret_ref = api_profile
        .secret_ref
        .as_deref()
        .ok_or_else(|| ProviderError::Failed("API profile has no credential reference".into()))?;
    let account_auth_bytes = platform
        .load_secret(&namespace, account_secret_ref)
        .map_err(platform_error)?
        .ok_or_else(|| {
            ProviderError::Failed(
                "account credential is missing from the OS credential store".into(),
            )
        })?;
    let account_auth: Value =
        serde_json::from_slice(&account_auth_bytes).map_err(provider_error)?;
    let expected_identity = account_profile.account.as_ref().ok_or_else(|| {
        ProviderError::Failed("account profile is missing identity metadata".into())
    })?;
    let observed_identity =
        identity_from_auth(&account_auth, account_profile_id).ok_or_else(|| {
            ProviderError::Failed("saved ChatGPT credential has no stable user identity".into())
        })?;
    if expected_identity.compare_user(&observed_identity) != IdentityMatch::SameUser {
        return Err(ProviderError::Failed(
            "saved ChatGPT credential does not belong to the selected account profile".into(),
        ));
    }

    let api_secret = platform
        .load_secret(&namespace, api_secret_ref)
        .map_err(platform_error)?
        .ok_or_else(|| {
            ProviderError::Failed("API credential is missing from the OS credential store".into())
        })?;
    let api_key = String::from_utf8(api_secret)
        .map_err(|_| ProviderError::Failed("Codex API secret is not valid UTF-8".into()))?;
    validate_api_key(&api_key)?;
    let provider_id = api_profile
        .connection
        .get("provider_id")
        .cloned()
        .unwrap_or_else(|| provider_id_for_profile(&api_profile.id));
    let upstream_base_url = api_profile
        .connection
        .get("base_url")
        .or_else(|| api_profile.connection.get("OPENAI_BASE_URL"))
        .ok_or_else(|| ProviderError::Failed("Codex API profile is missing base_url".into()))?
        .clone();

    let operation_id = Uuid::new_v4();
    let mut events = vec![event(
        operation_id,
        OperationPhase::Prepare,
        OperationState::Running,
        "Validated Hybrid account ownership and API credential",
        true,
        1,
        5,
    )];

    let proxy = credential_proxy()?;
    let lease = proxy
        .ensure(ProxyRequest {
            profile_id: &api_profile.id,
            provider_id: &provider_id,
            upstream_base_url: &upstream_base_url,
            api_key: &api_key,
        })
        .map_err(|error| ProviderError::Failed(error.to_string()))?;
    events.push(event(
        operation_id,
        OperationPhase::Validate,
        OperationState::Running,
        format!("Verified owner-scoped credential proxy {}", lease.owner_id),
        true,
        2,
        5,
    ));

    let auth_path = auth_path();
    let config_path = config_path();
    let marker_path = repository.active_marker(SERVICE).map_err(provider_error)?;
    let config_bytes = build_hybrid_config(&config_path, &api_profile, &lease.proxy_base_url)
        .map_err(provider_io)?;
    let marker_bytes = serde_json::to_vec_pretty(&ActiveMarker {
        account_profile: Some(account_profile_id.into()),
        api_profile: Some(api_profile_id.into()),
    })
    .map_err(provider_error)?;

    let batch = FileBatch::capture([auth_path.clone(), config_path.clone(), marker_path.clone()])
        .map_err(provider_io)?;
    batch
        .apply(&[
            (auth_path.clone(), account_auth_bytes),
            (config_path.clone(), config_bytes),
            (marker_path.clone(), marker_bytes),
        ])
        .map_err(provider_io)?;
    events.push(event(
        operation_id,
        OperationPhase::Commit,
        OperationState::Running,
        "Committed Hybrid account/config/route after proxy verification",
        false,
        3,
        5,
    ));

    let config = read_config(&config_path).map_err(provider_io)?;
    let auth = read_auth(&auth_path).map_err(provider_io)?;
    if !hybrid_profiles_match_live(
        &account_profile,
        &api_profile,
        &config,
        &auth,
        &lease.proxy_base_url,
    ) {
        return match batch.restore_all() {
            Ok(()) => Err(ProviderError::Failed(
                "Codex Hybrid persisted postcondition failed; previous live files were restored"
                    .into(),
            )),
            Err(rollback_error) => Err(ProviderError::Failed(format!(
                "Codex Hybrid postcondition failed and rollback was incomplete: {rollback_error}"
            ))),
        };
    }
    events.push(event(
        operation_id,
        OperationPhase::Validate,
        OperationState::Running,
        "Verified persisted Hybrid account identity and loopback provider route",
        false,
        4,
        5,
    ));
    events.push(event(
        operation_id,
        OperationPhase::Complete,
        OperationState::Succeeded,
        "Codex Hybrid route applied; Desktop runtime adoption remains independently observable",
        false,
        5,
        5,
    ));
    Ok(events)
}

pub fn capture_live_account(
    platform: &dyn PlatformAdapter,
    profile_id: &str,
    name: &str,
) -> Result<ProfileRecord, ProviderError> {
    let repository = ProfileRepository::new(platform.config_root());
    let bytes = fs::read(auth_path()).map_err(provider_io)?;
    let auth: Value = serde_json::from_slice(&bytes).map_err(provider_error)?;
    if auth.get("auth_mode").and_then(Value::as_str) != Some("chatgpt") {
        return Err(ProviderError::Failed(
            "current Codex auth.json is not a ChatGPT account login".into(),
        ));
    }
    let identity = identity_from_auth(&auth, profile_id).ok_or_else(|| {
        ProviderError::Failed(
            "current ChatGPT auth has no stable subject/email identity; refusing to capture an ambiguous account".into(),
        )
    })?;
    let record = ProfileRecord {
        id: profile_id.into(),
        service: SERVICE.into(),
        name: name.into(),
        kind: ProfileKind::Account,
        account: Some(identity),
        connection: Default::default(),
        secret_ref: Some(profile_id.into()),
    };
    record.validate().map_err(ProviderError::Failed)?;
    let namespace = crate::core::secret::namespace(SERVICE);
    platform
        .store_secret(&namespace, profile_id, &bytes)
        .map_err(platform_error)?;
    if let Err(error) = repository.save(&record) {
        let _ = platform.delete_secret(&namespace, profile_id);
        return Err(provider_error(error));
    }
    Ok(record)
}

fn switch_account(
    platform: &dyn PlatformAdapter,
    profile_id: &str,
) -> Result<Vec<OperationEvent>, ProviderError> {
    let repository = ProfileRepository::new(platform.config_root());
    let profile = repository
        .load(SERVICE, profile_id)
        .map_err(provider_error)?
        .ok_or_else(|| {
            ProviderError::Failed(format!("Codex account profile not found: {profile_id}"))
        })?;
    if profile.kind != ProfileKind::Account {
        return Err(ProviderError::Failed(format!(
            "{profile_id} is not a Codex account profile"
        )));
    }
    let secret_ref = profile.secret_ref.as_deref().ok_or_else(|| {
        ProviderError::Failed("account profile has no credential reference".into())
    })?;
    let namespace = crate::core::secret::namespace(SERVICE);
    let auth_bytes = platform
        .load_secret(&namespace, secret_ref)
        .map_err(platform_error)?
        .ok_or_else(|| {
            ProviderError::Failed(
                "account credential is missing from the OS credential store".into(),
            )
        })?;
    let auth: Value = serde_json::from_slice(&auth_bytes).map_err(provider_error)?;
    if auth.get("auth_mode").and_then(Value::as_str) != Some("chatgpt") {
        return Err(ProviderError::Failed(
            "saved account credential is not ChatGPT auth".into(),
        ));
    }
    let saved_identity = profile.account.as_ref().ok_or_else(|| {
        ProviderError::Failed("account profile is missing identity metadata".into())
    })?;
    let credential_identity = identity_from_auth(&auth, profile_id).ok_or_else(|| {
        ProviderError::Failed("saved ChatGPT credential has no stable user identity".into())
    })?;
    if saved_identity.compare_user(&credential_identity) != IdentityMatch::SameUser {
        return Err(ProviderError::Failed(
            "saved ChatGPT credential does not belong to this profile; refusing cross-user overwrite".into(),
        ));
    }

    let operation_id = Uuid::new_v4();
    let mut events = vec![event(
        operation_id,
        OperationPhase::Prepare,
        OperationState::Running,
        "Validated Codex account identity and OS credential ownership",
        true,
        1,
        4,
    )];
    let auth_path = auth_path();
    let config_path = config_path();
    let marker_path = repository.active_marker(SERVICE).map_err(provider_error)?;
    let config_bytes = build_account_config(&config_path).map_err(provider_io)?;
    let marker_bytes = serde_json::to_vec_pretty(&ActiveMarker {
        account_profile: Some(profile_id.into()),
        api_profile: None,
    })
    .map_err(provider_error)?;
    let batch = FileBatch::capture([auth_path.clone(), config_path.clone(), marker_path.clone()])
        .map_err(provider_io)?;
    batch
        .apply(&[
            (auth_path.clone(), auth_bytes),
            (config_path.clone(), config_bytes),
            (marker_path.clone(), marker_bytes),
        ])
        .map_err(provider_io)?;
    events.push(event(
        operation_id,
        OperationPhase::Commit,
        OperationState::Running,
        "Committed Codex account auth/config/route",
        false,
        2,
        4,
    ));

    let config = read_config(&config_path).map_err(provider_io)?;
    let auth = read_auth(&auth_path).map_err(provider_io)?;
    if !account_profile_matches_live(&profile, &config, &auth) {
        return match batch.restore_all() {
            Ok(()) => Err(ProviderError::Failed(
                "Codex account persisted postcondition failed; previous live files were restored"
                    .into(),
            )),
            Err(rollback_error) => Err(ProviderError::Failed(format!(
                "Codex account postcondition failed and rollback was incomplete: {rollback_error}"
            ))),
        };
    }
    events.push(event(
        operation_id,
        OperationPhase::Validate,
        OperationState::Running,
        "Verified persisted Codex account identity and native provider selection",
        false,
        3,
        4,
    ));
    events.push(event(
        operation_id,
        OperationPhase::Complete,
        OperationState::Succeeded,
        "Codex account route applied; Desktop runtime adoption remains independently observable",
        false,
        4,
        4,
    ));
    Ok(events)
}

pub fn codex_home() -> PathBuf {
    if let Some(path) = env::var_os("CCA_V2_CODEX_HOME").map(PathBuf::from) {
        return path;
    }
    env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".codex"))
        })
        .or_else(|| {
            env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .map(|home| home.join(".codex"))
        })
        .unwrap_or_else(|| PathBuf::from(".codex"))
}

fn auth_path() -> PathBuf {
    codex_home().join("auth.json")
}
fn config_path() -> PathBuf {
    codex_home().join("config.toml")
}

fn read_auth(path: &Path) -> std::io::Result<Value> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(error),
    }
}

fn read_config(path: &Path) -> std::io::Result<DocumentMut> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .parse::<DocumentMut>()
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(error) => Err(error),
    }
}

fn apply_profile_model_settings(document: &mut DocumentMut, profile: &crate::core::ProfileRecord) {
    if let Some(tier) = profile
        .connection
        .get("service_tier")
        .filter(|value| !value.trim().is_empty())
    {
        document["service_tier"] = value(tier.clone());
    } else {
        document.remove("service_tier");
    }
}

fn build_api_config(path: &Path, profile: &crate::core::ProfileRecord) -> std::io::Result<Vec<u8>> {
    let mut document = read_config(path)?;
    let provider_id = profile
        .connection
        .get("provider_id")
        .cloned()
        .unwrap_or_else(|| provider_id_for_profile(&profile.id));
    let provider_name = profile
        .connection
        .get("provider_name")
        .cloned()
        .unwrap_or_else(|| profile.name.clone());
    let base_url = profile
        .connection
        .get("base_url")
        .or_else(|| profile.connection.get("OPENAI_BASE_URL"))
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Codex API profile is missing base_url",
            )
        })?;

    document["model_provider"] = value(provider_id.clone());
    document["preferred_auth_method"] = value("apikey");
    apply_profile_model_settings(&mut document, profile);
    if let Some(model) = profile
        .connection
        .get("model")
        .filter(|value| !value.trim().is_empty())
    {
        document["model"] = value(model.clone());
    }
    for (connection_key, config_key) in [
        ("model_reasoning_effort", "model_reasoning_effort"),
        ("model_verbosity", "model_verbosity"),
        ("plan_mode_reasoning_effort", "plan_mode_reasoning_effort"),
        ("model_reasoning_summary", "model_reasoning_summary"),
        ("model_catalog_json", "model_catalog_json"),
    ] {
        if let Some(setting) = profile
            .connection
            .get(connection_key)
            .filter(|value| !value.trim().is_empty())
        {
            document[config_key] = value(setting.clone());
        }
    }
    if let Some(limit) = profile
        .connection
        .get("model_auto_compact_token_limit")
        .filter(|value| !value.trim().is_empty())
    {
        let parsed = limit.parse::<i64>().map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "model_auto_compact_token_limit must be an integer",
            )
        })?;
        document["model_auto_compact_token_limit"] = value(parsed);
    }

    if document
        .get("model_providers")
        .and_then(Item::as_table)
        .is_none()
    {
        document.insert("model_providers", Item::Table(Table::new()));
    }
    let providers = document
        .get_mut("model_providers")
        .and_then(Item::as_table_mut)
        .ok_or_else(|| std::io::Error::other("model_providers is not a table"))?;
    let mut provider = Table::new();
    provider["name"] = value(provider_name);
    provider["base_url"] = value(base_url.clone());
    provider["wire_api"] = value("responses");
    provider["requires_openai_auth"] = value(true);
    providers.insert(&provider_id, Item::Table(provider));

    Ok(document.to_string().into_bytes())
}

fn build_account_config(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut document = read_config(path)?;
    document.remove("model_provider");
    document.remove("preferred_auth_method");
    document["model_auto_compact_token_limit"] = value(450_000);
    Ok(document.to_string().into_bytes())
}

fn build_hybrid_config(
    path: &Path,
    api_profile: &ProfileRecord,
    proxy_base_url: &str,
) -> std::io::Result<Vec<u8>> {
    let mut document = read_config(path)?;
    let provider_id = api_profile
        .connection
        .get("provider_id")
        .cloned()
        .unwrap_or_else(|| provider_id_for_profile(&api_profile.id));
    let provider_name = api_profile
        .connection
        .get("provider_name")
        .cloned()
        .unwrap_or_else(|| api_profile.name.clone());
    if !(proxy_base_url.starts_with("http://127.0.0.1:")
        || proxy_base_url.starts_with("http://localhost:"))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Hybrid provider must terminate at a loopback credential proxy",
        ));
    }
    document["model_provider"] = value(provider_id.clone());
    document["preferred_auth_method"] = value("chatgpt");
    apply_profile_model_settings(&mut document, api_profile);
    if document
        .get("model_providers")
        .and_then(Item::as_table)
        .is_none()
    {
        document.insert("model_providers", Item::Table(Table::new()));
    }
    let providers = document
        .get_mut("model_providers")
        .and_then(Item::as_table_mut)
        .ok_or_else(|| std::io::Error::other("model_providers is not a table"))?;
    let mut provider = Table::new();
    provider["name"] = value(provider_name);
    provider["base_url"] = value(proxy_base_url.to_string());
    provider["wire_api"] = value("responses");
    provider["requires_openai_auth"] = value(true);
    providers.insert(&provider_id, Item::Table(provider));
    Ok(document.to_string().into_bytes())
}

pub(crate) fn identity_from_auth(auth: &Value, profile_id: &str) -> Option<AccountIdentity> {
    if auth.get("auth_mode").and_then(Value::as_str) != Some("chatgpt") {
        return None;
    }
    let tokens = auth.get("tokens")?.as_object()?;
    let id_token = tokens.get("id_token")?.as_str()?;
    let payload = id_token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload.as_bytes()).ok()?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    let subject = claims.get("sub").and_then(Value::as_str).map(str::to_owned);
    let email = claims
        .get("email")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if subject.is_none() && email.is_none() {
        return None;
    }
    let workspace_id = claims
        .get("https://api.openai.com/auth")
        .and_then(Value::as_object)
        .and_then(|map| map.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            tokens
                .get("account_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    Some(AccountIdentity {
        profile_id: profile_id.into(),
        subject,
        email,
        workspace_id,
    })
}

fn account_profile_matches_live(
    profile: &ProfileRecord,
    config: &DocumentMut,
    auth: &Value,
) -> bool {
    if profile.kind != ProfileKind::Account || selected_provider(config).is_some() {
        return false;
    }
    let Some(expected) = profile.account.as_ref() else {
        return false;
    };
    let Some(observed) = identity_from_auth(auth, &profile.id) else {
        return false;
    };
    expected.compare_user(&observed) == IdentityMatch::SameUser
}

fn selected_provider(config: &DocumentMut) -> Option<String> {
    config
        .get("model_provider")
        .and_then(Item::as_str)
        .map(str::to_owned)
}

fn configured_provider_base_url(profile: &ProfileRecord, config: &DocumentMut) -> Option<String> {
    let provider_id = profile
        .connection
        .get("provider_id")
        .cloned()
        .unwrap_or_else(|| provider_id_for_profile(&profile.id));
    config
        .get("model_providers")
        .and_then(Item::as_table)
        .and_then(|table| table.get(&provider_id))
        .and_then(Item::as_table)
        .and_then(|table| table.get("base_url"))
        .and_then(Item::as_str)
        .map(str::to_owned)
}

fn hybrid_profiles_match_live(
    account_profile: &ProfileRecord,
    api_profile: &ProfileRecord,
    config: &DocumentMut,
    auth: &Value,
    expected_proxy_base_url: &str,
) -> bool {
    if account_profile.kind != ProfileKind::Account || api_profile.kind != ProfileKind::Api {
        return false;
    }
    let Some(expected_identity) = account_profile.account.as_ref() else {
        return false;
    };
    let Some(observed_identity) = identity_from_auth(auth, &account_profile.id) else {
        return false;
    };
    if expected_identity.compare_user(&observed_identity) != IdentityMatch::SameUser {
        return false;
    }
    let provider_id = api_profile
        .connection
        .get("provider_id")
        .cloned()
        .unwrap_or_else(|| provider_id_for_profile(&api_profile.id));
    let preferred_auth = config.get("preferred_auth_method").and_then(Item::as_str);
    let configured_base = configured_provider_base_url(api_profile, config);
    let loopback = configured_base.as_deref().is_some_and(|value| {
        value.starts_with("http://127.0.0.1:") || value.starts_with("http://localhost:")
    });
    selected_provider(config).as_deref() == Some(provider_id.as_str())
        && preferred_auth == Some("chatgpt")
        && loopback
        && (!expected_proxy_base_url.is_empty()
            && configured_base.as_deref() == Some(expected_proxy_base_url))
}

fn hybrid_proxy_verified(platform: &dyn PlatformAdapter, api_profile: &ProfileRecord) -> bool {
    let namespace = crate::core::secret::namespace(SERVICE);
    let Some(secret_ref) = api_profile.secret_ref.as_deref() else {
        return false;
    };
    let Ok(Some(secret)) = platform.load_secret(&namespace, secret_ref) else {
        return false;
    };
    let Ok(api_key) = String::from_utf8(secret) else {
        return false;
    };
    let provider_id = api_profile
        .connection
        .get("provider_id")
        .cloned()
        .unwrap_or_else(|| provider_id_for_profile(&api_profile.id));
    let Some(upstream_base_url) = api_profile
        .connection
        .get("base_url")
        .or_else(|| api_profile.connection.get("OPENAI_BASE_URL"))
    else {
        return false;
    };
    let Ok(proxy) = credential_proxy() else {
        return false;
    };
    proxy
        .probe(ProxyRequest {
            profile_id: &api_profile.id,
            provider_id: &provider_id,
            upstream_base_url,
            api_key: &api_key,
        })
        .ok()
        .flatten()
        .is_some()
}

fn api_profile_matches_live(
    profile: &crate::core::ProfileRecord,
    config: &DocumentMut,
    auth: &Value,
) -> bool {
    let provider_id = profile
        .connection
        .get("provider_id")
        .cloned()
        .unwrap_or_else(|| provider_id_for_profile(&profile.id));
    let selected = selected_provider(config);
    let base_url = profile
        .connection
        .get("base_url")
        .or_else(|| profile.connection.get("OPENAI_BASE_URL"));
    let configured_url = config
        .get("model_providers")
        .and_then(Item::as_table)
        .and_then(|table| table.get(&provider_id))
        .and_then(Item::as_table)
        .and_then(|table| table.get("base_url"))
        .and_then(Item::as_str);
    let auth_mode = auth.get("auth_mode").and_then(Value::as_str);
    let key_present = auth
        .get("OPENAI_API_KEY")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    selected.as_deref() == Some(provider_id.as_str())
        && base_url.map(String::as_str) == configured_url
        && auth_mode == Some("apikey")
        && key_present
}

fn provider_id_for_profile(profile_id: &str) -> String {
    let suffix: String = profile_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    format!("cca_{suffix}")
}

fn read_active_marker(repository: &ProfileRepository) -> std::io::Result<Option<ActiveMarker>> {
    let path = repository
        .active_marker(SERVICE)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn validate_api_key(value: &str) -> Result<(), ProviderError> {
    if value.is_empty() || value.bytes().any(|byte| byte <= b' ' || byte > b'~') {
        Err(ProviderError::Failed(
            "Codex API key must be non-empty printable ASCII without whitespace".into(),
        ))
    } else {
        Ok(())
    }
}

fn event(
    id: Uuid,
    phase: OperationPhase,
    state: OperationState,
    message: impl Into<String>,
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
    use std::collections::BTreeMap;

    #[test]
    fn api_config_preserves_unmanaged_values() {
        let root = std::env::temp_dir().join(format!("cca-v2-codex-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        fs::write(
            &path,
            "approval_policy = \"on-request\"\n[desktop]\nfoo = \"keep\"\n",
        )
        .unwrap();
        let profile = crate::core::ProfileRecord {
            id: "work-api".into(),
            service: SERVICE.into(),
            name: "Work API".into(),
            kind: ProfileKind::Api,
            account: None,
            connection: BTreeMap::from([(
                "base_url".into(),
                "https://api.example.invalid/v1".into(),
            )]),
            secret_ref: Some("work-api".into()),
        };
        let output = String::from_utf8(build_api_config(&path, &profile).unwrap()).unwrap();
        assert!(output.contains("approval_policy = \"on-request\""));
        assert!(output.contains("foo = \"keep\""));
        assert!(output.contains("model_provider = \"cca_work-api\""));
        assert!(!output.contains("secret"));
        let _ = fs::remove_dir_all(root);
    }
}
