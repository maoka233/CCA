//! Model-list compatibility retained from V1. Discovery only: never switches routes.
use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};

// Same catalog negotiation version as V1's CODEX_MODEL_CATALOG_CLIENT_VERSION.
const CATALOG_CLIENT_VERSION: &str = "0.144.0";
const USER_AGENT: &str = concat!("CCA-Manager/", env!("CARGO_PKG_VERSION"));

pub(super) fn request_urls(base: &str) -> Result<Vec<Url>, String> {
    let mut base = Url::parse(base.trim()).map_err(|_| "API 地址不是有效 URL。".to_string())?;
    if !matches!(base.scheme(), "http" | "https") || base.host_str().is_none() {
        return Err("API 地址必须为 HTTP / HTTPS。".into());
    }
    if !base.username().is_empty() || base.password().is_some() {
        return Err("API 地址不能携带登录密码，请使用配置中的 API 密钥。".into());
    }
    base.set_fragment(None);
    let path = base.path().trim_end_matches('/').to_owned();
    let suffixes: &[&str] = if path.to_ascii_lowercase().ends_with("/models") {
        &[""]
    } else if path.to_ascii_lowercase().ends_with("/v1") {
        &["/models"]
    } else {
        &["/v1/models", "/models"]
    };
    let ordinary: Vec<_> = suffixes
        .iter()
        .map(|suffix| {
            let mut url = base.clone();
            url.set_path(&format!("{path}{suffix}"));
            url
        })
        .collect();
    let mut urls = Vec::new();
    for mut url in ordinary.clone() {
        if !url.query_pairs().any(|(key, _)| key == "client_version") {
            url.query_pairs_mut()
                .append_pair("client_version", CATALOG_CLIENT_VERSION);
        }
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    for url in ordinary {
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    Ok(urls)
}

pub(super) fn extract_items(payload: &Value) -> Result<Vec<Value>, String> {
    let rows = if payload.is_array() {
        Some(payload)
    } else {
        payload
            .get("data")
            .filter(|value| !value.is_null())
            .or_else(|| payload.get("models"))
    };
    let rows = rows.and_then(Value::as_array).ok_or_else(|| {
        if payload.get("choices").is_some() || payload.get("content").is_some() {
            "接口返回了对话内容，不是模型列表。".to_string()
        } else {
            "接口未返回 data/models 数组或模型数组。".to_string()
        }
    })?;
    let mut items = BTreeMap::new();
    for row in rows {
        let id = row.as_str().or_else(|| {
            ["id", "slug", "model", "name"].iter().find_map(|key| {
                row.get(*key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            })
        });
        let Some(id) = id.map(str::trim).filter(|id| !id.is_empty()) else {
            continue;
        };
        let mut item = row.as_object().cloned().unwrap_or_default();
        item.insert("id".into(), json!(id));
        // Keep the first (richer, Codex-native) record just as V1 does.
        items.entry(id.to_string()).or_insert(Value::Object(item));
    }
    if items.is_empty() {
        return Err("接口未返回可用模型；原模型目录未修改。".into());
    }
    Ok(items.into_values().collect())
}

fn http_error(status: reqwest::StatusCode) -> String {
    match status.as_u16() {
        401 => "HTTP 401：API 密钥无效、已过期，或认证方式不匹配".into(),
        403 => "HTTP 403：上游拒绝访问模型列表，请检查权限或网关限制".into(),
        404 => "HTTP 404：上游没有此模型列表路径".into(),
        429 => "HTTP 429：上游限流，请稍后再同步".into(),
        _ => format!("HTTP {}：上游模型列表请求失败", status.as_u16()),
    }
}

pub(super) async fn fetch(client: &Client, base: &str, key: &str) -> Result<Vec<Value>, String> {
    if key.trim().is_empty() {
        return Err("当前 API 配置未保存有效密钥。".into());
    }
    // Overall bound includes retries, both catalog formats, and compatibility paths.
    tokio::time::timeout(Duration::from_secs(60), fetch_inner(client, base, key))
        .await
        .map_err(|_| "模型同步超过 60 秒；原目录未修改，请检查上游连接后重试。".to_string())?
}

async fn fetch_inner(client: &Client, base: &str, key: &str) -> Result<Vec<Value>, String> {
    let mut merged = BTreeMap::<String, Value>::new();
    let mut errors = Vec::new();
    for url in request_urls(base)? {
        let label = format!(
            "{}{}",
            url.path(),
            if url.query_pairs().any(|(k, _)| k == "client_version") {
                "（Codex 目录）"
            } else {
                ""
            }
        );
        for auth in ["Bearer", "x-api-key", "api-key"] {
            let request = client
                .get(url.clone())
                .header("Accept", "application/json")
                .header("User-Agent", USER_AGENT)
                .timeout(Duration::from_secs(15));
            let request = match auth {
                "Bearer" => request.bearer_auth(key.trim()),
                "x-api-key" => request
                    .header("x-api-key", key.trim())
                    .header("anthropic-version", "2023-06-01"),
                _ => request.header("api-key", key.trim()),
            };
            // Reuse the existing one-time connection retry, not a new global network policy.
            let response = match crate::network::send(request, "上游模型同步").await {
                Ok(response) => response,
                Err(error) => {
                    errors.push(format!("{label}：{error}"));
                    break;
                }
            };
            let status = response.status();
            if !status.is_success() {
                errors.push(format!("{label} ({auth})：{}", http_error(status)));
                if matches!(status.as_u16(), 401 | 403) {
                    continue;
                }
                if status.as_u16() == 429 {
                    return Err(format!("{}；原模型目录未修改。", http_error(status)));
                }
                break;
            }
            let bytes = match response.bytes().await {
                Ok(bytes) => bytes,
                Err(error) => {
                    errors.push(crate::network::request_error("读取模型列表", error));
                    break;
                }
            };
            let payload: Value =
                match serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                {
                    Ok(value) => value,
                    Err(_) => {
                        errors.push(format!(
                            "{label}：返回内容不是有效 JSON（可能是网页或网关错误页）"
                        ));
                        break;
                    }
                };
            match extract_items(&payload) {
                Ok(items) => {
                    for item in items {
                        let id = item["id"].as_str().unwrap().to_string();
                        if let Some(previous) = merged.get_mut(&id) {
                            let map = previous.as_object_mut().unwrap();
                            for (key, value) in item.as_object().unwrap() {
                                map.entry(key.clone()).or_insert_with(|| value.clone());
                            }
                        } else {
                            merged.insert(id, item);
                        }
                    }
                }
                Err(error) => errors.push(format!("{label}：{error}")),
            }
            break; // A successful HTTP response does not require retrying other auth headers.
        }
    }
    if merged.is_empty() {
        Err(format!(
            "模型同步失败；原目录未修改。\n{}",
            errors.join("\n")
        ))
    } else {
        Ok(merged.into_values().collect())
    }
}
