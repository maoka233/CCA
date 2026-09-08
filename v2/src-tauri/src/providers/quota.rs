use base64::{engine::general_purpose::STANDARD, Engine as _};

#[path = "antigravity_token.rs"]
mod antigravity_token;
use crate::antigravity_accounts::discovery::{self, Clients};
#[cfg(test)]
use antigravity_token::client_order;
use antigravity_token::{select_token, TokenAction};

#[cfg(test)]
#[path = "quota_parity_tests.rs"]
mod parity_tests;
#[cfg(test)]
#[path = "quota_tests.rs"]
mod tests;
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    core::{ProfileKind, ProfileRepository},
    platform::PlatformAdapter,
};

const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const CLOUDCODE_BASES: &[&str] = &[
    "https://daily-cloudcode-pa.googleapis.com",
    "https://cloudcode-pa.googleapis.com",
];
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

#[derive(Debug, Clone, Serialize)]
pub struct QuotaTier {
    pub name: String,
    pub utilization: f64,
    pub remaining: f64,
    pub resets_at: String,
    pub used_label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuotaSnapshot {
    pub service: String,
    pub profile: String,
    pub state: String,
    pub headline: String,
    pub detail: String,
    pub tiers: Vec<QuotaTier>,
}

fn number(value: Option<&Value>) -> f64 {
    value
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, 100.0)
}
fn window_label(seconds: f64) -> String {
    if seconds >= 6.0 * 86400.0 {
        "7 天窗口".into()
    } else if seconds >= 4.0 * 3600.0 {
        "5 小时窗口".into()
    } else if seconds >= 3600.0 {
        format!("{:.0} 小时窗口", seconds / 3600.0)
    } else {
        "用量窗口".into()
    }
}
fn tier(name: String, window: &Value) -> QuotaTier {
    let used = number(window.get("used_percent"));
    let remaining = (100.0 - used).clamp(0.0, 100.0);
    let resets_at = window
        .get("reset_at")
        .map(|v| {
            if let Some(s) = v.as_str() {
                s.to_string()
            } else {
                v.to_string()
            }
        })
        .unwrap_or_default();
    QuotaTier {
        name,
        utilization: used,
        remaining,
        resets_at,
        used_label: format!("剩余 {:.0}% / 已用 {:.0}%", remaining, used),
    }
}

pub async fn fetch_codex(
    platform: &dyn PlatformAdapter,
    profile_id: &str,
) -> Result<QuotaSnapshot, String> {
    let repository = ProfileRepository::new(platform.config_root());
    let profile = repository
        .load("codex", profile_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Codex profile not found: {profile_id}"))?;
    if profile.kind != ProfileKind::Account {
        return Err("API Profile 没有 ChatGPT 订阅额度可查。".into());
    }
    let secret_ref = profile
        .secret_ref
        .as_deref()
        .ok_or_else(|| "账号没有认证材料".to_string())?;
    let namespace = crate::core::secret::namespace("codex");
    let bytes = platform
        .load_secret(&namespace, secret_ref)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "系统凭据库中找不到该账号认证材料".to_string())?;
    let auth: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("账号认证材料无效: {e}"))?;
    let tokens = auth
        .get("tokens")
        .and_then(Value::as_object)
        .ok_or_else(|| "该账号缺少 ChatGPT tokens".to_string())?;
    let access = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| "该账号缺少 access_token".to_string())?;
    let mut request = crate::network::client(&platform.config_root())?
        .get(CODEX_USAGE_URL)
        .bearer_auth(access)
        .header("User-Agent", "codex-cli")
        .header("Accept", "application/json");
    if let Some(account_id) = tokens.get("account_id").and_then(Value::as_str) {
        request = request.header("ChatGPT-Account-Id", account_id);
    }
    let response = crate::network::send(
        request.timeout(std::time::Duration::from_secs(20)),
        "Codex 额度查询",
    )
    .await?;
    if !response.status().is_success() {
        return Err(format!("额度接口返回 HTTP {}", response.status()));
    }
    let payload: Value =
        serde_json::from_slice(&response.bytes().await.map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let mut tiers = Vec::new();
    if let Some(rate) = payload.get("rate_limit") {
        for key in ["primary_window", "secondary_window"] {
            if let Some(window) = rate.get(key).filter(|v| v.is_object()) {
                let seconds = window
                    .get("limit_window_seconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                tiers.push(tier(window_label(seconds), window));
            }
        }
    }
    if let Some(extras) = payload
        .get("additional_rate_limits")
        .and_then(Value::as_array)
    {
        for extra in extras {
            let name = extra
                .get("limit_name")
                .or_else(|| extra.get("metered_feature"))
                .and_then(Value::as_str)
                .unwrap_or("附加限制")
                .to_string();
            if let Some(rate) = extra.get("rate_limit") {
                if let Some(window) = rate
                    .get("primary_window")
                    .or_else(|| rate.get("secondary_window"))
                    .filter(|v| v.is_object())
                {
                    tiers.push(tier(name, window));
                }
            }
        }
    }
    let plan = payload
        .get("plan_type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let credits = payload.get("credits").and_then(Value::as_object);
    let detail = if credits
        .and_then(|c| c.get("unlimited"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        "额度: 无限".into()
    } else if credits
        .and_then(|c| c.get("has_credits"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        format!(
            "额度余额: {}",
            credits
                .and_then(|c| c.get("balance"))
                .map(Value::to_string)
                .unwrap_or_default()
        )
    } else {
        String::new()
    };
    let worst = tiers.iter().map(|t| t.utilization).fold(0.0, f64::max);
    Ok(QuotaSnapshot {
        service: "codex".into(),
        profile: profile_id.into(),
        state: if worst >= 70.0 {
            "warning".into()
        } else {
            "ok".into()
        },
        headline: if plan.is_empty() {
            "Codex 订阅用量".into()
        } else {
            format!("Codex 订阅用量 · {}", plan.to_uppercase())
        },
        detail,
        tiers,
    })
}

fn form_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// Read only the installed application's configuration; never embed vendor client
// credentials in CCA source or binaries, and never include them in diagnostics.
fn quota_client_pairs(clients: &Clients, prefer_gcp: bool) -> Result<Vec<(&str, &str)>, String> {
    let primary = clients.primary()?;
    if clients.secrets.is_empty() {
        return Err("已安装的 Antigravity 缺少 OAuth 客户端配置，请更新官方客户端后重试。".into());
    }
    let mut ids: Vec<&str> = clients.ids.iter().map(String::as_str).collect();
    ids.sort_by_key(|id| {
        if prefer_gcp {
            *id == primary
        } else {
            *id != primary
        }
    });
    Ok(ids
        .into_iter()
        .flat_map(|id| {
            clients
                .secrets
                .iter()
                .map(move |secret| (id, secret.as_str()))
        })
        .collect())
}

async fn refresh_google_token(
    client: &reqwest::Client,
    refresh_token: &str,
    prefer_gcp: bool,
    endpoint: &str,
    oauth_clients: &Clients,
) -> Result<String, String> {
    let mut last = String::new();
    // Preserve account-family preference, trying locally discovered alternatives.
    for (client_id, client_secret) in quota_client_pairs(oauth_clients, prefer_gcp)? {
        let body = format!(
            "client_id={}&client_secret={}&refresh_token={}&grant_type=refresh_token",
            form_encode(client_id),
            form_encode(client_secret),
            form_encode(refresh_token)
        );
        let request = client
            .post(endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .timeout(std::time::Duration::from_secs(20));
        let response = match crate::network::send(request, "Google 登录令牌刷新").await {
            Ok(response) => response,
            Err(error) => {
                last = error;
                continue;
            }
        };
        let status = response.status();
        if !status.is_success() {
            last = format!("HTTP {status}");
            continue;
        }
        let bytes = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(error) => {
                last = crate::network::request_error("读取 Google 刷新结果", error);
                continue;
            }
        };
        let value: Value = match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(_) => {
                last = "刷新接口未返回有效 JSON".into();
                continue;
            }
        };
        if let Some(token) = value
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Ok(token.to_owned());
        }
        last = "刷新接口未返回 access_token".into();
    }
    Err(format!("刷新 Google 访问令牌失败: {last}"))
}

fn ratio_or_percent(value: &Value) -> Option<f64> {
    let number = value
        .as_f64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<f64>().ok()))?;
    if !number.is_finite() {
        return None;
    }
    Some(if number > 1.0 { number / 100.0 } else { number }.clamp(0.0, 1.0))
}

fn first_present<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .filter(|v| !v.is_null() && v.as_str() != Some(""))
    })
}

fn remaining_fraction(value: &Value) -> Option<f64> {
    if let Some(remaining) = first_present(
        value,
        &[
            "remainingFraction",
            "remaining_fraction",
            "remainingPercent",
            "remaining_percentage",
            "remainingPct",
            "remaining",
            "remainingRatio",
            "remaining_ratio",
        ],
    ) {
        return ratio_or_percent(remaining);
    }
    // V1 also accepts interfaces that report only used allowance.
    first_present(
        value,
        &[
            "usedFraction",
            "used_fraction",
            "usedPercent",
            "used_percentage",
            "usedPct",
            "currentPercent",
            "usagePercent",
            "usage_percentage",
        ],
    )
    .and_then(ratio_or_percent)
    .map(|used| 1.0 - used)
}

fn reset_text(value: &Value) -> String {
    for key in [
        "resetTime",
        "reset_time",
        "quotaResetTime",
        "quota_reset_time",
        "resetsAt",
        "resets_at",
    ] {
        if let Some(raw) = value.get(key) {
            return raw
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| raw.to_string());
        }
    }
    String::new()
}

fn bucket_label(bucket: &Value) -> String {
    if let Some(label) = first_present(bucket, &["displayName", "display_name"])
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return label.trim().into();
    }
    let window = bucket
        .get("window")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let lower = window.to_ascii_lowercase();
    if lower.contains("week") || matches!(lower.as_str(), "7d" | "168h") {
        return "Weekly Limit".into();
    }
    if lower.contains("five") || lower.contains('5') {
        return "Five Hour Limit".into();
    }
    if !window.is_empty() {
        return window.into();
    }
    first_present(bucket, &["bucketId", "bucket_id"])
        .and_then(Value::as_str)
        .unwrap_or("Limit")
        .into()
}

fn window_sort_key(bucket: &Value) -> (u8, String) {
    let lower = bucket_label(bucket).to_lowercase();
    let rank = if lower.contains("week") || lower.contains('7') {
        0
    } else if lower.contains("five") || lower.contains('5') || lower.contains("hour") {
        1
    } else {
        2
    };
    (rank, lower)
}

fn summary_tiers(payload: &Value) -> Vec<QuotaTier> {
    let mut out = Vec::new();
    let groups = payload
        .get("groups")
        .and_then(Value::as_array)
        .filter(|groups| !groups.is_empty());
    let sections: Vec<(&str, &Value)> = if let Some(groups) = groups {
        groups
            .iter()
            .map(|group| {
                (
                    first_present(group, &["displayName", "display_name"])
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim(),
                    group,
                )
            })
            .collect()
    } else {
        vec![("", payload)]
    };
    for (group_name, section) in sections {
        if let Some(buckets) = section.get("buckets").and_then(Value::as_array) {
            let mut buckets: Vec<_> = buckets.iter().collect();
            buckets.sort_by_key(|bucket| window_sort_key(bucket));
            for bucket in buckets {
                if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let Some(rem) = remaining_fraction(bucket) else {
                    continue;
                };
                let pct = (rem * 100.0).clamp(0.0, 100.0);
                let label = bucket_label(bucket);
                let name = if group_name.is_empty() {
                    label
                } else {
                    format!("{group_name} · {label}")
                };
                out.push(QuotaTier {
                    name,
                    utilization: 100.0 - pct,
                    remaining: pct,
                    resets_at: reset_text(bucket),
                    used_label: format!("剩余 {pct:.0}%"),
                });
            }
        }
    }
    out
}

// Same per-model fallback used by the Qt implementation when grouped quota is unavailable.
fn model_tiers(payload: &Value) -> Vec<QuotaTier> {
    let models = first_present(
        payload,
        &["models", "availableModels", "available_models", "data"],
    )
    .unwrap_or(payload);
    let rows: Vec<&Value> = match models {
        Value::Object(map) => map.values().collect(),
        Value::Array(rows) => rows.iter().collect(),
        _ => Vec::new(),
    };
    let mut by_name = std::collections::BTreeMap::<String, QuotaTier>::new();
    for row in rows {
        let Some(name) = first_present(
            row,
            &[
                "displayName",
                "display_name",
                "modelDisplayName",
                "model_display_name",
            ],
        )
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty()) else {
            continue;
        };
        let Some(quota) = first_present(row, &["quotaInfo", "quota_info", "quota"]) else {
            continue;
        };
        let Some(fraction) = remaining_fraction(quota) else {
            continue;
        };
        let remaining = fraction * 100.0;
        let candidate = QuotaTier {
            name: name.to_string(),
            utilization: 100.0 - remaining,
            remaining,
            resets_at: reset_text(quota),
            used_label: format!("剩余 {remaining:.0}%"),
        };
        if by_name
            .get(name)
            .map(|old| old.utilization < candidate.utilization)
            .unwrap_or(true)
        {
            by_name.insert(name.to_string(), candidate);
        }
    }
    let mut tiers: Vec<_> = by_name.into_values().collect();
    tiers.sort_by(|a, b| b.utilization.total_cmp(&a.utilization));
    tiers
}

fn antigravity_snapshot(profile: &str, load: &Value, tiers: Vec<QuotaTier>) -> QuotaSnapshot {
    let plan = load
        .get("paidTier")
        .and_then(|p| p.get("name").or_else(|| p.get("description")))
        .and_then(Value::as_str)
        .unwrap_or("");
    let worst = tiers
        .iter()
        .map(|tier| tier.utilization)
        .fold(0.0, f64::max);
    QuotaSnapshot {
        service: "antigravity".into(),
        profile: profile.into(),
        state: if tiers.is_empty() {
            "info"
        } else if worst >= 70.0 {
            "warning"
        } else {
            "ok"
        }
        .into(),
        headline: if plan.is_empty() {
            "Antigravity 配额".into()
        } else {
            format!("Antigravity 配额 · {plan}")
        },
        detail: String::new(),
        tiers,
    }
}

async fn cloudcode_post(
    client: &reqwest::Client,
    base: &str,
    method: &str,
    access: &str,
    body: &Value,
) -> Result<Value, String> {
    let bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
    let response = crate::network::send(
        client
            .post(format!("{base}/v1internal:{method}"))
            .bearer_auth(access)
            .header("User-Agent", "antigravity/2.0.3 windows/amd64")
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .body(bytes)
            .timeout(std::time::Duration::from_secs(20)),
        &format!("Antigravity {method}"),
    )
    .await?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

pub async fn fetch_antigravity(
    platform: &dyn PlatformAdapter,
    profile_id: &str,
) -> Result<QuotaSnapshot, String> {
    let repository = ProfileRepository::new(platform.config_root());
    let profile = repository
        .load("antigravity", profile_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Antigravity profile not found: {profile_id}"))?;
    let secret_ref = profile
        .secret_ref
        .as_deref()
        .ok_or_else(|| "账号没有认证材料".to_string())?;
    let bytes = platform
        .load_secret(&crate::core::secret::namespace("antigravity"), secret_ref)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "系统凭据库中找不到该账号认证材料".to_string())?;
    let bundle: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Antigravity bundle 无效: {e}"))?;
    let native_b64 = bundle
        .get("native_credential_b64")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "该账号没有可用于额度查询的 Google credential；请重新登录后保存。".to_string()
        })?;
    let native = STANDARD.decode(native_b64).map_err(|e| e.to_string())?;
    let credential: Value =
        serde_json::from_slice(&native).map_err(|e| format!("Google credential 无效: {e}"))?;
    let client = crate::network::client(&platform.config_root())?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "系统时间早于 Unix 起点，请检查系统时间。".to_string())?
        .as_secs_f64();
    let oauth_clients = match select_token(&credential, now)? {
        TokenAction::UseAccess(_) => Clients {
            ids: Vec::new(),
            secrets: Vec::new(),
        },
        TokenAction::Refresh { .. } => discovery::clients(&discovery::discover(platform)?)?,
    };
    fetch_antigravity_remote(
        &client,
        profile_id,
        &credential,
        now,
        GOOGLE_TOKEN_URL,
        CLOUDCODE_BASES,
        &oauth_clients,
    )
    .await
}

// Endpoints and clock are injected only here for deterministic localhost regression tests.
// The registered production command above always uses the same fixed endpoints as V1.
async fn fetch_antigravity_remote(
    client: &reqwest::Client,
    profile_id: &str,
    credential: &Value,
    now: f64,
    token_endpoint: &str,
    bases: &[&str],
    oauth_clients: &Clients,
) -> Result<QuotaSnapshot, String> {
    let access = match select_token(credential, now)? {
        TokenAction::UseAccess(access) => access.to_owned(),
        TokenAction::Refresh { token, prefer_gcp } => {
            refresh_google_token(client, token, prefer_gcp, token_endpoint, oauth_clients).await?
        }
    };
    let metadata = json!({"ideName":"antigravity","ideType":"ANTIGRAVITY","ideVersion":"2.0.3"});
    let mut last = String::new();
    for base in bases {
        let load = match cloudcode_post(
            &client,
            base,
            "loadCodeAssist",
            &access,
            &json!({"metadata":metadata,"cloudaicompanionProject":""}),
        )
        .await
        {
            Ok(v) => v,
            Err(e) => {
                last = e;
                continue;
            }
        };
        let project = load
            .get("cloudaicompanionProject")
            .or_else(|| load.get("project"))
            .or_else(|| load.get("projectId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let body = if project.is_empty() {
            json!({})
        } else {
            json!({"project":project})
        };
        if let Ok(summary) =
            cloudcode_post(&client, base, "retrieveUserQuotaSummary", &access, &body).await
        {
            let tiers = summary_tiers(&summary);
            if !tiers.is_empty() {
                return Ok(antigravity_snapshot(profile_id, &load, tiers));
            }
        }
        match cloudcode_post(&client, base, "fetchAvailableModels", &access, &body).await {
            Ok(models) => {
                let tiers = model_tiers(&models);
                if !tiers.is_empty() {
                    return Ok(antigravity_snapshot(profile_id, &load, tiers));
                }
                last = "分组与模型额度接口均未返回可显示数据；这不表示额度为零。".into();
            }
            Err(error) => {
                last = format!("模型额度查询失败：{error}");
            }
        }
    }
    Err(last)
}
