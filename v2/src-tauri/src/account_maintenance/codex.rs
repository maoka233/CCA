use super::*;
use toml_edit::{value, DocumentMut, Item};

pub(super) fn plan(paths: &Paths, lane: Lane) -> Result<Vec<Edit>, String> {
    let marker = native_files::read(&paths.marker)?;
    let current = native_files::json(marker.as_deref())?;
    let other = if lane == Lane::Account {
        "api_profile"
    } else {
        "account_profile"
    };
    if current
        .get(other)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        return Err("另一通道仍在使用；请先切换到要保留的账号/API，再清除此通道。".into());
    }
    let config_path = paths.home.join("config.toml");
    let before = native_files::read(&config_path)?;
    let config = reset_config(before.as_deref())?;
    let auth_path = paths.home.join("auth.json");
    let auth_before = native_files::read(&auth_path)?;
    // The client-owned auth file may contain tokens or an API key. Keep a vault backup first.
    Ok(vec![
        Edit {
            path: config_path,
            before,
            after: Some(config),
        },
        Edit {
            path: auth_path,
            before: auth_before,
            after: None,
        },
        Edit {
            path: paths.marker.clone(),
            before: marker,
            after: None,
        },
    ])
}
pub(super) fn reset_config(before: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let bytes = before.unwrap_or_default();
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| "Codex 配置不是 UTF-8，未清除登录。")?;
    let mut document = text
        .parse::<DocumentMut>()
        .map_err(|_| "Codex TOML 无效，未清除登录。")?;
    for key in [
        "model_provider",
        "preferred_auth_method",
        "model_catalog_json",
    ] {
        document.remove(key);
    }
    document["model_auto_compact_token_limit"] = value(450_000);
    if let Some(providers) = document
        .get_mut("model_providers")
        .and_then(Item::as_table_like_mut)
    {
        for key in ["codex_tool_api", "codex_tool_CPA", "codex_tool_api_key"] {
            providers.remove(key);
        }
    }
    // Do not remove user provider tables, MCP settings, trusted workspaces, or session defaults.
    let mut output = document.to_string();
    // toml_edit attaches leading comments to the first key; deleting that key must
    // not silently delete user comments that appeared before it.
    let header: String = text
        .split_inclusive('\n')
        .take_while(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
        .collect();
    if !header.is_empty() && !output.starts_with(&header) {
        output.insert_str(0, &header);
    }
    Ok(output.into_bytes())
}
