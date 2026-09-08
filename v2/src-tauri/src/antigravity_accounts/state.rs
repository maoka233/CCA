//! V1-compatible Antigravity unified-state serialization. Bootstrap credits are NOT a quota query.
use crate::providers::antigravity_state::{AntigravityCredentialBundle, StoredDbValue};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};

pub fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
pub fn expiry(token: &Value) -> Result<i64, String> {
    if let Some(s) = text(token, "expiry") {
        if let Ok(d) = chrono::DateTime::parse_from_rfc3339(s) {
            return Ok(d.timestamp());
        }
    }
    let millis = token
        .get("expiry_date")
        .and_then(Value::as_i64)
        .or_else(|| text(token, "expiry_date").and_then(|s| s.parse().ok()));
    millis
        .map(|m| m / 1000)
        .ok_or_else(|| "Google 凭据缺少有效到期时间".into())
}
pub fn normalized_token(
    payload: &Value,
    previous: Option<&Value>,
    now: i64,
) -> Result<Value, String> {
    let access = text(payload, "access_token").ok_or("Google 授权响应缺少 access_token")?;
    let mut token = previous.cloned().unwrap_or_else(|| json!({}));
    if !token.is_object() {
        return Err("已有 Google 凭据格式无效".into());
    }
    token["access_token"] = json!(access);
    for key in ["refresh_token", "scope", "id_token", "token_type"] {
        if let Some(s) = text(payload, key) {
            token[key] = json!(s);
        }
    }
    if text(&token, "token_type").is_none() {
        token["token_type"] = json!("Bearer");
    }
    let seconds = payload
        .get("expires_in")
        .and_then(Value::as_i64)
        .or_else(|| text(payload, "expires_in").and_then(|s| s.parse().ok()))
        .unwrap_or(3600);
    if !(1..=365 * 24 * 3600).contains(&seconds) {
        return Err("Google 授权响应的到期时间无效".into());
    }
    let expiry = now.checked_add(seconds).ok_or("到期时间溢出")?;
    token["expiry"] = json!(chrono::DateTime::<chrono::Utc>::from_timestamp(expiry, 0)
        .ok_or("到期时间超出支持范围")?
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    token["expiry_date"] = json!(expiry.checked_mul(1000).ok_or("到期时间溢出")?);
    Ok(token)
}
pub fn projects(
    native: &Value,
    assist: &Value,
) -> Result<(bool, BTreeMap<String, String>), String> {
    let gcp = assist
        .get("currentTier")
        .into_iter()
        .chain(assist.get("paidTier"))
        .chain(
            assist
                .get("allowedTiers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        )
        .any(|tier| tier.get("usesGcpTos").and_then(Value::as_bool) == Some(true));
    if !gcp {
        return Ok((false, BTreeMap::new()));
    }
    let native_project = text(native, "enterpriseGcpProjectId");
    let project = native_project
        .or_else(|| text(assist, "cloudaicompanionProject"))
        .ok_or("此企业账号需要 GCP 项目，但当前配置和账号返回中均未找到项目 ID。请先配置项目。")?;
    let mut values = BTreeMap::from([("enterpriseGcpProjectId".into(), project.into())]);
    let region = if native_project.is_some() {
        text(native, "enterpriseGcpProjectRegion").unwrap_or("")
    } else {
        ""
    };
    values.insert("enterpriseGcpProjectRegion".into(), region.into());
    Ok((true, values))
}
fn varint(mut n: u64) -> Vec<u8> {
    let mut b = Vec::new();
    while n >= 128 {
        b.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    b.push(n as u8);
    b
}
fn bytes(field: u64, value: &[u8]) -> Vec<u8> {
    if value.is_empty() {
        return vec![];
    }
    let mut b = varint(field << 3 | 2);
    b.extend(varint(value.len() as u64));
    b.extend(value);
    b
}
fn string(field: u64, s: &str) -> Vec<u8> {
    bytes(field, s.as_bytes())
}
fn int(field: u64, n: i64) -> Vec<u8> {
    let mut b = varint(field << 3);
    b.extend(varint(n as u64));
    b
}
fn boolean(field: u64, b: bool) -> Vec<u8> {
    if b {
        int(field, 1)
    } else {
        vec![]
    }
}
fn b64(b: impl AsRef<[u8]>) -> String {
    STANDARD.encode(b)
}
fn topic(rows: &[(&str, String)]) -> String {
    b64(rows
        .iter()
        .flat_map(|(key, value)| {
            let mut entry = string(1, key);
            entry.extend(bytes(2, &string(1, value)));
            bytes(1, &entry)
        })
        .collect::<Vec<_>>())
}
pub fn oauth_topic(token: &Value) -> Result<String, String> {
    let access = text(token, "access_token").ok_or("Google 凭据缺少 access_token")?;
    let gcp = token["is_gcp_tos"] == true || token["isGcpTos"] == true;
    let context=format!("{{\"state\":\"signedIn\",\"context\":{{\"project\":\"\",\"showProjectError\":false,\"errorMessage\":\"\",\"ineligibleMessage\":\"\",\"verificationUrl\":\"\",\"isGcpTos\":{gcp},\"browserOpenFailed\":false,\"appealUrl\":\"\",\"appealLinkText\":\"\"}}}}");
    let raw = [
        string(1, access),
        string(2, text(token, "token_type").unwrap_or("Bearer")),
        string(3, text(token, "refresh_token").unwrap_or("")),
        bytes(4, &int(1, expiry(token)?)),
        boolean(6, gcp),
    ]
    .concat();
    Ok(topic(&[
        ("authStateWithContextSentinelKey", context),
        ("oauthTokenInfoSentinelKey", b64(raw)),
    ]))
}
fn tier(t: &Value, amount: i64, minimum: i64) -> Vec<u8> {
    let mut out = Vec::new();
    for (n, key) in [(1, "id"), (2, "name"), (3, "description")] {
        out.extend(string(n, text(t, key).unwrap_or("")));
    }
    out.extend(boolean(4, t["userDefinedCloudaicompanionProject"] == true));
    out.extend(boolean(6, t["isDefault"] == true));
    for (n, key) in [
        (7, "upgradeSubscriptionUri"),
        (8, "upgradeSubscriptionText"),
        (11, "upgradeButtonText"),
        (12, "clientExperienceTag"),
    ] {
        out.extend(string(n, text(t, key).unwrap_or("")));
    }
    out.extend(boolean(13, t["usesGcpTos"] == true));
    out.extend(bytes(
        14,
        &[int(1, 1), int(2, amount), int(3, minimum)].concat(),
    ));
    let upgrade = t["upgradeSubscriptionType"].as_i64().or_else(|| {
        match text(t, "upgradeSubscriptionType") {
            Some("UPGRADE_TYPE_UNSPECIFIED") => Some(0),
            Some("GDP") => Some(1),
            Some("GOOGLE_ONE") => Some(2),
            Some("GDP_HELIUM") => Some(3),
            Some("GOOGLE_ONE_HELIUM") => Some(4),
            _ => None,
        }
    });
    if let Some(n) = upgrade {
        out.extend(int(9, n));
    }
    out
}
pub fn user_topic(
    user: &Value,
    assist: &Value,
    cascade: Option<&[u8]>,
    amount: i64,
    minimum: i64,
) -> Result<String, String> {
    let email = email(user)?;
    let name = text(user, "name").unwrap_or_else(|| email.split('@').next().unwrap_or(""));
    let t = assist
        .get("paidTier")
        .filter(|v| v.is_object() && !v.as_object().unwrap().is_empty())
        .or_else(|| assist.get("currentTier"))
        .unwrap_or(&Value::Null);
    let raw = [
        string(3, name),
        string(7, email),
        bytes(33, cascade.unwrap_or_default()),
        bytes(36, &tier(t, amount, minimum)),
        string(38, text(user, "picture").unwrap_or("")),
    ]
    .concat();
    Ok(topic(&[("userStatusSentinelKey", b64(raw))]))
}
pub fn credits_topic(amount: i64, minimum: i64) -> String {
    topic(&[
        ("availableCreditsSentinelKey", b64(int(2, amount))),
        ("minimumCreditAmountForUsageKey", b64(int(2, minimum))),
    ])
}
pub fn email(user: &Value) -> Result<&str, String> {
    text(user, "email")
        .filter(|s| s.contains('@') && !s.chars().any(char::is_whitespace))
        .ok_or_else(|| "Google 未返回有效账号邮箱，未创建账号。".into())
}
pub fn bundle(
    user: &Value,
    assist: &Value,
    token: &Value,
    cascade: Option<&[u8]>,
) -> Result<AntigravityCredentialBundle, String> {
    // Compatibility bootstrap fields only. Real quota is always retrieved by providers::quota.
    let mut items = BTreeMap::new();
    for (key, value) in [
        (
            "antigravityUnifiedStateSync.oauthToken",
            oauth_topic(token)?,
        ),
        (
            "antigravityUnifiedStateSync.userStatus",
            user_topic(user, assist, cascade, 1000, 50)?,
        ),
        (
            "antigravityUnifiedStateSync.modelCredits",
            credits_topic(1000, 50),
        ),
    ] {
        items.insert(
            key.into(),
            StoredDbValue {
                kind: "text".into(),
                value_b64: b64(value.as_bytes()),
            },
        );
    }
    if let Some(picture) = text(user, "picture") {
        items.insert(
            "antigravity.profileUrl".into(),
            StoredDbValue {
                kind: "text".into(),
                value_b64: b64(picture),
            },
        );
    }
    let native = json!({"token":token,"auth_method":"consumer"});
    Ok(AntigravityCredentialBundle {
        schema_version: 1,
        email: email(user)?.into(),
        source_db: "native-browser-oauth".into(),
        items,
        native_credential_b64: Some(b64(
            serde_json::to_vec(&native).map_err(|_| "凭据序列化失败")?
        )),
    })
}
fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut v = 0;
    for shift in (0..64).step_by(7) {
        let b = *data.get(*pos)?;
        *pos += 1;
        if shift == 63 && b > 1 {
            return None;
        }
        v |= ((b & 127) as u64) << shift;
        if b & 128 == 0 {
            return Some(v);
        }
    }
    None
}
fn fields(data: &[u8]) -> Option<Vec<(u64, u64, &[u8])>> {
    let mut p = 0;
    let mut out = vec![];
    while p < data.len() {
        let tag = read_varint(data, &mut p)?;
        let start = p;
        let wire = tag & 7;
        if tag >> 3 == 0 {
            return None;
        }
        let value = match wire {
            0 => {
                read_varint(data, &mut p)?;
                &data[start..p]
            }
            1 => {
                p = p.checked_add(8)?;
                data.get(start..p)?
            }
            2 => {
                let n = usize::try_from(read_varint(data, &mut p)?).ok()?;
                let s = p;
                p = p.checked_add(n)?;
                data.get(s..p)?
            }
            5 => {
                p = p.checked_add(4)?;
                data.get(start..p)?
            }
            _ => return None,
        };
        out.push((tag >> 3, wire, value));
    }
    Some(out)
}
pub fn cascade(topic_b64: &str) -> Option<Vec<u8>> {
    let top = STANDARD.decode(topic_b64).ok()?;
    for (n, w, entry) in fields(&top)? {
        if n != 1 || w != 2 {
            continue;
        }
        let parts = fields(entry)?;
        let key = parts.iter().find(|(n, w, _)| *n == 1 && *w == 2)?.2;
        if key != b"userStatusSentinelKey" {
            continue;
        }
        let row = parts.iter().find(|(n, w, _)| *n == 2 && *w == 2)?.2;
        for (n, w, v) in fields(row)? {
            if n == 1 && w == 2 {
                let user = STANDARD.decode(v).ok()?;
                for (n, w, c) in fields(&user)? {
                    if n == 33 && w == 2 {
                        return Some(c.to_vec());
                    }
                }
            }
        }
    }
    None
}
pub fn reference_cascade(app_root: &Path) -> Option<Vec<u8>> {
    let path = app_root.join("User/globalStorage/state.vscdb");
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    db.busy_timeout(std::time::Duration::from_millis(300))
        .ok()?;
    let value: String = db
        .query_row(
            "select value from ItemTable where key='antigravityUnifiedStateSync.userStatus'",
            [],
            |r| r.get(0),
        )
        .ok()?;
    cascade(&value)
}
