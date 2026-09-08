use serde::{Deserialize, Serialize};

use super::AccountIdentity;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TargetState {
    pub account_profile: Option<String>,
    pub api_profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PersistedState {
    pub account_profile: Option<String>,
    pub api_profile: Option<String>,
    pub config_revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RuntimeState {
    pub identity: Option<AccountIdentity>,
    pub provider_id: Option<String>,
    pub verified: bool,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub reload_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Unknown,
    Healthy,
    Warning,
    Error,
}

impl Default for HealthState {
    fn default() -> Self {
        Self::Unknown
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AppStateSnapshot {
    pub service: String,
    pub desired: TargetState,
    pub persisted: PersistedState,
    pub runtime: RuntimeState,
    pub health: HealthState,
    pub detail: String,
}
