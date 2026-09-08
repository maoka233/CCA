use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::AccountIdentity;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    Account,
    Api,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRecord {
    pub id: String,
    pub service: String,
    pub name: String,
    pub kind: ProfileKind,
    pub account: Option<AccountIdentity>,
    #[serde(default)]
    pub connection: BTreeMap<String, String>,
    pub secret_ref: Option<String>,
}

impl ProfileRecord {
    pub fn validate(&self) -> Result<(), String> {
        validate_id(&self.id)?;
        validate_service(&self.service)?;
        if self.name.trim().is_empty() {
            return Err("profile name cannot be empty".into());
        }
        if self.kind == ProfileKind::Api && self.secret_ref.as_deref().unwrap_or("").is_empty() {
            return Err("API profile must reference a secret".into());
        }
        Ok(())
    }
}

pub fn validate_id(value: &str) -> Result<(), String> {
    let valid = !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'));
    if valid {
        Ok(())
    } else {
        Err("profile id must be 1-96 ASCII letters, numbers, '.', '_' or '-'".into())
    }
}

pub fn validate_service(value: &str) -> Result<(), String> {
    if matches!(value, "claude" | "codex" | "antigravity") {
        Ok(())
    } else {
        Err(format!("unsupported service: {value}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_ids_cannot_escape_repository() {
        assert!(validate_id("good-profile_1").is_ok());
        assert!(validate_id("../escape").is_err());
        assert!(validate_id("bad/path").is_err());
    }
}
