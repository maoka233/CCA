use super::*;
use crate::core::{secret, ProfileKind};
use std::collections::BTreeMap;

const CONNECTION_KEYS: &[&str] = &[
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
    "ANTHROPIC_DEFAULT_FABLE_MODEL_DESCRIPTION",
    "ANTHROPIC_DEFAULT_FABLE_MODEL_SUPPORTED_CAPABILITIES",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL_DESCRIPTION",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL_SUPPORTED_CAPABILITIES",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
    "ANTHROPIC_DEFAULT_SONNET_MODEL_DESCRIPTION",
    "ANTHROPIC_DEFAULT_SONNET_MODEL_SUPPORTED_CAPABILITIES",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
    "ANTHROPIC_DEFAULT_OPUS_MODEL_DESCRIPTION",
    "ANTHROPIC_DEFAULT_OPUS_MODEL_SUPPORTED_CAPABILITIES",
    "ANTHROPIC_CUSTOM_MODEL_OPTION",
    "ANTHROPIC_CUSTOM_MODEL_OPTION_NAME",
    "ANTHROPIC_CUSTOM_MODEL_OPTION_DESCRIPTION",
    "ANTHROPIC_CUSTOM_MODEL_OPTION_SUPPORTED_CAPABILITIES",
    "CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY",
];
#[derive(Clone)]
pub(super) struct KeychainSlot {
    pub service: String,
    pub account: String,
}
#[cfg(target_os = "macos")]
pub(super) fn native_keychain_slot(_home: &Path) -> Result<Option<KeychainSlot>, String> {
    // Claude's custom config directory namespaces its Keychain service. Do not fall back
    // to the default entry when an isolated directory is in use.
    let custom = std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .or_else(|| std::env::var("CCA_V2_CLAUDE_HOME").ok());
    let account = std::env::var("USER").map_err(|_| "无法识别当前 macOS 钥匙串用户。")?;
    if account.is_empty() {
        return Err("macOS 用户名为空，未修改登录。".into());
    }
    Ok(Some(KeychainSlot {
        service: keychain_service(custom.as_deref()),
        account,
    }))
}
#[cfg(not(target_os = "macos"))]
pub(super) fn native_keychain_slot(_home: &Path) -> Result<Option<KeychainSlot>, String> {
    Ok(None)
}
#[cfg(any(test, target_os = "macos"))]
pub(super) fn keychain_service(custom: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    match custom {
        Some(dir) => format!(
            "Claude Code-credentials-{:x}",
            Sha256::digest(dir.as_bytes())
        )
        .chars()
        .take("Claude Code-credentials-".len() + 8)
        .collect(),
        None => "Claude Code-credentials".into(),
    }
}
fn remove_oauth(bytes: Option<&[u8]>) -> Result<Option<Vec<u8>>, String> {
    let mut doc = native_files::json(bytes)?;
    if doc
        .as_object_mut()
        .unwrap()
        .remove("claudeAiOauth")
        .is_none()
    {
        return Ok(bytes.map(<[u8]>::to_vec));
    }
    if doc.as_object().unwrap().is_empty() {
        Ok(None)
    } else {
        serde_json::to_vec_pretty(&doc)
            .map(Some)
            .map_err(|_| "Cannot serialize credential metadata".into())
    }
}
fn env_mut(settings: &mut Value) -> Result<Option<&mut serde_json::Map<String, Value>>, String> {
    match settings.get_mut("env") {
        Some(Value::Object(env)) => Ok(Some(env)),
        Some(Value::Null) | None => Ok(None),
        _ => Err("Claude env 不是对象，未覆盖配置。".into()),
    }
}
fn clear_settings(settings: &mut Value, lane: Lane) -> Result<(), String> {
    if let Some(env) = env_mut(settings)? {
        if lane == Lane::Api {
            for key in CONNECTION_KEYS {
                env.remove(*key);
            }
        } else {
            env.remove("CLAUDE_CODE_OAUTH_TOKEN");
        }
        if env.is_empty() {
            settings.as_object_mut().unwrap().remove("env");
        }
    }
    if lane == Lane::Api {
        let obj = settings.as_object_mut().unwrap();
        obj.remove("apiKeyHelper");
        obj.remove("fallbackModel");
    }
    Ok(())
}
fn marker_edit(platform: &dyn PlatformAdapter, paths: &Paths, lane: Lane) -> Result<Edit, String> {
    let before = native_files::read(&paths.marker)?;
    let marker = native_files::json(before.as_deref())?;
    let remove = if let Some(id) = marker["profile_id"].as_str() {
        match ProfileRepository::new(platform.config_root())
            .load("claude", id)
            .map_err(|e| e.to_string())?
        {
            Some(p) => (p.kind == ProfileKind::Api) == (lane == Lane::Api),
            None => true,
        }
    } else {
        false
    };
    let after = if remove { None } else { before.clone() };
    Ok(Edit {
        path: paths.marker.clone(),
        before,
        after,
    })
}
pub(super) fn clear_at(
    platform: &dyn PlatformAdapter,
    paths: &Paths,
    lane: Lane,
    slot: Option<&KeychainSlot>,
) -> Result<Report, String> {
    let mut edits = vec![
        json_edit(&paths.home.join("settings.json"), |v| {
            clear_settings(v, lane)
        })?,
        marker_edit(platform, paths, lane)?,
    ];
    let mut external = None;
    if lane == Lane::Account {
        let auth = paths.home.join(".credentials.json");
        let before = native_files::read(&auth)?;
        let after = remove_oauth(before.as_deref())?;
        edits.push(Edit {
            path: auth,
            before,
            after,
        });
        edits.push(json_edit(&paths.global, |v| {
            v.as_object_mut().unwrap().remove("oauthAccount");
            Ok(())
        })?);
        if let Some(slot) = slot {
            let before = platform
                .load_secret(&slot.service, &slot.account)
                .map_err(|_| "无法读取 Claude 登录钥匙串，未清除文件。")?;
            let after = remove_oauth(before.as_deref())?;
            if before != after {
                external = Some((slot, before, after));
            }
        }
    }
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let extra=external.as_ref().map(|(slot,before,_)|json!({"service":slot.service,"account":slot.account,"before_b64":before.as_ref().map(|v|STANDARD.encode(v))})).unwrap_or(Value::Null);
    let backup_ref = backup(platform, "claude", &edits, &extra)?;
    if let Some((slot, before, after)) = &external {
        if platform
            .load_secret(&slot.service, &slot.account)
            .map_err(|_| "Claude 钥匙串状态不可用")?
            != *before
        {
            return Err("Claude 钥匙串已被其他操作修改，未覆盖。".into());
        }
        write_keychain(platform, slot, after.as_deref())?;
    }
    if let Err(error) = native_files::commit(&edits) {
        if let Some((slot, before, _)) = external {
            if write_keychain(platform, slot, before.as_deref()).is_err() {
                return Err(format!(
                    "{error}；Claude 钥匙串回滚未完成，备份：{}",
                    backup_ref.as_deref().unwrap_or("none")
                ));
            }
        }
        return Err(error);
    }
    let mut report = Report::new("claude");
    report.backup_ref = backup_ref;
    report.changed_files = edits.iter().filter(|e| e.before != e.after).count();
    report.message = if lane == Lane::Account {
        "Claude 当前账号已清除；API 设置、保存的账号和聊天记录保留。"
    } else {
        "Claude 当前 API 连接已清除；账号、会话模型、思考强度和全局设置保留。"
    }
    .into();
    Ok(report)
}
fn write_keychain(
    platform: &dyn PlatformAdapter,
    slot: &KeychainSlot,
    value: Option<&[u8]>,
) -> Result<(), String> {
    match value {
        Some(value) => platform.store_secret(&slot.service, &slot.account, value),
        None => platform.delete_secret(&slot.service, &slot.account),
    }
    .map_err(|_| "Claude 钥匙串修改失败。".into())
}
pub(super) fn import_at(
    platform: &dyn PlatformAdapter,
    paths: &Paths,
    input: ImportInput,
) -> Result<Report, String> {
    let repository = ProfileRepository::new(platform.config_root());
    crate::core::profile::validate_id(&input.id)?;
    if repository
        .list("claude")
        .map_err(|e| e.to_string())?
        .iter()
        .any(|p| p.id.eq_ignore_ascii_case(&input.id))
    {
        return Err("导入标识已存在，原配置未覆盖。".into());
    }
    let settings_path = paths.home.join("settings.json");
    let before =
        native_files::read(&settings_path)?.ok_or("没有可导入的 Claude settings.json。")?;
    let mut settings = native_files::json(Some(&before))?;
    let env = match settings.get("env") {
        Some(Value::Object(v)) => v.clone(),
        None | Some(Value::Null) => serde_json::Map::new(),
        _ => return Err("Claude env 不是对象。".into()),
    };
    let text = |key: &str| {
        env.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let mut secret = text("ANTHROPIC_AUTH_TOKEN")
        .or_else(|| text("ANTHROPIC_API_KEY"))
        .map(str::to_owned);
    if secret.is_none() {
        let marker = native_files::json(native_files::read(&paths.marker)?.as_deref())?;
        if let Some(id) = marker["profile_id"].as_str() {
            if let Some(p) = repository.load("claude", id).map_err(|e| e.to_string())? {
                let expected =
                    crate::providers::claude::helper_command(id).map_err(|e| e.to_string())?;
                if p.kind == ProfileKind::Api
                    && settings["apiKeyHelper"].as_str() == Some(expected.as_str())
                {
                    let bytes = platform
                        .load_secret(
                            &secret::namespace("claude"),
                            p.secret_ref.as_deref().ok_or("当前 API 没有关联密钥")?,
                        )
                        .map_err(|e| e.to_string())?
                        .ok_or("当前 API 密钥不存在")?;
                    secret = Some(String::from_utf8(bytes).map_err(|_| "当前 API 密钥编码无效")?);
                }
            }
        }
    }
    let secret = secret.ok_or(
        "现有配置没有可导入的 API 密钥；不会执行第三方 apiKeyHelper，请在新建 API 中填写密钥。",
    )?;
    let connection: BTreeMap<String, String> = env
        .iter()
        .filter(|(k, _)| {
            CONNECTION_KEYS.contains(&k.as_str())
                && !matches!(k.as_str(), "ANTHROPIC_API_KEY" | "ANTHROPIC_AUTH_TOKEN")
        })
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.into())))
        .collect();
    let base_url = text("ANTHROPIC_BASE_URL")
        .unwrap_or("https://api.anthropic.com")
        .to_owned();
    let new_helper =
        crate::providers::claude::helper_command(&input.id).map_err(|e| e.to_string())?;
    if let Some(env) = env_mut(&mut settings)? {
        env.remove("ANTHROPIC_API_KEY");
        env.remove("ANTHROPIC_AUTH_TOKEN");
    }
    settings["apiKeyHelper"] = json!(new_helper);
    let marker_before = native_files::read(&paths.marker)?;
    let edits = vec![
        Edit {
            path: settings_path,
            before: Some(before),
            after: Some(
                serde_json::to_vec_pretty(&settings).map_err(|_| "Cannot serialize settings")?,
            ),
        },
        Edit {
            path: paths.marker.clone(),
            before: marker_before,
            after: Some(serde_json::to_vec(&json!({"profile_id":input.id})).unwrap()),
        },
    ];
    let backup_ref = backup(platform, "claude-import", &edits, &Value::Null)?;
    let ns = secret::namespace("claude");
    let old_secret = platform
        .load_secret(&ns, &input.id)
        .map_err(|e| e.to_string())?;
    let record = crate::api_profiles::save(
        platform,
        crate::api_profiles::ApiProfileInput {
            service: "claude".into(),
            id: input.id.clone(),
            name: if input.name.trim().is_empty() {
                input.id.clone()
            } else {
                input.name
            },
            base_url,
            secret,
            env: connection,
            update: false,
        },
    )?;
    if let Err(error) = native_files::commit(&edits) {
        let metadata = repository.delete("claude", &input.id);
        let vault = match old_secret {
            Some(v) => platform.store_secret(&ns, &input.id, &v),
            None => platform.delete_secret(&ns, &input.id),
        };
        if metadata.is_err() || vault.is_err() {
            return Err(format!("{error}；新建配置回滚未完成。"));
        }
        return Err(error);
    }
    let mut report = Report::new("claude");
    report.changed_files = edits.len();
    report.profile = Some(record);
    report.backup_ref = backup_ref;
    report.message = "Claude API 已原生导入并应用；现有会话参数未改变，密钥转入系统凭据库。".into();
    Ok(report)
}
#[cfg(target_os = "windows")]
pub(super) fn clear_user_env(lane: Lane) -> Vec<String> {
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_SET_VALUE,
        },
        UI::WindowsAndMessaging::{
            SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
        },
    };
    let names: Vec<&str> = if lane == Lane::Account {
        vec!["CLAUDE_CODE_OAUTH_TOKEN"]
    } else {
        CONNECTION_KEYS.to_vec()
    };
    let mut warnings = vec![];
    let path: Vec<u16> = "Environment\0".encode_utf16().collect();
    unsafe {
        let mut key = std::ptr::null_mut();
        let result = RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_SET_VALUE, &mut key);
        if result == ERROR_FILE_NOT_FOUND {
            return warnings;
        }
        if result != ERROR_SUCCESS {
            return vec!["用户环境变量清理失败；新终端可能仍有旧连接。".into()];
        }
        for name in names {
            let wide: Vec<u16> = format!("{name}\0").encode_utf16().collect();
            let rc = RegDeleteValueW(key, wide.as_ptr());
            if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
                warnings.push(format!("未清除用户环境变量 {name}。"));
            }
        }
        RegCloseKey(key);
        let mut result = 0;
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            path.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1000,
            &mut result,
        );
    }
    warnings
}
#[cfg(not(target_os = "windows"))]
pub(super) fn clear_user_env(_lane: Lane) -> Vec<String> {
    vec!["Shell 启动文件中的环境变量不会自动编辑；若曾手动设置连接，请同步清除。".into()]
}
