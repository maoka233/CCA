use std::{collections::BTreeMap, fs, path::PathBuf};

#[cfg(test)]
#[path = "model_discovery_tests.rs"]
mod discovery_tests;
#[path = "model_discovery.rs"]
mod model_discovery;
#[cfg(test)]
#[path = "codex_models_tests.rs"]
mod tests;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    core::{ProfileKind, ProfileRecord, ProfileRepository},
    platform::PlatformAdapter,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexApiSettingsInput {
    pub profile_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub secret: Option<String>,
    pub model: String,
    pub reasoning_effort: String,
    pub service_tier: String,
    pub model_verbosity: String,
    pub plan_reasoning_effort: String,
    pub reasoning_summary: String,
    pub auto_compact_token_limit: String,
    #[serde(default)]
    pub supported_reasoning_levels: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CodexModelSyncResult {
    pub profile_id: String,
    pub model_count: usize,
    pub models: Vec<String>,
    pub catalog_path: String,
}

fn set_or_remove(map: &mut BTreeMap<String, String>, key: &str, value: String) {
    let value = value.trim().to_string();
    if value.is_empty() {
        map.remove(key);
    } else {
        map.insert(key.to_string(), value);
    }
}

pub fn update_api_settings(
    platform: &dyn PlatformAdapter,
    input: CodexApiSettingsInput,
) -> Result<ProfileRecord, String> {
    let repository = ProfileRepository::new(platform.config_root());
    let mut profile = repository
        .load("codex", &input.profile_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("Codex profile not found: {}", input.profile_id))?;
    if profile.kind != ProfileKind::Api {
        return Err("Model settings can only be edited for Codex API profiles".into());
    }
    if let Some(name) = input.name.as_deref() {
        if name.trim().is_empty() {
            return Err("配置名称不能为空。".into());
        }
        profile.name = name.trim().into();
    }
    if let Some(base) = input.base_url.as_deref() {
        let url =
            reqwest::Url::parse(base.trim()).map_err(|_| "API 地址不是有效 URL。".to_string())?;
        if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
            return Err("API 地址必须为 HTTP / HTTPS。".into());
        }
        profile
            .connection
            .insert("base_url".into(), base.trim().into());
    }
    if !input.auto_compact_token_limit.trim().is_empty()
        && input
            .auto_compact_token_limit
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|v| *v > 0)
            .is_none()
    {
        return Err("自动压缩阈值必须为正整数，或留空继承。".into());
    }
    set_or_remove(&mut profile.connection, "model", input.model);
    set_or_remove(
        &mut profile.connection,
        "model_reasoning_effort",
        input.reasoning_effort,
    );
    set_or_remove(&mut profile.connection, "service_tier", input.service_tier);
    set_or_remove(
        &mut profile.connection,
        "model_verbosity",
        input.model_verbosity,
    );
    set_or_remove(
        &mut profile.connection,
        "plan_mode_reasoning_effort",
        input.plan_reasoning_effort,
    );
    set_or_remove(
        &mut profile.connection,
        "model_reasoning_summary",
        input.reasoning_summary,
    );
    set_or_remove(
        &mut profile.connection,
        "model_auto_compact_token_limit",
        input.auto_compact_token_limit,
    );
    let model = profile.connection.get("model").cloned().unwrap_or_default();
    let mut catalog_change: Option<(PathBuf, Option<Vec<u8>>, Value)> = None;
    if !input.supported_reasoning_levels.is_empty() && !model.is_empty() {
        let mut overrides = reasoning_overrides(&profile.connection)?;
        let mut levels = input.supported_reasoning_levels;
        levels.dedup();
        overrides.insert(model.clone(), levels);
        profile.connection.insert(
            "reasoning_levels_by_model_json".into(),
            serde_json::to_string(&overrides).map_err(|e| e.to_string())?,
        );
        let path = profile
            .connection
            .get("model_catalog_json")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                super::codex::codex_home()
                    .join("model-catalogs")
                    .join(format!("{}.json", profile.id))
            });
        let before = if path.is_file() {
            Some(fs::read(&path).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let mut catalog = before
            .as_deref()
            .map(serde_json::from_slice::<Value>)
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or_else(|| json!({"models":[]}));
        let rows = catalog
            .get_mut("models")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| "模型目录格式不正确。".to_string())?;
        if !rows.iter().any(|row| model_id(row) == Some(model.as_str())) {
            rows.push(catalog_entry(&model, &profile.name, rows.len()));
        }
        for row in rows {
            apply_reasoning_override(row, &overrides);
        }
        profile
            .connection
            .insert("model_catalog_json".into(), path.display().to_string());
        catalog_change = Some((path, before, catalog));
    }
    let namespace = crate::core::secret::namespace("codex");
    let secret_ref = profile
        .secret_ref
        .clone()
        .unwrap_or_else(|| profile.id.clone());
    let replacement = input
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let old_secret = if replacement.is_some() {
        platform
            .load_secret(&namespace, &secret_ref)
            .map_err(|e| e.to_string())?
    } else {
        None
    };
    if let Some((path, _, catalog)) = &catalog_change {
        write_catalog(path, catalog)?;
    }
    let saved = (|| -> Result<(), String> {
        if let Some(secret) = replacement {
            platform
                .store_secret(&namespace, &secret_ref, secret.as_bytes())
                .map_err(|e| e.to_string())?;
            profile.secret_ref = Some(secret_ref.clone());
        }
        repository.save(&profile).map_err(|error| error.to_string())
    })();
    if let Err(error) = saved {
        if replacement.is_some() {
            if let Some(bytes) = old_secret {
                let _ = platform.store_secret(&namespace, &secret_ref, &bytes);
            } else {
                let _ = platform.delete_secret(&namespace, &secret_ref);
            }
        }
        if let Some((path, before, _)) = catalog_change {
            if let Some(bytes) = before {
                let _ = fs::write(path, bytes);
            } else {
                let _ = fs::remove_file(path);
            }
        }
        return Err(error);
    }
    Ok(profile)
}

fn model_id(row: &Value) -> Option<&str> {
    row.get("slug")
        .or_else(|| row.get("id"))
        .and_then(Value::as_str)
}

fn reasoning_overrides(
    connection: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    connection
        .get("reasoning_levels_by_model_json")
        .map(|text| serde_json::from_str(text).map_err(|e| format!("推理强度配置损坏：{e}")))
        .unwrap_or_else(|| Ok(BTreeMap::new()))
}

fn apply_reasoning_override(row: &mut Value, overrides: &BTreeMap<String, Vec<String>>) {
    let Some(levels) = model_id(row).and_then(|id| overrides.get(id)) else {
        return;
    };
    let levels = levels.clone();
    if let Some(map) = row.as_object_mut() {
        map.insert(
            "supported_reasoning_levels".into(),
            json!(levels
                .iter()
                .map(|effort| json!({"effort": effort, "description": effort}))
                .collect::<Vec<_>>()),
        );
        let current = map
            .get("default_reasoning_level")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !levels.iter().any(|level| level == current) {
            if let Some(first) = levels.first() {
                map.insert("default_reasoning_level".into(), json!(first));
            }
        }
    }
}

#[cfg(test)]
fn merged_catalog(
    models: &[String],
    provider: &str,
    old: &Value,
    overrides: &BTreeMap<String, Vec<String>>,
) -> Value {
    merged_catalog_items(
        &models.iter().map(|id| json!({"id":id})).collect::<Vec<_>>(),
        provider,
        old,
        overrides,
    )
}

fn merged_catalog_items(
    items: &[Value],
    provider: &str,
    old: &Value,
    overrides: &BTreeMap<String, Vec<String>>,
) -> Value {
    let previous = old.get("models").and_then(Value::as_array);
    let rows: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let id = item["id"].as_str().expect("validated discovery item");
            let mut row = catalog_entry(id, provider, index);
            // Native catalogs carry real per-model capabilities; a sparse list must not erase them.
            let keys: Vec<_> = row
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .chain(
                    [
                        "context_window",
                        "max_output_tokens",
                        "auto_compact_token_limit",
                        "effective_context_window_percent",
                    ]
                    .into_iter()
                    .map(str::to_owned),
                )
                .collect();
            for key in keys {
                if let Some(value) = item.get(&key).filter(|v| !v.is_null()) {
                    row.as_object_mut().unwrap().insert(key, value.clone());
                }
            }
            if let Some(saved) = previous
                .and_then(|rows| rows.iter().find(|item| model_id(item) == Some(id)))
                .and_then(Value::as_object)
            {
                row.as_object_mut().unwrap().extend(saved.clone());
            }
            row["slug"] = json!(id);
            if let Some(levels) = row
                .get_mut("supported_reasoning_levels")
                .and_then(Value::as_array_mut)
            {
                for level in levels {
                    if let Some(effort) = level.as_str() {
                        *level = json!({"effort":effort,"description":effort});
                    }
                }
            }
            apply_reasoning_override(&mut row, overrides);
            row
        })
        .collect();
    let mut catalog = old.as_object().cloned().unwrap_or_default();
    catalog.insert("models".into(), json!(rows));
    Value::Object(catalog)
}

fn write_catalog(path: &PathBuf, catalog: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("json.tmp-{}", uuid::Uuid::new_v4()));
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(catalog).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error.to_string());
    }
    Ok(())
}

fn generic_reasoning_levels(model: &str) -> Vec<Value> {
    let lower = model.to_ascii_lowercase();
    let efforts: &[&str] =
        if lower.contains("5.6") || lower.contains("sol") || lower.contains("terra") {
            &["low", "medium", "high", "xhigh", "max", "ultra"]
        } else if lower.contains("gpt-5") {
            &["minimal", "low", "medium", "high", "xhigh"]
        } else {
            &["low", "medium", "high"]
        };
    efforts
        .iter()
        .map(|effort| json!({"effort": effort, "description": effort}))
        .collect()
}

fn catalog_entry(model: &str, provider_name: &str, priority: usize) -> Value {
    let levels = generic_reasoning_levels(model);
    let default_reasoning = levels
        .iter()
        .find_map(|value| value.get("effort").and_then(Value::as_str))
        .unwrap_or("medium");
    json!({
        "slug": model,
        "display_name": model,
        "description": format!("API model from {provider_name}"),
        "base_instructions": "You are Codex, a coding agent. Help the user with software engineering tasks.",
        "default_reasoning_level": default_reasoning,
        "supported_reasoning_levels": levels,
        "shell_type": "shell_command",
        "visibility": "list",
        "supported_in_api": true,
        "priority": priority,
        "supports_reasoning_summaries": true,
        "default_reasoning_summary": "auto",
        "support_verbosity": true,
        "default_verbosity": "medium",
        "apply_patch_tool_type": "freeform",
        "web_search_tool_type": "text_and_image",
        "truncation_policy": {"mode": "tokens", "limit": 10000},
        "supports_parallel_tool_calls": true,
        "supports_image_detail_original": true,
        "experimental_supported_tools": [],
        "input_modalities": ["text", "image"],
        "supports_search_tool": true,
        "use_responses_lite": false
    })
}

pub async fn sync_upstream_models(
    platform: &dyn PlatformAdapter,
    profile_id: &str,
) -> Result<CodexModelSyncResult, String> {
    let repository = ProfileRepository::new(platform.config_root());
    let profile = repository
        .load("codex", profile_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("Codex profile not found: {profile_id}"))?;
    if profile.kind != ProfileKind::Api {
        return Err("Only Codex API profiles have an upstream model catalog".into());
    }
    let base_url = profile
        .connection
        .get("base_url")
        .cloned()
        .ok_or_else(|| "Codex API profile has no base_url".to_string())?;
    let secret_ref = profile
        .secret_ref
        .as_deref()
        .ok_or_else(|| "Codex API profile has no secret_ref".to_string())?;
    let namespace = crate::core::secret::namespace("codex");
    let secret = platform
        .load_secret(&namespace, secret_ref)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            "Codex API secret is missing from the system credential store".to_string()
        })?;
    let api_key =
        String::from_utf8(secret).map_err(|_| "Codex API secret is not UTF-8".to_string())?;
    let client = crate::network::client(&platform.config_root())?;
    let items = model_discovery::fetch(&client, &base_url, &api_key).await?;
    // Reload after network I/O so a concurrent settings edit is not overwritten by a stale snapshot.
    let mut profile = repository
        .load("codex", profile_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "同步期间配置已删除，模型目录未修改。".to_string())?;
    if profile.kind != ProfileKind::Api
        || profile.connection.get("base_url") != Some(&base_url)
        || profile.secret_ref.as_deref() != Some(secret_ref)
        || platform
            .load_secret(&namespace, secret_ref)
            .map_err(|e| e.to_string())?
            .as_deref()
            != Some(api_key.as_bytes())
    {
        return Err("同步期间 API 连接或密钥已改变，请重新同步；原目录未修改。".into());
    }
    let models: Vec<String> = items
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect();

    let provider_name = profile
        .connection
        .get("provider_name")
        .cloned()
        .unwrap_or_else(|| profile.name.clone());
    let overrides = reasoning_overrides(&profile.connection)?;
    let root = super::codex::codex_home().join("model-catalogs");
    fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    let safe_name: String = profile_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let path: PathBuf = profile
        .connection
        .get("model_catalog_json")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(format!("{safe_name}.json")));
    let previous = if path.is_file() {
        let bytes = fs::read(&path).map_err(|e| format!("无法读取原模型目录：{e}"))?;
        let value: Value = serde_json::from_slice(
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
        )
        .map_err(|_| "原模型目录不是有效 JSON，请先修复该文件；未覆盖原目录。".to_string())?;
        if !value.get("models").is_some_and(Value::is_array) {
            return Err("原模型目录缺少 models 数组，未覆盖原目录。".into());
        }
        value
    } else {
        json!({"models":[]})
    };
    let catalog = merged_catalog_items(&items, &provider_name, &previous, &overrides);

    profile
        .connection
        .insert("model_catalog_json".into(), path.display().to_string());
    profile.connection.insert(
        "synced_models_json".into(),
        serde_json::to_string(&models).map_err(|error| error.to_string())?,
    );
    profile.validate()?;
    let metadata_path = repository
        .root()
        .join("codex")
        .join(format!("{}.json", profile.id));
    let batch = crate::core::transaction::FileBatch::capture([path.clone(), metadata_path.clone()])
        .map_err(|e| format!("无法备份模型同步目标：{e}"))?;
    batch
        .apply(&[
            (
                path.clone(),
                serde_json::to_vec_pretty(&catalog).map_err(|e| e.to_string())?,
            ),
            (
                metadata_path,
                serde_json::to_vec_pretty(&profile).map_err(|e| e.to_string())?,
            ),
        ])
        .map_err(|e| format!("模型列表已获取，但保存失败：{e}"))?;

    Ok(CodexModelSyncResult {
        profile_id: profile_id.to_string(),
        model_count: models.len(),
        models,
        catalog_path: path.display().to_string(),
    })
}
