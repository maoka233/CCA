//! V1-compatible token selection for quota queries. No I/O, credential writes or refresh-on-read.
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use serde_json::Value;

// Deliberately no Debug: variants contain authentication material.
pub(super) enum TokenAction<'a> {
    UseAccess(&'a str),
    Refresh { token: &'a str, prefer_gcp: bool },
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn first_truthy<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| value.get(*key).filter(|value| truthy(value)))
}

fn token_text<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    first_truthy(value, keys)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn expiry_seconds(value: &Value) -> Option<f64> {
    if let Some(number) = value.as_f64() {
        // This threshold is the same as V1's _token_expired (seconds / milliseconds).
        let seconds = if number > 1e11 {
            number / 1000.0
        } else {
            number
        };
        return (seconds.is_finite() && (-62135596800.0..253402300800.0).contains(&seconds))
            .then_some(seconds);
    }
    let text = value.as_str()?;
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Some(date.timestamp() as f64 + date.timestamp_subsec_nanos() as f64 / 1e9);
    }
    // V1 accepts ISO strings with a space separator or no timezone; naive values are UTC.
    for format in ["%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%d %H:%M:%S%.f%z"] {
        if let Ok(date) = DateTime::parse_from_str(text, format) {
            return Some(date.timestamp() as f64 + date.timestamp_subsec_nanos() as f64 / 1e9);
        }
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(date) = NaiveDateTime::parse_from_str(text, format) {
            let date = date.and_utc();
            return Some(date.timestamp() as f64 + date.timestamp_subsec_nanos() as f64 / 1e9);
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()?
        .and_hms_opt(0, 0, 0)
        .map(|date| date.and_utc().timestamp() as f64)
}

pub(super) fn select_token(credential: &Value, now: f64) -> Result<TokenAction<'_>, String> {
    // Keep access token, expiry, refresh token and client flag from ONE credential record.
    // The former recursive find_string could mix fields from unrelated nested objects.
    let token = credential.get("token").unwrap_or(credential);
    if !token.is_object() {
        return Err("Google credential 的 token 格式不正确。".into());
    }
    let access = token_text(token, &["access_token", "accessToken"]);
    let expiry = first_truthy(token, &["expiry", "expiry_date"]).and_then(expiry_seconds);
    if let Some(access) = access.filter(|_| expiry.is_some_and(|expiry| expiry > now)) {
        return Ok(TokenAction::UseAccess(access));
    }
    if let Some(refresh) = token_text(token, &["refresh_token", "refreshToken"]) {
        let prefer_gcp = first_truthy(token, &["is_gcp_tos", "isGcpTos"]).is_some();
        return Ok(TokenAction::Refresh {
            token: refresh,
            prefer_gcp,
        });
    }
    // Match V1's last resort when refresh is unavailable: let the quota endpoint decide.
    if let Some(access) = access {
        return Ok(TokenAction::UseAccess(access));
    }
    Err("令牌已过期或缺失且没有 refresh_token，请重新登录该账号。".into())
}

pub(super) fn client_order(prefer_gcp: bool) -> [usize; 2] {
    if prefer_gcp {
        [0, 1]
    } else {
        [1, 0]
    }
}
