//! Modify only the effort field of CCA-managed, simple agent definitions.
//! User prompts, comments, unknown YAML and unmanaged files are never reconstructed.
use crate::native_files::{self, Edit};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
const COMMENT: &str = "# ai-tool-manager-managed: claude-agent-v1";
const MARKER: &str = "<!-- ai-tool-manager:claude-agent:v1 -->";
pub const DEFAULTS: &str = ".ai-tool-manager-agent-defaults.json";
pub const LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
pub struct Plan {
    pub edits: Vec<Edit>,
    pub changed: usize,
    pub skipped: usize,
}
fn scalar(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.starts_with('"') {
        serde_json::from_str::<String>(text).ok()
    } else if text.starts_with('\'') && text.ends_with('\'') && text.len() >= 2 {
        Some(text[1..text.len() - 1].replace("''", "'"))
    } else if text.starts_with(['[', '{', '|', '>', '&', '*']) {
        None
    } else {
        Some(text.into())
    }
}
fn rewrite(raw: &[u8], effort: &str) -> Option<Vec<u8>> {
    let bom = raw.starts_with(&[0xef, 0xbb, 0xbf]);
    let text = std::str::from_utf8(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(raw)).ok()?;
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    if lines.first()?.trim() != "---" {
        return None;
    }
    let closing = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| line.trim() == "---")?
        .0;
    let body = lines[closing + 1..].join("");
    let mut managed = body.trim_start().starts_with(MARKER);
    let mut fields = BTreeMap::new();
    let mut keys = BTreeSet::new();
    let mut effort_line = None;
    for (index, line) in lines.iter().enumerate().take(closing).skip(1) {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.trim() == COMMENT {
            managed = true;
            continue;
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once(':')?;
        if !["name", "description", "model", "effort"].contains(&key)
            || !keys.insert(key.to_string())
        {
            return None;
        }
        fields.insert(key.to_string(), scalar(value)?);
        if key == "effort" {
            effort_line = Some(index);
        }
    }
    if !managed
        || fields.get("name").map_or(true, |v| v.trim().is_empty())
        || fields
            .get("description")
            .map_or(true, |v| v.trim().is_empty())
    {
        return None;
    }
    if fields.get("effort").map(String::as_str).unwrap_or("") == effort {
        return Some(raw.to_vec());
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if let Some(index) = effort_line {
        if effort.is_empty() {
            lines.remove(index);
        } else {
            lines[index] = format!("effort: {}{newline}", serde_json::to_string(effort).ok()?);
        }
    } else if !effort.is_empty() {
        lines.insert(
            closing,
            format!("effort: {}{newline}", serde_json::to_string(effort).ok()?),
        );
    }
    let mut result = if bom {
        vec![0xef, 0xbb, 0xbf]
    } else {
        Vec::new()
    };
    result.extend(lines.concat().as_bytes());
    Some(result)
}
pub fn plan(home: &Path, effort: &str) -> Result<Plan, String> {
    let root = home.join("agents");
    let mut result = Plan {
        edits: Vec::new(),
        changed: 0,
        skipped: 0,
    };
    match fs::symlink_metadata(&root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(result),
        Ok(meta) if !meta.is_dir() || meta.file_type().is_symlink() => {
            return Err("Claude agents 目录不是可修改的普通目录。".into())
        }
        Err(e) => return Err(format!("无法读取 agents 目录：{}", e.kind())),
        _ => {}
    }
    let mut paths = fs::read_dir(root)
        .map_err(|e| e.to_string())?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    paths.sort();
    for path in paths {
        if path
            .extension()
            .and_then(|v| v.to_str())
            .map_or(true, |v| !v.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 256 * 1024 {
            result.skipped += 1;
            continue;
        }
        let before = native_files::read(&path)?.ok_or("Agent 在读取时消失，请重试。")?;
        match rewrite(&before, effort) {
            Some(after) if after != before => {
                result.edits.push(Edit {
                    path,
                    before: Some(before),
                    after: Some(after),
                });
                result.changed += 1;
            }
            Some(_) => {}
            None => result.skipped += 1,
        }
    }
    Ok(result)
}
pub fn current_default(home: &Path) -> String {
    native_files::read(&home.join(DEFAULTS))
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| {
            value["effort"]
                .as_str()
                .map(|s| s.trim().to_ascii_lowercase())
        })
        .filter(|v| LEVELS.contains(&v.as_str()))
        .unwrap_or_default()
}
#[cfg(test)]
mod tests {
    use super::*;
    fn agent(effort: &str) -> String {
        format!("---\n{COMMENT}\nname: \"fixture\"\ndescription: \"fixture agent\"\nmodel: \"inherit\"\neffort: \"{effort}\"\n---\nUser prompt: preserve exactly.\n")
    }
    #[test]
    fn changes_only_effort_and_preserves_bom_crlf_prompt_and_comments() {
        let text = format!("\u{feff}{}", agent("high").replace('\n', "\r\n"));
        let changed = rewrite(text.as_bytes(), "max").unwrap();
        assert_eq!(
            changed,
            text.replace("effort: \"high\"", "effort: \"max\"")
                .as_bytes()
        );
        assert_eq!(rewrite(&changed, "max").unwrap(), changed);
    }
    #[test]
    fn clears_and_inserts_effort_without_rebuilding_yaml() {
        let text = agent("high");
        let cleared = rewrite(text.as_bytes(), "").unwrap();
        assert_eq!(
            String::from_utf8(cleared.clone()).unwrap(),
            text.replace("effort: \"high\"\n", "")
        );
        let added = rewrite(&cleared, "low").unwrap();
        assert_eq!(
            String::from_utf8(added).unwrap(),
            text.replace("effort: \"high\"", "effort: \"low\"")
        );
    }
    #[test]
    fn unmanaged_complex_and_duplicate_frontmatter_are_not_touched() {
        let text = agent("high");
        for bad in [
            text.replace(COMMENT, "# owned by user"),
            text.replace("model: \"inherit\"", "tools:\n  - Bash"),
            text.replace("model: \"inherit\"", "model: \"inherit\"\neffort: \"low\""),
            text.replace("model: \"inherit\"", "model: [a,b]"),
        ] {
            assert!(rewrite(bad.as_bytes(), "max").is_none());
        }
    }
    #[test]
    fn legacy_managed_marker_remains_supported() {
        let text = agent("high")
            .replace(COMMENT, "# older metadata")
            .replace("User prompt:", &format!("{MARKER}\nUser prompt:"));
        let changed = rewrite(text.as_bytes(), "max").unwrap();
        assert_eq!(
            changed,
            text.replace("effort: \"high\"", "effort: \"max\"")
                .as_bytes()
        );
    }
}
