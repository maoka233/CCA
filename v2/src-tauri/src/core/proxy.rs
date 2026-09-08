use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyLease {
    pub owner_id: String,
    pub proxy_base_url: String,
    pub upstream_base_url: String,
    pub pid: Option<u32>,
    pub reused: bool,
}

#[derive(Debug, Clone)]
pub struct ProxyRequest<'a> {
    pub profile_id: &'a str,
    pub provider_id: &'a str,
    pub upstream_base_url: &'a str,
    pub api_key: &'a str,
}

#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("proxy capability unavailable: {0}")]
    Unavailable(String),
    #[error("proxy startup failed: {0}")]
    Failed(String),
}

pub trait CredentialProxy: Send + Sync {
    fn ensure(&self, request: ProxyRequest<'_>) -> Result<ProxyLease, ProxyError>;
    fn probe(&self, request: ProxyRequest<'_>) -> Result<Option<ProxyLease>, ProxyError>;
}
