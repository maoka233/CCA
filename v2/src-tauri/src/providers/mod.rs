use crate::{
    core::{AppStateSnapshot, OperationEvent, TargetState},
    platform::PlatformAdapter,
};
use thiserror::Error;

pub mod antigravity;
mod antigravity_process;
pub mod antigravity_runtime;
pub mod antigravity_state;
pub mod claude;
pub mod codex;
pub mod codex_models;
pub mod codex_sessions;
pub mod quota;

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("unsupported capability: {0}")]
    Unsupported(String),
    #[error("provider operation failed: {0}")]
    Failed(String),
}

pub trait ProviderAdapter: Send + Sync {
    fn service_key(&self) -> &'static str;
    fn inspect(&self, platform: &dyn PlatformAdapter) -> Result<AppStateSnapshot, ProviderError>;
    fn switch(
        &self,
        platform: &dyn PlatformAdapter,
        target: TargetState,
    ) -> Result<Vec<OperationEvent>, ProviderError>;
}

pub fn adapter(service: &str) -> Option<Box<dyn ProviderAdapter>> {
    match service {
        "claude" => Some(Box::new(claude::ClaudeProvider)),
        "codex" => Some(Box::new(codex::CodexProvider)),
        "antigravity" => Some(Box::new(antigravity::AntigravityProvider)),
        _ => None,
    }
}
