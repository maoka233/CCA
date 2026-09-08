//! Create/update API profiles without discarding model settings or existing secrets.
use crate::{
    core::{secret, ProfileKind, ProfileRecord, ProfileRepository},
    platform::PlatformAdapter,
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
pub struct ApiProfileInput {
    pub service: String,
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub secret: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub update: bool,
}

pub fn save(
    platform: &dyn PlatformAdapter,
    input: ApiProfileInput,
) -> Result<ProfileRecord, String> {
    if !matches!(input.service.as_str(), "claude" | "codex") {
        return Err("此服务不支持 API 配置。".into());
    }
    let url = reqwest::Url::parse(input.base_url.trim()).map_err(|_| "请输入有效的 API 地址。")?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("API 地址须为 HTTP/HTTPS，密钥请填在单独的密钥栏中。".into());
    }
    let repository = ProfileRepository::new(platform.config_root());
    let existing = repository
        .load(&input.service, &input.id)
        .map_err(|e| e.to_string())?;
    if input.update && existing.is_none() {
        return Err("要编辑的 API 已不存在，请刷新列表。".into());
    }
    if !input.update && existing.is_some() {
        return Err("此标识已存在，请使用编辑 API，或填写其他标识。".into());
    }
    if existing
        .as_ref()
        .is_some_and(|p| p.kind != ProfileKind::Api)
    {
        return Err("不能把账号覆盖成 API 配置。".into());
    }
    let mut record = existing.clone().unwrap_or_else(|| ProfileRecord {
        service: input.service.clone(),
        id: input.id.clone(),
        name: String::new(),
        kind: ProfileKind::Api,
        account: None,
        connection: BTreeMap::new(),
        secret_ref: Some(input.id.clone()),
    });
    record.name = input.name.trim().into();
    record
        .connection
        .insert("cca_source".into(), "native".into());
    if record.name.is_empty() {
        return Err("配置名称不能为空。".into());
    }
    record.validate()?;
    for (key, value) in input.env {
        if matches!(key.as_str(), "ANTHROPIC_API_KEY" | "ANTHROPIC_AUTH_TOKEN") {
            return Err("密钥不能保存到普通配置字段。".into());
        }
        if value.trim().is_empty() {
            record.connection.remove(&key);
        } else {
            record.connection.insert(key, value.trim().into());
        }
    }
    let base_key = if input.service == "claude" {
        "ANTHROPIC_BASE_URL"
    } else {
        "base_url"
    };
    record
        .connection
        .insert(base_key.into(), input.base_url.trim().into());
    if input.service == "codex" {
        record
            .connection
            .entry("provider_id".into())
            .or_insert_with(|| format!("cca_{}", input.id.replace('.', "_")));
    }
    let namespace = secret::namespace(&input.service);
    let key = record
        .secret_ref
        .clone()
        .unwrap_or_else(|| record.id.clone());
    let before = platform
        .load_secret(&namespace, &key)
        .map_err(|e| e.to_string())?;
    let replacement = input.secret.trim();
    if replacement.is_empty()
        && (!input.update || before.as_ref().is_none_or(|bytes| bytes.is_empty()))
    {
        return Err("请输入 API 密钥；只有已保存密钥的配置可留空保留。".into());
    }
    if !replacement.is_empty() {
        platform
            .store_secret(&namespace, &key, replacement.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    record.secret_ref = Some(key.clone());
    if let Err(error) = repository.save(&record) {
        if !replacement.is_empty() {
            if let Some(bytes) = before {
                let _ = platform.store_secret(&namespace, &key, &bytes);
            } else {
                let _ = platform.delete_secret(&namespace, &key);
            }
        }
        return Err(error.to_string());
    }
    Ok(record)
}
