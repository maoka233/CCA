//! Native Claude global settings, including the existing managed-agent effort behavior.
mod agents;
#[cfg(test)]
mod tests;
use crate::native_files::{self, Edit};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};
static SETTINGS_LOCK: Mutex<()> = Mutex::new(());
#[derive(Clone, Default, Deserialize)]
pub struct Input {
    pub max_context_tokens: Option<String>,
    pub autocompact_pct: Option<String>,
    pub global_subagent_model: Option<String>,
    pub managed_agent_effort: Option<String>,
}
impl Input {
    fn requested(&self) -> bool {
        self.max_context_tokens.is_some()
            || self.autocompact_pct.is_some()
            || self.global_subagent_model.is_some()
            || self.managed_agent_effort.is_some()
    }
}
pub fn home() -> Result<PathBuf, String> {
    crate::providers::claude::claude_settings_path()
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "Claude 配置目录不可用。".into())
}
fn env(settings: &Value) -> Result<serde_json::Map<String, Value>, String> {
    match settings.get("env") {
        None | Some(Value::Null) => Ok(serde_json::Map::new()),
        Some(Value::Object(value)) => Ok(value.clone()),
        _ => Err("Claude settings.env 不是对象，未覆盖原配置。".into()),
    }
}
fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().into(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}
pub fn status(home: &Path) -> Result<Value, String> {
    let path = home.join("settings.json");
    let raw = native_files::read(&path)?;
    let settings = native_files::json(raw.as_deref())?;
    let env = env(&settings)?;
    let fixed = text(env.get("CLAUDE_CODE_AUTO_COMPACT_WINDOW"));
    let pct = text(env.get("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE"));
    Ok(
        json!({"path":path.display().to_string(),"max_context_tokens":text(env.get("CLAUDE_CODE_MAX_CONTEXT_TOKENS")),"autocompact_pct":pct,
        "fixed_autocompact_window":fixed,"autocompact_pct_active":!pct.is_empty()&&fixed.is_empty(),
        "subagent_model":text(env.get("CLAUDE_CODE_SUBAGENT_MODEL")),"managed_agent_effort":agents::current_default(home),
        "hot_apply":{"subagent_model":"new subagents after settings reload","managed_agent_effort":"new invocations of managed Agents","context_and_compaction":"restart Claude Code to guarantee"}}),
    )
}
fn clear(value: &str) -> bool {
    value.trim().is_empty() || value.trim().eq_ignore_ascii_case("clear")
}
fn positive(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = value else { return Ok(None) };
    if clear(value) {
        return Ok(Some(String::new()));
    }
    let text = value.trim();
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err("最大上下文须为正整数或 clear。".into());
    }
    let number = text
        .parse::<u64>()
        .map_err(|_| "最大上下文超出支持范围。")?;
    if number == 0 {
        return Err("最大上下文须大于 0。".into());
    }
    Ok(Some(number.to_string()))
}
fn percentage(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = value else { return Ok(None) };
    if clear(value) {
        return Ok(Some(String::new()));
    }
    let number = value
        .trim()
        .parse::<f64>()
        .map_err(|_| "自动压缩百分比须为 1 到 100 的数值或 clear。")?;
    if !number.is_finite() || !(1.0..=100.0).contains(&number) {
        return Err("自动压缩百分比须为 1 到 100 的有限数值。".into());
    }
    Ok(Some(number.to_string()))
}
fn normalized_effort(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = value else { return Ok(None) };
    if clear(value) {
        return Ok(Some(String::new()));
    }
    let value = value.trim().to_ascii_lowercase();
    if !agents::LEVELS.contains(&value.as_str()) {
        return Err("Agent 思考强度须为 low、medium、high、xhigh、max 或 clear。".into());
    }
    Ok(Some(value))
}
pub fn apply(home: &Path, input: &Input) -> Result<Value, String> {
    let _guard = SETTINGS_LOCK
        .lock()
        .map_err(|_| "Claude 设置保存状态不可用")?;
    if !input.requested() {
        let mut result = status(home)?;
        result["managed_agents_changed"] = json!(0);
        result["unmanaged_agents_skipped"] = json!(0);
        result["warnings"] = json!([]);
        return Ok(result);
    }
    // Validate every field and prepare every file before the first write.
    let context = positive(input.max_context_tokens.as_deref())?;
    let pct = percentage(input.autocompact_pct.as_deref())?;
    let model = input.global_subagent_model.as_deref().map(|s| {
        if clear(s) || s.trim().eq_ignore_ascii_case("inherit") {
            String::new()
        } else {
            s.trim().into()
        }
    });
    let effort = normalized_effort(input.managed_agent_effort.as_deref())?;
    let path = home.join("settings.json");
    let before = native_files::read(&path)?;
    let mut settings = native_files::json(before.as_deref())?;
    let mut env = env(&settings)?;
    for (key, value) in [
        ("CLAUDE_CODE_MAX_CONTEXT_TOKENS", context),
        ("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE", pct),
        ("CLAUDE_CODE_SUBAGENT_MODEL", model),
    ] {
        if let Some(value) = value {
            if value.is_empty() {
                env.remove(key);
            } else {
                env.insert(key.into(), Value::String(value));
            }
        }
    }
    if input.autocompact_pct.is_some() {
        env.remove("CLAUDE_CODE_AUTO_COMPACT_WINDOW");
    }
    if env.is_empty() {
        settings.as_object_mut().unwrap().remove("env");
    } else {
        settings["env"] = Value::Object(env);
    }
    let bytes = serde_json::to_vec_pretty(&settings).map_err(|_| "无法编码 Claude 设置")?;
    let mut edits = vec![Edit {
        path,
        before,
        after: Some(bytes),
    }];
    let mut changed = 0;
    let mut skipped = 0;
    if let Some(effort) = effort {
        let plan = agents::plan(home, &effort)?;
        changed = plan.changed;
        skipped = plan.skipped;
        edits.extend(plan.edits);
        let path = home.join(agents::DEFAULTS);
        let before = native_files::read(&path)?;
        let after = if effort.is_empty() {
            None
        } else {
            Some(
                serde_json::to_vec_pretty(&json!({"effort":effort}))
                    .map_err(|_| "无法编码 Agent 默认设置")?,
            )
        };
        edits.push(Edit {
            path,
            before,
            after,
        });
    }
    native_files::commit(&edits)?;
    let mut result = status(home).map_err(|e| format!("设置已保存，但重新读取状态失败：{e}"))?;
    result["managed_agents_changed"] = json!(changed);
    result["unmanaged_agents_skipped"] = json!(skipped);
    result["warnings"] = json!([]);
    Ok(result)
}
pub fn apply_current(input: Input) -> Result<Value, String> {
    let mut result = apply(&home()?, &input)?;
    if input.requested() {
        if let Err(warning) = clear_legacy_subagent_env() {
            result["warnings"] = json!([warning]);
        }
    }
    Ok(result)
}
#[cfg(target_os = "windows")]
fn clear_legacy_subagent_env() -> Result<(), String> {
    use windows_sys::Win32::{
        System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_SET_VALUE,
        },
        UI::WindowsAndMessaging::{
            SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
        },
    };
    let environment: Vec<u16> = "Environment\0".encode_utf16().collect();
    let name: Vec<u16> = "CLAUDE_CODE_SUBAGENT_MODEL\0".encode_utf16().collect();
    unsafe {
        let mut key = std::ptr::null_mut();
        let opened = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            environment.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        );
        if opened == 2 {
            return Ok(());
        }
        if opened != 0 {
            return Err(format!(
                "设置已保存，但旧用户环境变量未清理（Windows {opened}）。"
            ));
        }
        let deleted = RegDeleteValueW(key, name.as_ptr());
        RegCloseKey(key);
        if deleted == 2 {
            return Ok(());
        }
        if deleted != 0 {
            return Err(format!(
                "设置已保存，但旧用户环境变量未清理（Windows {deleted}）。"
            ));
        }
        let mut ignored = 0;
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            environment.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            2000,
            &mut ignored,
        );
    }
    Ok(())
}
#[cfg(not(target_os = "windows"))]
fn clear_legacy_subagent_env() -> Result<(), String> {
    Ok(())
}
