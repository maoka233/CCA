use super::{read_document, secrets};
use crate::{
    core::{AccountIdentity, ProfileKind, ProfileRecord},
    providers::antigravity_state::{
        email_from_user_status_topic, AntigravityCredentialBundle, StoredDbValue,
    },
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine as _,
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};

// Intentionally no Debug/Serialize: secret bytes must not enter logs or UI responses.
pub(super) struct PreparedProfile {
    pub record: ProfileRecord,
    pub secret: Vec<u8>,
}

pub(super) fn sanitize_id(name: &str) -> String {
    let mut text = String::new();
    let mut in_invalid_run = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            text.push(ch);
            in_invalid_run = false;
        } else if !in_invalid_run {
            text.push('-');
            in_invalid_run = true;
        }
    }
    let mut text = text.trim_matches(['-', '.']).to_owned();
    if text.is_empty() {
        text = "profile".into();
    }
    text.truncate(96);
    if !text.as_bytes()[0].is_ascii_alphanumeric() {
        text.truncate(92);
        text = format!("p-{text}");
    }
    text
}
fn string(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}
fn find_string(value: &Value, keys: &[&str]) -> Option<String> {
    match value {
        Value::Object(object) => {
            for key in keys {
                for (candidate, child) in object {
                    if candidate.eq_ignore_ascii_case(key) {
                        if let Some(text) = child.as_str().map(str::trim).filter(|s| !s.is_empty())
                        {
                            return Some(text.into());
                        }
                    }
                }
            }
            object.values().find_map(|value| find_string(value, keys))
        }
        Value::Array(values) => values.iter().find_map(|value| find_string(value, keys)),
        _ => None,
    }
}
fn account(id: &str) -> AccountIdentity {
    AccountIdentity {
        profile_id: id.into(),
        subject: None,
        email: None,
        workspace_id: None,
    }
}
fn record(service: &str, id: &str, name: &str, kind: ProfileKind) -> ProfileRecord {
    ProfileRecord {
        id: id.into(),
        service: service.into(),
        name: name.into(),
        kind,
        account: None,
        connection: BTreeMap::from([("cca_source".into(), "v1-import".into())]),
        secret_ref: Some(id.into()),
    }
}
fn serialize(value: &Value) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|_| "could not serialize imported credentials".into())
}

pub(super) fn claude(name: &str, raw: Value) -> Result<PreparedProfile, String> {
    let payload = secrets::expose(raw)?;
    if !payload.is_object() {
        return Err("Claude V1 profile is not an object".into());
    }
    let id = sanitize_id(name);
    if let Some(credentials) = payload
        .get("credentials")
        .filter(|value| value.get("claudeAiOauth").is_some())
    {
        crate::claude_accounts::validate_credentials(credentials)?;
        let mut record = record("claude", &id, name, ProfileKind::Account);
        let metadata = payload
            .get("oauth_account")
            .or_else(|| payload.get("oauthAccount"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let mut identity = account(&id);
        identity.email = string(&metadata, &["emailAddress", "email"]);
        identity.subject = string(&metadata, &["accountUuid", "accountId", "uuid"]);
        identity.workspace_id = string(&metadata, &["organizationUuid", "orgId"]);
        record.account = Some(identity);
        record
            .connection
            .insert("auth_provider".into(), "claude-ai".into());
        return Ok(PreparedProfile {
            record,
            secret: serialize(&json!({"credentials":credentials,"oauth_account":metadata}))?,
        });
    }
    let key = find_string(
        &payload,
        &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "api_key",
            "token",
        ],
    )
    .ok_or("Claude V1 profile has no recognizable API credential")?;
    let url = find_string(&payload, &["ANTHROPIC_BASE_URL", "base_url", "baseUrl"])
        .unwrap_or_else(|| "https://api.anthropic.com".into());
    let mut record = record("claude", &id, name, ProfileKind::Api);
    record.connection.insert("ANTHROPIC_BASE_URL".into(), url);
    if let Some(env) = payload.get("env").and_then(Value::as_object) {
        for (key, value) in env {
            if !["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"].contains(&key.as_str()) {
                if let Some(value) = value.as_str() {
                    record.connection.insert(key.clone(), value.into());
                }
            }
        }
    }
    Ok(PreparedProfile {
        record,
        secret: key.into_bytes(),
    })
}

fn jwt_claims(token: Option<String>) -> Value {
    token
        .and_then(|token| token.split('.').nth(1).map(str::to_owned))
        .and_then(|part| {
            URL_SAFE_NO_PAD
                .decode(&part)
                .or_else(|_| URL_SAFE.decode(&part))
                .ok()
        })
        .and_then(|bytes| secrets::parse_json(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}
fn claim(claims: &Value, keys: &[&str]) -> Option<String> {
    string(claims, keys).or_else(|| {
        claims
            .get("https://api.openai.com/auth")
            .and_then(|auth| string(auth, keys))
    })
}

pub(super) fn codex(
    name: &str,
    raw_auth: Value,
    raw_config: Value,
) -> Result<PreparedProfile, String> {
    let auth = secrets::expose(raw_auth)?;
    let config = secrets::expose(raw_config)?;
    if !auth.is_object() || !config.is_object() {
        return Err("Codex V1 auth/config is not an object".into());
    }
    let id = sanitize_id(name);
    let top = &config["top_level"];
    let api_key = string(&auth, &["OPENAI_API_KEY"]);
    let is_api = config["kind"] == "api-provider"
        || top["preferred_auth_method"] == "apikey"
        || api_key.is_some();
    if is_api {
        let key = api_key.ok_or("Codex V1 API profile is missing its API key after decryption")?;
        let mut record = record("codex", &id, name, ProfileKind::Api);
        let managed = &config["managed_provider"];
        let url = string(&config["codex_tool"]["speed_proxy"], &["upstream_base_url"])
            .or_else(|| string(managed, &["base_url"]))
            .unwrap_or_else(|| "https://api.openai.com/v1".into());
        let provider = string(managed, &["id"])
            .or_else(|| string(top, &["model_provider"]))
            .unwrap_or_else(|| "cca_migrated".into());
        record.connection.insert("base_url".into(), url);
        record.connection.insert("provider_id".into(), provider);
        for key in [
            "model",
            "model_reasoning_effort",
            "service_tier",
            "model_verbosity",
            "plan_mode_reasoning_effort",
            "model_reasoning_summary",
            "model_auto_compact_token_limit",
        ] {
            let value = match top.get(key) {
                Some(Value::String(s)) => Some(s.clone()),
                Some(Value::Number(n)) => Some(n.to_string()),
                _ => None,
            };
            if let Some(value) = value {
                record.connection.insert(key.into(), value);
            }
        }
        return Ok(PreparedProfile {
            record,
            secret: key.into_bytes(),
        });
    }
    let tokens = &auth["tokens"];
    if string(tokens, &["access_token", "refresh_token", "id_token"]).is_none() {
        return Err("Codex V1 account has no recognizable OAuth tokens after decryption".into());
    }
    let claims = jwt_claims(string(tokens, &["id_token", "access_token"]));
    let mut identity = account(&id);
    identity.email = string(tokens, &["email"]).or_else(|| claim(&claims, &["email"]));
    identity.subject = claim(&claims, &["sub"]);
    identity.workspace_id = string(&auth, &["account_id", "chatgpt_account_id", "workspace_id"])
        .or_else(|| {
            string(
                tokens,
                &["account_id", "chatgpt_account_id", "workspace_id"],
            )
        })
        .or_else(|| {
            claim(
                &claims,
                &["chatgpt_account_id", "account_id", "workspace_id"],
            )
        });
    let mut record = record("codex", &id, name, ProfileKind::Account);
    record.account = Some(identity);
    // Store the decrypted JSON, never the original DPAPI envelope bytes.
    Ok(PreparedProfile {
        record,
        secret: serialize(&auth)?,
    })
}

pub(super) fn antigravity(
    name: &str,
    directory: &Path,
    raw: Value,
) -> Result<PreparedProfile, String> {
    let payload = secrets::expose(raw)?;
    let raw_items = payload
        .as_object()
        .ok_or("Antigravity V1 DB items are not an object")?;
    let mut items = BTreeMap::new();
    for key in [
        "antigravityUnifiedStateSync.oauthToken",
        "antigravityUnifiedStateSync.userStatus",
        "antigravityUnifiedStateSync.modelCredits",
        "antigravity.profileUrl",
    ] {
        let Some(saved) = raw_items.get(key) else {
            continue;
        };
        let (kind, bytes) = match saved.get("type").and_then(Value::as_str).unwrap_or("text") {
            "null" => ("null", Vec::new()),
            "base64" => (
                "blob",
                STANDARD
                    .decode(
                        saved
                            .get("value")
                            .and_then(Value::as_str)
                            .ok_or("Antigravity blob has no base64 value")?,
                    )
                    .map_err(|_| "invalid Antigravity DB blob base64")?,
            ),
            "text" => (
                "text",
                match saved.get("value") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::String(s)) => s.as_bytes().to_vec(),
                    Some(value) => value.to_string().into_bytes(),
                },
            ),
            _ => return Err("unsupported Antigravity V1 DB value type".into()),
        };
        items.insert(
            key.to_owned(),
            StoredDbValue {
                kind: kind.into(),
                value_b64: STANDARD.encode(bytes),
            },
        );
    }
    for key in [
        "antigravityUnifiedStateSync.oauthToken",
        "antigravityUnifiedStateSync.userStatus",
    ] {
        if items.get(key).map_or(true, |item| {
            item.kind == "null" || item.value_b64.is_empty()
        }) {
            return Err("Antigravity V1 profile is missing required auth DB items".into());
        }
    }
    let status = &items["antigravityUnifiedStateSync.userStatus"];
    let status = STANDARD
        .decode(&status.value_b64)
        .map_err(|_| "invalid Antigravity user status")?;
    let email = std::str::from_utf8(&status)
        .ok()
        .and_then(email_from_user_status_topic)
        .ok_or("Antigravity V1 user status has no readable email")?;
    let credential_path = directory.join("windows_credentials/gemini_antigravity.json");
    let native_credential_b64 = if credential_path.is_file() {
        let value = secrets::expose(read_document(&credential_path)?)?;
        if !value.is_object() && !value.is_array() {
            return Err("invalid Antigravity native credential document".into());
        }
        Some(STANDARD.encode(serialize(&value)?))
    } else {
        None
    };
    let id = sanitize_id(name);
    let bundle = AntigravityCredentialBundle {
        schema_version: 1,
        email: email.clone(),
        source_db: directory.join("db_items.json").display().to_string(),
        items,
        native_credential_b64,
    };
    let mut record = record("antigravity", &id, name, ProfileKind::Account);
    let mut identity = account(&id);
    identity.email = Some(email);
    record.account = Some(identity);
    Ok(PreparedProfile {
        record,
        secret: serde_json::to_vec(&bundle)
            .map_err(|_| "could not serialize Antigravity credentials")?,
    })
}
