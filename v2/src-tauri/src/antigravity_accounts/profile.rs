use super::state;
use crate::{
    core::{secret, AccountIdentity, IdentityMatch, ProfileKind, ProfileRecord, ProfileRepository},
    platform::PlatformAdapter,
    providers::antigravity_state::AntigravityCredentialBundle,
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Mutex};
static SAVE_LOCK: Mutex<()> = Mutex::new(());
#[derive(Clone, Default, Deserialize)]
pub struct LoginInput {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub replace: bool,
}
pub fn validate(platform: &dyn PlatformAdapter, input: &LoginInput) -> Result<(), String> {
    if input.id.is_empty() {
        if input.replace {
            return Err("重新授权必须指定已有账号".into());
        }
        return Ok(());
    }
    crate::core::profile::validate_id(&input.id)?;
    let old = ProfileRepository::new(platform.config_root())
        .load("antigravity", &input.id)
        .map_err(|e| e.to_string())?;
    if input.replace
        && old
            .as_ref()
            .map_or(true, |p| p.kind != ProfileKind::Account)
    {
        return Err("重新授权目标不是已有 Antigravity 账号".into());
    }
    if !input.replace && old.is_some() {
        return Err("标识已存在，请选择重新授权或使用新标识".into());
    }
    Ok(())
}
fn automatic_id(email: &str) -> String {
    let mut out = String::from("ag-");
    let mut dash = false;
    for c in email.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.truncate(80);
    out.trim_end_matches(['.', '-']).into()
}
pub fn save(
    platform: &dyn PlatformAdapter,
    input: &LoginInput,
    user: &Value,
    bundle: &AntigravityCredentialBundle,
    project: &BTreeMap<String, String>,
) -> Result<ProfileRecord, String> {
    let _lock = SAVE_LOCK.lock().map_err(|_| "账号保存状态不可用")?;
    validate(platform, input)?;
    let email = state::email(user)?;
    if !bundle.email.eq_ignore_ascii_case(email) {
        return Err("授权与账号状态的邮箱不一致，未保存".into());
    }
    let repo = ProfileRepository::new(platform.config_root());
    let records = repo.list("antigravity").map_err(|e| e.to_string())?;
    let id = if input.id.is_empty() {
        let base = automatic_id(email);
        (0..10000)
            .map(|n| {
                if n == 0 {
                    base.clone()
                } else {
                    format!("{base}-{n}")
                }
            })
            .find(|id| !records.iter().any(|p| p.id.eq_ignore_ascii_case(id)))
            .ok_or("无法生成未使用的账号标识")?
    } else {
        input.id.clone()
    };
    let old = repo.load("antigravity", &id).map_err(|e| e.to_string())?;
    let identity = AccountIdentity {
        profile_id: id.clone(),
        email: Some(email.into()),
        subject: state::text(user, "id").map(str::to_owned),
        workspace_id: None,
    };
    if input.replace {
        let previous = old
            .as_ref()
            .and_then(|p| p.account.as_ref())
            .ok_or("原账号缺少身份信息，不能直接覆盖")?;
        if previous.compare_user(&identity) != IdentityMatch::SameUser {
            return Err("授权了其他账号，原账号没有覆盖；请使用新建账号。".into());
        }
    }
    let mut connection = old
        .as_ref()
        .map(|p| p.connection.clone())
        .unwrap_or_default();
    connection.insert("cca_source".into(), "native".into());
    connection.insert("auth_provider".into(), "google-antigravity".into());
    connection.insert("native_auth_verified".into(), "true".into());
    for key in ["enterpriseGcpProjectId", "enterpriseGcpProjectRegion"] {
        connection.remove(key);
    }
    connection.extend(project.clone());
    connection.insert(
        "native_project_policy".into(),
        if project.is_empty() {
            "consumer"
        } else {
            "gcp"
        }
        .into(),
    );
    let key = old
        .as_ref()
        .and_then(|p| p.secret_ref.clone())
        .unwrap_or_else(|| id.clone());
    let record = ProfileRecord {
        id: id.clone(),
        service: "antigravity".into(),
        name: if input.name.trim().is_empty() {
            old.as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| email.into())
        } else {
            input.name.trim().into()
        },
        kind: ProfileKind::Account,
        account: Some(identity),
        connection,
        secret_ref: Some(key.clone()),
    };
    record.validate()?;
    let ns = secret::namespace("antigravity");
    let before = platform.load_secret(&ns, &key).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(bundle).map_err(|_| "账号凭据序列化失败")?;
    platform
        .store_secret(&ns, &key, &bytes)
        .map_err(|e| e.to_string())?;
    if let Err(error) = repo.save(&record) {
        let restored = if let Some(bytes) = before {
            platform.store_secret(&ns, &key, &bytes)
        } else {
            platform.delete_secret(&ns, &key)
        };
        return Err(if restored.is_ok() {
            format!("账号保存失败，凭据已回滚：{error}")
        } else {
            format!("账号保存失败，凭据回滚也未完成：{error}")
        });
    }
    Ok(record)
}
