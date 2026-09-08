use std::{env, fs, path::PathBuf};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use rusqlite::{types::ValueRef, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AntigravityDiskState {
    pub app_root: Option<PathBuf>,
    pub state_db: Option<PathBuf>,
    pub email: Option<String>,
    pub auth_status: String,
    pub oauth_present: bool,
    pub user_status_present: bool,
    pub model_credits_present: bool,
    pub profile_url_present: bool,
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredDbValue {
    pub kind: String,
    pub value_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntigravityCredentialBundle {
    pub schema_version: u32,
    pub email: String,
    pub source_db: String,
    pub items: BTreeMap<String, StoredDbValue>,
    #[serde(default)]
    pub native_credential_b64: Option<String>,
}

const PROFILE_DB_KEYS: [&str; 4] = [
    "antigravityUnifiedStateSync.oauthToken",
    "antigravityUnifiedStateSync.userStatus",
    "antigravityUnifiedStateSync.modelCredits",
    "antigravity.profileUrl",
];

pub fn discover_app_root() -> Option<PathBuf> {
    if let Some(path) = env::var_os("CCA_V2_ANTIGRAVITY_HOME").map(PathBuf::from) {
        return path.is_dir().then_some(path);
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = env::var_os("APPDATA") {
            let path = PathBuf::from(appdata).join("Antigravity");
            if path.is_dir() {
                return Some(path);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env::var_os("HOME") {
            let root = PathBuf::from(home)
                .join("Library")
                .join("Application Support");
            for name in ["Antigravity", "antigravity"] {
                let candidate = root.join(name);
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub fn inspect_disk() -> Result<AntigravityDiskState, String> {
    let Some(root) = discover_app_root() else {
        return Ok(AntigravityDiskState {
            auth_status: "not-installed-or-undiscovered".into(),
            ..Default::default()
        });
    };
    let db = [
        root.join("User/globalStorage/state.vscdb"),
        root.join("User/globalStorage/state.vscdb.backup"),
    ]
    .into_iter()
    .find(|path| path.is_file());
    let Some(db) = db else {
        return Ok(AntigravityDiskState {
            app_root: Some(root),
            auth_status: "state-db-missing".into(),
            ..Default::default()
        });
    };
    let connection = Connection::open_with_flags(
        &db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("failed to open Antigravity state DB read-only: {error}"))?;
    let mut statement = connection
        .prepare("select key, value from ItemTable where key in (?1,?2,?3,?4) order by key")
        .map_err(|error| format!("failed to query Antigravity state DB: {error}"))?;
    let rows = statement
        .query_map(
            rusqlite::params![
                "antigravityUnifiedStateSync.oauthToken",
                "antigravityUnifiedStateSync.userStatus",
                "antigravityUnifiedStateSync.modelCredits",
                "antigravity.profileUrl"
            ],
            |row| {
                let key = row.get::<_, String>(0)?;
                let value = match row.get_ref(1)? {
                    ValueRef::Text(value) | ValueRef::Blob(value) => value.to_vec(),
                    ValueRef::Null => Vec::new(),
                    ValueRef::Integer(value) => value.to_string().into_bytes(),
                    ValueRef::Real(value) => value.to_string().into_bytes(),
                };
                Ok((key, value))
            },
        )
        .map_err(|error| format!("failed to read Antigravity state DB: {error}"))?;

    let mut oauth = None;
    let mut user_status = None;
    let mut credits = None;
    let mut profile_url = None;
    for row in rows {
        let (key, bytes) = row.map_err(|error| error.to_string())?;
        match key.as_str() {
            "antigravityUnifiedStateSync.oauthToken" => oauth = Some(bytes),
            "antigravityUnifiedStateSync.userStatus" => user_status = Some(bytes),
            "antigravityUnifiedStateSync.modelCredits" => credits = Some(bytes),
            "antigravity.profileUrl" => profile_url = Some(bytes),
            _ => {}
        }
    }
    let email = user_status
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(email_from_user_status_topic);
    let auth_status = if oauth.as_ref().is_some_and(|value| value.len() > 700)
        && user_status.as_ref().is_some_and(|value| value.len() > 100)
        && (credits.as_ref().is_some_and(|value| !value.is_empty())
            || profile_url.as_ref().is_some_and(|value| !value.is_empty()))
    {
        "usable"
    } else if oauth.as_ref().is_some_and(|value| !value.is_empty()) {
        "signed-out-or-incomplete"
    } else {
        "missing-auth"
    };
    let revision = fs::metadata(&db)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| {
            let mut hasher = Sha256::new();
            hasher.update(db.to_string_lossy().as_bytes());
            hasher.update(duration.as_nanos().to_le_bytes());
            format!("{:x}", hasher.finalize())
        });
    Ok(AntigravityDiskState {
        app_root: Some(root),
        state_db: Some(db),
        email,
        auth_status: auth_status.into(),
        oauth_present: oauth.as_ref().is_some_and(|value| !value.is_empty()),
        user_status_present: user_status.as_ref().is_some_and(|value| !value.is_empty()),
        model_credits_present: credits.as_ref().is_some_and(|value| !value.is_empty()),
        profile_url_present: profile_url.as_ref().is_some_and(|value| !value.is_empty()),
        revision,
    })
}

pub fn restore_bundle_to_disk(bundle: &AntigravityCredentialBundle) -> Result<String, String> {
    let root =
        discover_app_root().ok_or_else(|| "Antigravity data root was not found".to_string())?;
    let db = root.join("User/globalStorage/state.vscdb");
    if !db.is_file() {
        return Err("Antigravity primary state DB was not found".into());
    }
    let mut connection = Connection::open(&db)
        .map_err(|error| format!("failed to open Antigravity state DB: {error}"))?;
    let transaction = connection
        .transaction()
        .map_err(|error| format!("failed to start Antigravity DB transaction: {error}"))?;
    for (key, stored) in &bundle.items {
        if !PROFILE_DB_KEYS.contains(&key.as_str()) {
            return Err(format!(
                "refusing to restore unsupported Antigravity DB key: {key}"
            ));
        }
        let bytes = STANDARD
            .decode(&stored.value_b64)
            .map_err(|error| format!("invalid Antigravity bundle value for {key}: {error}"))?;
        let value = match stored.kind.as_str() {
            "text" => rusqlite::types::Value::Text(
                String::from_utf8(bytes)
                    .map_err(|_| format!("invalid UTF-8 text value for {key}"))?,
            ),
            "blob" => rusqlite::types::Value::Blob(bytes),
            "null" => rusqlite::types::Value::Null,
            "integer" => rusqlite::types::Value::Integer(
                String::from_utf8(bytes)
                    .map_err(|_| format!("invalid integer value for {key}"))?
                    .parse()
                    .map_err(|_| format!("invalid integer value for {key}"))?,
            ),
            "real" => rusqlite::types::Value::Real(
                String::from_utf8(bytes)
                    .map_err(|_| format!("invalid real value for {key}"))?
                    .parse()
                    .map_err(|_| format!("invalid real value for {key}"))?,
            ),
            other => return Err(format!("unsupported Antigravity DB value kind: {other}")),
        };
        transaction
            .execute(
                "insert into ItemTable (key,value) values (?1,?2) on conflict(key) do update set value=excluded.value",
                rusqlite::params![key, value],
            )
            .map_err(|error| format!("failed to restore Antigravity key {key}: {error}"))?;
    }
    let status_value: rusqlite::types::Value = transaction
        .query_row(
            "select value from ItemTable where key='antigravityUnifiedStateSync.userStatus'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| format!("failed to verify Antigravity userStatus: {error}"))?;
    let status_bytes = match status_value {
        rusqlite::types::Value::Text(value) => value.into_bytes(),
        rusqlite::types::Value::Blob(value) => value,
        _ => {
            return Err(
                "Antigravity userStatus has an unsupported SQLite type after restore".into(),
            )
        }
    };
    let observed_email = std::str::from_utf8(&status_bytes)
        .ok()
        .and_then(email_from_user_status_topic)
        .ok_or_else(|| "restored Antigravity userStatus has no account email".to_string())?;
    if !observed_email.eq_ignore_ascii_case(&bundle.email) {
        return Err(format!(
            "Antigravity restored identity mismatch: expected {}, observed {}",
            bundle.email, observed_email
        ));
    }
    transaction
        .commit()
        .map_err(|error| format!("failed to commit Antigravity DB transaction: {error}"))?;
    Ok(observed_email)
}

pub fn capture_live_bundle() -> Result<AntigravityCredentialBundle, String> {
    let root =
        discover_app_root().ok_or_else(|| "Antigravity data root was not found".to_string())?;
    let db = [
        root.join("User/globalStorage/state.vscdb"),
        root.join("User/globalStorage/state.vscdb.backup"),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .ok_or_else(|| "Antigravity state DB was not found".to_string())?;
    let connection = Connection::open_with_flags(
        &db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("failed to open Antigravity state DB read-only: {error}"))?;
    let mut statement = connection
        .prepare("select key, value from ItemTable where key in (?1,?2,?3,?4) order by key")
        .map_err(|error| format!("failed to query Antigravity state DB: {error}"))?;
    let rows = statement
        .query_map(
            rusqlite::params![
                PROFILE_DB_KEYS[0],
                PROFILE_DB_KEYS[1],
                PROFILE_DB_KEYS[2],
                PROFILE_DB_KEYS[3]
            ],
            |row| {
                let key = row.get::<_, String>(0)?;
                let (kind, bytes) = match row.get_ref(1)? {
                    ValueRef::Text(value) => ("text", value.to_vec()),
                    ValueRef::Blob(value) => ("blob", value.to_vec()),
                    ValueRef::Null => ("null", Vec::new()),
                    ValueRef::Integer(value) => ("integer", value.to_string().into_bytes()),
                    ValueRef::Real(value) => ("real", value.to_string().into_bytes()),
                };
                Ok((key, kind.to_string(), bytes))
            },
        )
        .map_err(|error| format!("failed to read Antigravity state DB: {error}"))?;
    let mut items = BTreeMap::new();
    let mut user_status = None;
    for row in rows {
        let (key, kind, bytes) = row.map_err(|error| error.to_string())?;
        if key == "antigravityUnifiedStateSync.userStatus" {
            user_status = Some(bytes.clone());
        }
        items.insert(
            key,
            StoredDbValue {
                kind,
                value_b64: STANDARD.encode(bytes),
            },
        );
    }
    let email = user_status
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(email_from_user_status_topic)
        .ok_or_else(|| {
            "Antigravity userStatus did not contain a usable account email".to_string()
        })?;
    if !items.contains_key("antigravityUnifiedStateSync.oauthToken") {
        return Err(
            "Antigravity oauthToken is missing; refusing to capture an incomplete profile".into(),
        );
    }
    Ok(AntigravityCredentialBundle {
        schema_version: 1,
        email,
        source_db: db.to_string_lossy().into_owned(),
        items,
        native_credential_b64: None,
    })
}

pub(crate) fn email_from_user_status_topic(value: &str) -> Option<String> {
    let topic = STANDARD.decode(value).ok()?;
    for (field, wire, entry) in proto_fields(&topic) {
        if field != 1 || wire != 2 {
            continue;
        }
        let mut key = None;
        let mut row = None;
        for (entry_field, entry_wire, entry_value) in proto_fields(entry) {
            if entry_field == 1 && entry_wire == 2 {
                key = std::str::from_utf8(entry_value).ok().map(str::to_owned);
            } else if entry_field == 2 && entry_wire == 2 {
                row = Some(entry_value);
            }
        }
        if key.as_deref() != Some("userStatusSentinelKey") {
            continue;
        }
        let row = row?;
        for (row_field, row_wire, row_value) in proto_fields(row) {
            if row_field != 1 || row_wire != 2 {
                continue;
            }
            let encoded_status = std::str::from_utf8(row_value).ok()?;
            let status = STANDARD.decode(encoded_status).ok()?;
            for (status_field, status_wire, status_value) in proto_fields(&status) {
                if status_field == 7 && status_wire == 2 {
                    let email = std::str::from_utf8(status_value).ok()?.trim().to_owned();
                    if email.contains('@') {
                        return Some(email);
                    }
                }
            }
        }
    }
    None
}

fn proto_fields(bytes: &[u8]) -> Vec<(u64, u64, &[u8])> {
    let mut output = Vec::new();
    let mut position = 0usize;
    while position < bytes.len() {
        let Some((tag, next)) = read_varint(bytes, position) else {
            break;
        };
        position = next;
        let field = tag >> 3;
        let wire = tag & 7;
        match wire {
            0 => {
                let Some((_value, next)) = read_varint(bytes, position) else {
                    break;
                };
                output.push((field, wire, &bytes[position..position]));
                position = next;
            }
            1 => {
                if position + 8 > bytes.len() {
                    break;
                }
                output.push((field, wire, &bytes[position..position + 8]));
                position += 8;
            }
            2 => {
                let Some((length, next)) = read_varint(bytes, position) else {
                    break;
                };
                position = next;
                let end = position.saturating_add(length as usize);
                if end > bytes.len() {
                    break;
                }
                output.push((field, wire, &bytes[position..end]));
                position = end;
            }
            5 => {
                if position + 4 > bytes.len() {
                    break;
                }
                output.push((field, wire, &bytes[position..position + 4]));
                position += 4;
            }
            _ => break,
        }
    }
    output
}

fn read_varint(bytes: &[u8], mut position: usize) -> Option<(u64, usize)> {
    let mut value = 0u64;
    let mut shift = 0u32;
    while position < bytes.len() && shift < 64 {
        let byte = bytes[position];
        position += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some((value, position));
        }
        shift += 7;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
        out
    }
    fn field_bytes(field: u64, value: &[u8]) -> Vec<u8> {
        let mut out = varint((field << 3) | 2);
        out.extend(varint(value.len() as u64));
        out.extend(value);
        out
    }

    #[test]
    fn extracts_email_from_user_status_topic() {
        let email = "neo@example.invalid";
        let status = field_bytes(7, email.as_bytes());
        let encoded_status = STANDARD.encode(status);
        let row = field_bytes(1, encoded_status.as_bytes());
        let mut entry = field_bytes(1, b"userStatusSentinelKey");
        entry.extend(field_bytes(2, &row));
        let topic = field_bytes(1, &entry);
        assert_eq!(
            email_from_user_status_topic(&STANDARD.encode(topic)).as_deref(),
            Some(email)
        );
    }
}
