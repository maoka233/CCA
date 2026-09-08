use crate::{
    core::{
        operation::{OperationPhase, OperationState},
        AccountIdentity, AppStateSnapshot, HealthState, OperationEvent, PersistedState,
        ProfileKind, ProfileRecord, ProfileRepository, RuntimeState, TargetState,
    },
    platform::PlatformAdapter,
};

use std::{
    thread,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use uuid::Uuid;

use super::{antigravity_runtime, antigravity_state, ProviderAdapter, ProviderError};

const ANTIGRAVITY_CREDENTIAL_TARGET: &str = "gemini:antigravity";
const ANTIGRAVITY_CREDENTIAL_USER: &str = "antigravity";

fn apply_native_credential(
    platform: &dyn PlatformAdapter,
    bundle: &antigravity_state::AntigravityCredentialBundle,
) -> Result<Option<Vec<u8>>, ProviderError> {
    let previous = match platform.load_named_credential(ANTIGRAVITY_CREDENTIAL_TARGET) {
        Ok(value) => value,
        Err(crate::platform::PlatformError::Unsupported(_)) => return Ok(None),
        Err(error) => return Err(ProviderError::Failed(error.to_string())),
    };
    let Some(encoded) = bundle.native_credential_b64.as_deref() else {
        return Ok(previous);
    };
    let value = STANDARD.decode(encoded).map_err(|error| {
        ProviderError::Failed(format!("invalid Antigravity native credential: {error}"))
    })?;
    platform
        .store_named_credential(
            ANTIGRAVITY_CREDENTIAL_TARGET,
            ANTIGRAVITY_CREDENTIAL_USER,
            &value,
        )
        .map_err(|error| ProviderError::Failed(error.to_string()))?;
    Ok(previous)
}

fn restore_native_credential(
    platform: &dyn PlatformAdapter,
    previous: Option<&[u8]>,
) -> Result<(), ProviderError> {
    match previous {
        Some(value) => platform
            .store_named_credential(
                ANTIGRAVITY_CREDENTIAL_TARGET,
                ANTIGRAVITY_CREDENTIAL_USER,
                value,
            )
            .map_err(|error| ProviderError::Failed(error.to_string())),
        None => match platform.delete_named_credential(ANTIGRAVITY_CREDENTIAL_TARGET) {
            Ok(()) | Err(crate::platform::PlatformError::Unsupported(_)) => Ok(()),
            Err(error) => Err(ProviderError::Failed(error.to_string())),
        },
    }
}

fn restart_auth_backend_and_verify(
    platform: &dyn PlatformAdapter,
    app_root: &std::path::Path,
    expected_email: &str,
    timeout: Duration,
) -> Result<(), ProviderError> {
    let pids = platform
        .process_ids(&[
            "language_server.exe",
            "language_server_windows_x64.exe",
            "language_server",
        ])
        .map_err(|error| ProviderError::Failed(error.to_string()))?;
    if pids.is_empty() {
        return Err(ProviderError::Failed(
            "Antigravity auth backend is running indirectly but no language-server PID could be identified safely"
                .into(),
        ));
    }
    for pid in pids {
        platform
            .stop_process_tree(pid)
            .map_err(|error| ProviderError::Failed(error.to_string()))?;
    }
    let deadline = Instant::now() + timeout;
    let mut last_detail = "waiting for Antigravity auth backend to respawn".to_string();
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(250));
        let probe = antigravity_runtime::probe_runtime(app_root, Some(expected_email));
        last_detail = probe.detail.clone();
        if probe.verified {
            return Ok(());
        }
    }
    Err(ProviderError::Failed(format!(
        "Antigravity runtime did not confirm target account {expected_email}: {last_detail}"
    )))
}

fn best_effort_restart_after_rollback(
    platform: &dyn PlatformAdapter,
    app_root: &std::path::Path,
    previous_email: &str,
) {
    if let Ok(pids) = platform.process_ids(&[
        "language_server.exe",
        "language_server_windows_x64.exe",
        "language_server",
    ]) {
        for pid in pids {
            let _ = platform.stop_process_tree(pid);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(250));
        if antigravity_runtime::probe_runtime(app_root, Some(previous_email)).verified {
            break;
        }
    }
}

fn observed_runtime(
    running: bool,
    probe: Option<&antigravity_runtime::AntigravityRuntimeProbe>,
    disk_email: Option<&str>,
    profiles: &[ProfileRecord],
) -> RuntimeState {
    if !running {
        return RuntimeState::default();
    }
    let email = probe.and_then(|probe| probe.email.as_deref());
    // Unknown does not mean mismatched. Only direct observations can require a reload.
    let mismatch = match (email, disk_email) {
        (Some(actual), Some(disk)) => !actual.eq_ignore_ascii_case(disk),
        _ => false,
    };
    let identity = email.map(|email| AccountIdentity {
        profile_id: profiles
            .iter()
            .find(|profile| {
                profile.kind == ProfileKind::Account
                    && profile
                        .account
                        .as_ref()
                        .and_then(|identity| identity.email.as_deref())
                        .is_some_and(|saved| saved.eq_ignore_ascii_case(email))
            })
            .map(|profile| profile.id.clone())
            .unwrap_or_else(|| "live-antigravity".into()),
        subject: None,
        email: Some(email.to_owned()),
        workspace_id: None,
    });
    RuntimeState {
        identity,
        provider_id: None,
        running,
        verified: probe.is_some_and(|probe| probe.verified) && !mismatch,
        reload_required: mismatch,
    }
}

#[derive(Default)]
pub struct AntigravityProvider;

#[cfg(test)]
mod observation_tests {
    use super::*;
    fn profile(id: &str, email: &str) -> ProfileRecord {
        ProfileRecord {
            id: id.into(),
            service: "antigravity".into(),
            name: id.into(),
            kind: ProfileKind::Account,
            account: Some(AccountIdentity {
                profile_id: id.into(),
                email: Some(email.into()),
                subject: None,
                workspace_id: None,
            }),
            connection: Default::default(),
            secret_ref: None,
        }
    }
    #[test]
    fn externally_started_client_can_be_verified_without_switch_history() {
        let probe = antigravity_runtime::AntigravityRuntimeProbe {
            email: Some("User@example.test".into()),
            verified: true,
            ..Default::default()
        };
        let state = observed_runtime(
            true,
            Some(&probe),
            Some("user@example.test"),
            &[profile("saved", "user@example.test")],
        );
        assert!(state.running && state.verified && !state.reload_required);
        assert_eq!(state.identity.unwrap().profile_id, "saved");
    }
    #[test]
    fn missing_endpoint_is_not_a_reload_request_and_disk_is_not_runtime_identity() {
        for probe in [
            None,
            Some(antigravity_runtime::AntigravityRuntimeProbe::default()),
        ] {
            let state = observed_runtime(true, probe.as_ref(), Some("disk@example.test"), &[]);
            assert!(state.running && !state.verified && !state.reload_required);
            assert!(state.identity.is_none());
        }
    }
    #[test]
    fn observed_mismatch_uses_actual_runtime_profile_not_disk_profile() {
        let probe = antigravity_runtime::AntigravityRuntimeProbe {
            email: Some("live@example.test".into()),
            ..Default::default()
        };
        let state = observed_runtime(
            true,
            Some(&probe),
            Some("disk@example.test"),
            &[
                profile("disk", "disk@example.test"),
                profile("live", "live@example.test"),
            ],
        );
        assert!(state.reload_required && !state.verified);
        assert_eq!(state.identity.unwrap().profile_id, "live");
    }
    #[test]
    fn stopped_client_has_no_runtime_identity_or_reload_request() {
        let probe = antigravity_runtime::AntigravityRuntimeProbe {
            email: Some("old@example.test".into()),
            verified: true,
            ..Default::default()
        };
        assert_eq!(
            observed_runtime(false, Some(&probe), Some("disk@example.test"), &[]),
            RuntimeState::default()
        );
    }
}

pub fn capture_live_account(
    platform: &dyn PlatformAdapter,
    profile_id: &str,
    name: &str,
) -> Result<ProfileRecord, ProviderError> {
    let mut bundle = antigravity_state::capture_live_bundle().map_err(ProviderError::Failed)?;
    if let Ok(Some(value)) = platform.load_named_credential(ANTIGRAVITY_CREDENTIAL_TARGET) {
        bundle.native_credential_b64 = Some(STANDARD.encode(value));
    }
    let repository = ProfileRepository::new(platform.config_root());
    let profile = ProfileRecord {
        id: profile_id.to_string(),
        service: "antigravity".into(),
        name: name.to_string(),
        kind: ProfileKind::Account,
        account: Some(AccountIdentity {
            profile_id: profile_id.to_string(),
            subject: None,
            email: Some(bundle.email.clone()),
            workspace_id: None,
        }),
        connection: Default::default(),
        secret_ref: Some(profile_id.to_string()),
    };
    profile
        .validate()
        .map_err(|error| ProviderError::Failed(error.to_string()))?;
    let secret =
        serde_json::to_vec(&bundle).map_err(|error| ProviderError::Failed(error.to_string()))?;
    let namespace = crate::core::secret::namespace("antigravity");
    platform
        .store_secret(&namespace, profile_id, &secret)
        .map_err(|error| ProviderError::Failed(error.to_string()))?;
    if let Err(error) = repository.save(&profile) {
        let _ = platform.delete_secret(&namespace, profile_id);
        return Err(ProviderError::Failed(error.to_string()));
    }
    Ok(profile)
}

impl ProviderAdapter for AntigravityProvider {
    fn service_key(&self) -> &'static str {
        "antigravity"
    }

    fn inspect(&self, platform: &dyn PlatformAdapter) -> Result<AppStateSnapshot, ProviderError> {
        let disk = antigravity_state::inspect_disk().map_err(ProviderError::Failed)?;
        let repository = ProfileRepository::new(platform.config_root());
        let profiles = repository
            .list(self.service_key())
            .map_err(|error| ProviderError::Failed(error.to_string()))?;
        let active_profile = disk.email.as_deref().and_then(|email| {
            profiles.iter().find_map(|profile| {
                if profile.kind != ProfileKind::Account {
                    return None;
                }
                profile
                    .account
                    .as_ref()
                    .and_then(|identity| identity.email.as_deref())
                    .filter(|saved| saved.eq_ignore_ascii_case(email))
                    .map(|_| profile.id.clone())
            })
        });
        let running = platform
            .client_running(&[
                "Antigravity.exe",
                "Antigravity IDE.exe",
                "Antigravity",
                "language_server",
            ])
            .unwrap_or(false);
        let runtime_probe = if running {
            disk.app_root
                .as_deref()
                .map(|root| antigravity_runtime::probe_runtime(root, disk.email.as_deref()))
        } else {
            None
        };
        let mut health = match disk.auth_status.as_str() {
            "usable" => HealthState::Healthy,
            "not-installed-or-undiscovered" | "state-db-missing" => HealthState::Unknown,
            "signed-out-or-incomplete" | "missing-auth" => HealthState::Warning,
            _ => HealthState::Unknown,
        };
        if running && runtime_probe.as_ref().is_some_and(|probe| !probe.verified) {
            health = HealthState::Warning;
        }
        let runtime = observed_runtime(
            running,
            runtime_probe.as_ref(),
            disk.email.as_deref(),
            &profiles,
        );
        let detail = if let Some(probe) = &runtime_probe {
            format!("{}; disk state: {}", probe.detail, disk.auth_status)
        } else {
            match (&disk.email, &active_profile, running) {
                (Some(email), Some(profile), false) => format!(
                    "Native read-only Antigravity state: disk email {email} matches V2 profile {profile}; client is not running."
                ),
                (Some(email), None, false) => format!(
                    "Native read-only Antigravity state found account {email}; capture/migration into V2 has not happened yet."
                ),
                _ => format!("Native read-only Antigravity state: {}.", disk.auth_status),
            }
        };
        Ok(AppStateSnapshot {
            service: self.service_key().into(),
            desired: TargetState {
                account_profile: active_profile.clone(),
                api_profile: None,
            },
            persisted: PersistedState {
                account_profile: active_profile,
                api_profile: None,
                config_revision: disk.revision,
            },
            runtime,
            health,
            detail,
        })
    }

    fn switch(
        &self,
        platform: &dyn PlatformAdapter,
        target: TargetState,
    ) -> Result<Vec<OperationEvent>, ProviderError> {
        let profile_id = target.account_profile.ok_or_else(|| {
            ProviderError::Failed("Antigravity switch requires an account profile".into())
        })?;
        if target.api_profile.is_some() {
            return Err(ProviderError::Failed(
                "Antigravity does not support an API profile lane".into(),
            ));
        }
        let running = platform
            .client_running(&[
                "Antigravity.exe",
                "Antigravity IDE.exe",
                "Antigravity",
                "language_server",
            ])
            .unwrap_or(false);
        let repository = ProfileRepository::new(platform.config_root());
        let profile = repository
            .load(self.service_key(), &profile_id)
            .map_err(|error| ProviderError::Failed(error.to_string()))?
            .ok_or_else(|| {
                ProviderError::Failed(format!("Antigravity profile not found: {profile_id}"))
            })?;
        if profile.kind != ProfileKind::Account {
            return Err(ProviderError::Failed(
                "Antigravity target must be an account profile".into(),
            ));
        }
        let expected_email = profile
            .account
            .as_ref()
            .and_then(|identity| identity.email.as_deref())
            .ok_or_else(|| {
                ProviderError::Failed("Antigravity profile has no saved email identity".into())
            })?;
        let secret_ref = profile.secret_ref.as_deref().unwrap_or(&profile.id);
        let namespace = crate::core::secret::namespace("antigravity");
        let secret = platform
            .load_secret(&namespace, secret_ref)
            .map_err(|error| ProviderError::Failed(error.to_string()))?
            .ok_or_else(|| {
                ProviderError::Failed(
                    "Antigravity profile credential bundle is missing from the system secret store"
                        .into(),
                )
            })?;
        let bundle: antigravity_state::AntigravityCredentialBundle =
            serde_json::from_slice(&secret).map_err(|error| {
                ProviderError::Failed(format!("invalid Antigravity credential bundle: {error}"))
            })?;
        if !bundle.email.eq_ignore_ascii_case(expected_email) {
            return Err(ProviderError::Failed(format!(
                "Antigravity credential owner mismatch: profile expects {expected_email}, secret bundle belongs to {}",
                bundle.email
            )));
        }
        let allow_macos_hot_switch_e2e = cfg!(debug_assertions)
            && std::env::var("CCA_V2_TEST_ALLOW_MACOS_ANTIGRAVITY_HOT_SWITCH")
                .ok()
                .as_deref()
                == Some("1");
        if running && platform.platform_name() == "macos" && !allow_macos_hot_switch_e2e {
            return Err(ProviderError::Unsupported(
                "Antigravity macOS hot-switch remains disabled until the native application credential slot is verified on a real macOS installation; close the client to use the safe disk switch"
                    .into(),
            ));
        }
        if running
            && platform.platform_name() == "windows"
            && bundle.native_credential_b64.is_none()
        {
            return Err(ProviderError::Unsupported(
                "This Antigravity profile predates V2 native Credential Manager capture. Save the running account again before using hot-switch"
                    .into(),
            ));
        }
        let app_root = antigravity_state::discover_app_root().ok_or_else(|| ProviderError::Failed("Antigravity data root was not found".into()))?;
        // Snapshot a signed-out state as faithfully as an existing account. Capturing an old
        // usable account is not a prerequisite for switching to the first new account.
        let previous_disk = crate::antigravity_accounts::activation::DbSnapshot::capture(&app_root).map_err(ProviderError::Failed)?;
        let previous_email = antigravity_state::inspect_disk().ok().and_then(|s| s.email);
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from).ok_or_else(|| ProviderError::Failed("User home was not found".into()))?;
        let mut extra_files = crate::antigravity_accounts::activation::ExtraFiles::prepare(&profile, &bundle, &app_root, &home).map_err(ProviderError::Failed)?;
        let marker = repository.active_marker(self.service_key()).map_err(|e| ProviderError::Failed(e.to_string()))?;
        let marker_before = crate::native_files::read(&marker).map_err(ProviderError::Failed)?;
        let marker_bytes = serde_json::to_vec_pretty(&serde_json::json!({"account_profile":profile.id,"api_profile":null})).map_err(|e| ProviderError::Failed(e.to_string()))?;
        let total_steps = if running { 5 } else { 4 };
        let operation_id = Uuid::new_v4();
        let mut events = vec![ag_event(operation_id, OperationPhase::Prepare, OperationState::Running,
            "Validated Antigravity profile and snapshotted the prior signed-in or signed-out state", 1, total_steps)];
        extra_files.apply().map_err(ProviderError::Failed)?;
        let previous_native = apply_native_credential(platform, &bundle)
            .map_err(|e| ProviderError::Failed(extra_files.finish_error(e.to_string())))?;
        let applied = (|| -> Result<(), ProviderError> {
            let observed = antigravity_state::restore_bundle_to_disk(&bundle).map_err(ProviderError::Failed)?;
            if !observed.eq_ignore_ascii_case(expected_email) {
                return Err(ProviderError::Failed("Antigravity persisted identity did not match the selected account".into()));
            }
            events.push(ag_event(operation_id, OperationPhase::Commit, OperationState::Running,
                "Committed Antigravity credentials, project settings and unified account state", 2, total_steps));
            events.push(ag_event(operation_id, OperationPhase::Validate, OperationState::Running,
                "Verified the selected persisted Antigravity account identity", 3, total_steps));
            if running {
                events.push(ag_event(operation_id, OperationPhase::VerifyRuntime, OperationState::Waiting,
                    "Restarting the account backend and verifying the selected runtime identity", 4, total_steps));
                restart_auth_backend_and_verify(platform, &app_root, expected_email, Duration::from_secs(25))?;
            }
            crate::native_files::commit(&[crate::native_files::Edit {
                path: marker.clone(), before: marker_before.clone(), after: Some(marker_bytes.clone())
            }]).map_err(ProviderError::Failed)?;
            Ok(())
        })();
        if let Err(error) = applied {
            let mut detail = error.to_string();
            if let Err(e) = previous_disk.restore() { detail.push_str(&format!("; account database rollback incomplete: {e}")); }
            if let Err(e) = restore_native_credential(platform, previous_native.as_deref()) { detail.push_str(&format!("; named credential rollback incomplete: {e}")); }
            // Restore Gemini/project files before restarting the old backend, not afterwards.
            detail = extra_files.finish_error(detail);
            if running { if let Some(email) = previous_email.as_deref() { best_effort_restart_after_rollback(platform, &app_root, email); } }
            return Err(ProviderError::Failed(detail));
        }
        extra_files.commit();
        events.push(ag_event(operation_id, OperationPhase::Complete, OperationState::Succeeded,
            if running { "Antigravity hot-switch completed and the runtime identity was confirmed" }
            else { "Antigravity disk state switched; runtime verification will occur on the next client launch" },
            total_steps, total_steps));
        Ok(events)
    }
}

fn ag_event(
    operation_id: Uuid,
    phase: OperationPhase,
    state: OperationState,
    message: impl Into<String>,
    completed: u32,
    total: u32,
) -> OperationEvent {
    OperationEvent {
        operation_id,
        service: "antigravity".into(),
        phase,
        state,
        message: message.into(),
        completed_steps: Some(completed),
        total_steps: Some(total),
        cancellable: phase == OperationPhase::Prepare,
    }
}
