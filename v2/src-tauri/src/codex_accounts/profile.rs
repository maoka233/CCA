//! Account persistence for native browser login. No live client files are changed here.
use crate::{
    core::{secret, AccountIdentity, IdentityMatch, ProfileKind, ProfileRecord, ProfileRepository},
    platform::PlatformAdapter,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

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

pub fn validate_input(platform: &dyn PlatformAdapter, input: &LoginInput) -> Result<(), String> {
    if input.id.is_empty() {
        if input.replace {
            return Err("重新授权必须指定已有账号。".into());
        }
        return Ok(());
    }
    crate::core::profile::validate_id(&input.id)?;
    let rows = ProfileRepository::new(platform.config_root())
        .list("codex")
        .map_err(|e| e.to_string())?;
    let existing = rows.iter().find(|p| p.id.eq_ignore_ascii_case(&input.id));
    match existing {
        Some(p) if input.replace && p.id == input.id && p.kind == ProfileKind::Account => Ok(()),
        Some(_) if !input.replace => Err("此标识已存在；新建账号不会覆盖已有账号或 API。".into()),
        _ if input.replace => Err("重新授权目标不是已有的 Codex 账号。".into()),
        _ => Ok(()),
    }
}
fn suggested_id(identity: &AccountIdentity) -> String {
    let label = identity
        .email
        .as_deref()
        .and_then(|s| s.split('@').next())
        .unwrap_or("codex-account");
    let mut id: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "_.-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    id = id.trim_matches(['.', '-']).chars().take(80).collect();
    if id.is_empty() {
        id = "codex-account".into();
    }
    if !id.as_bytes()[0].is_ascii_alphanumeric() {
        id.insert_str(0, "codex-");
    }
    id
}
pub fn identity(auth: &Value) -> Result<AccountIdentity, String> {
    if auth["auth_mode"] != "chatgpt" {
        return Err("授权结果不是 ChatGPT 账号。".into());
    }
    for key in ["id_token", "access_token", "refresh_token"] {
        if !auth["tokens"][key]
            .as_str()
            .is_some_and(|v| !v.trim().is_empty())
        {
            return Err(format!("授权结果缺少 {key}，没有保存或切换账号。"));
        }
    }
    crate::providers::codex::identity_from_auth(auth, "pending")
        .filter(|i| {
            i.subject.as_deref().is_some_and(|s| !s.trim().is_empty())
                || i.email.as_deref().is_some_and(|s| !s.trim().is_empty())
        })
        .ok_or_else(|| "授权结果没有可识别的账号身份，没有保存或切换账号。".into())
}
pub fn save(
    platform: &dyn PlatformAdapter,
    input: &LoginInput,
    auth: &Value,
) -> Result<ProfileRecord, String> {
    let _guard = SAVE_LOCK.lock().map_err(|_| "账号保存状态不可用")?;
    validate_input(platform, input)?;
    let mut identity = identity(auth)?;
    let repository = ProfileRepository::new(platform.config_root());
    let rows = repository.list("codex").map_err(|e| e.to_string())?;
    let occupied: BTreeSet<_> = rows.iter().map(|p| p.id.to_ascii_lowercase()).collect();
    let id = if input.id.is_empty() {
        let base = suggested_id(&identity);
        let mut id = base.clone();
        let mut n = 2;
        while occupied.contains(&id.to_ascii_lowercase()) {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    } else {
        input.id.clone()
    };
    let old = rows.iter().find(|p| p.id == id);
    if input.replace {
        let previous = old
            .and_then(|p| p.account.as_ref())
            .ok_or("已有账号缺少身份，不能覆盖授权。")?;
        if previous.compare_user(&identity) != IdentityMatch::SameUser {
            return Err("本次授权与原账号不一致；原账号未覆盖，请使用新建账号。".into());
        }
        if previous.workspace_id.is_some() && previous.workspace_id != identity.workspace_id {
            return Err("本次授权的工作区与原账号不同；请另建账号，原授权未覆盖。".into());
        }
    }
    identity.profile_id = id.clone();
    let name = if !input.name.trim().is_empty() {
        input.name.trim().to_string()
    } else if let Some(old) = old {
        old.name.clone()
    } else {
        identity.email.clone().unwrap_or_else(|| id.clone())
    };
    let key = old
        .and_then(|p| p.secret_ref.clone())
        .unwrap_or_else(|| id.clone());
    let mut connection = old
        .map(|p| p.connection.clone())
        .unwrap_or_else(BTreeMap::new);
    connection.insert("cca_source".into(), "native".into());
    connection.insert("auth_provider".into(), "chatgpt".into());
    let record = ProfileRecord {
        id,
        service: "codex".into(),
        name,
        kind: ProfileKind::Account,
        account: Some(identity),
        connection,
        secret_ref: Some(key.clone()),
    };
    record.validate()?;
    let ns = secret::namespace("codex");
    let before = platform.load_secret(&ns, &key).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(auth).map_err(|_| "无法编码账号凭据")?;
    platform
        .store_secret(&ns, &key, &bytes)
        .map_err(|e| e.to_string())?;
    if let Err(e) = repository.save(&record) {
        let rollback = if let Some(before) = before {
            platform.store_secret(&ns, &key, &before)
        } else {
            platform.delete_secret(&ns, &key)
        };
        return Err(if rollback.is_ok() {
            format!("账号保存失败，凭据已回滚：{e}")
        } else {
            format!("账号保存失败，凭据回滚也失败：{e}")
        });
    }
    Ok(record)
}
