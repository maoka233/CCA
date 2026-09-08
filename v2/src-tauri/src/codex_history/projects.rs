//! Add missing project assignments without replacing user-chosen/projectless assignments.
use super::Thread;
use serde_json::{json, Value};
const ROOTS: &str = "electron-saved-workspace-roots";
const ORDER: &str = "project-order";
const ASSIGNMENTS: &str = "thread-project-assignments";
fn path_text(value: &str, windows: bool) -> String {
    let text = value.trim();
    if text.is_empty() || text == "~" {
        return String::new();
    }
    if !windows {
        return if text == "/" {
            "/".into()
        } else {
            text.trim_end_matches('/').into()
        };
    }
    let text = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(text).to_owned()
    };
    let mut text = text.replace('/', r"\");
    if text.as_bytes().get(1) == Some(&b':') && text.as_bytes().get(2) == Some(&b'\\') {
        text.replace_range(..1, &text[..1].to_ascii_uppercase());
    }
    while text.len() > 3 && text.ends_with(['\\', '/']) {
        text.pop();
    }
    text
}
fn key(value: &str, windows: bool) -> String {
    let text = path_text(value, windows);
    if !windows {
        return text;
    }
    let text = text.replace('\\', "/").to_ascii_lowercase();
    for prefix in ["//wsl$/", "//wsl.localhost/"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return rest
                .split_once('/')
                .map(|(_, inner)| format!("/{inner}"))
                .unwrap_or_else(|| "/".into());
        }
    }
    let drive = text.trim_start_matches('/');
    if drive
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && drive.as_bytes().get(1) == Some(&b':')
    {
        let rest = drive[2..].trim_start_matches('/');
        return if rest.is_empty() {
            format!("/mnt/{}", &drive[..1])
        } else {
            format!("/mnt/{}/{rest}", &drive[..1])
        };
    }
    let trimmed = text.trim_end_matches('/');
    if trimmed.is_empty() {
        text
    } else {
        trimmed.into()
    }
}
fn roots(value: Option<&Value>, windows: bool) -> Vec<String> {
    value
        .and_then(|v| {
            v.as_array()
                .or_else(|| v.get("roots").and_then(Value::as_array))
        })
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(|s| path_text(s, windows))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}
fn set_roots(state: &mut Value, name: &str, rows: &[String]) {
    if state.get(name).is_some_and(Value::is_object) {
        state[name]["roots"] = json!(rows);
    } else {
        state[name] = json!(rows);
    }
}
fn merge(rows: &mut Vec<String>, addition: &str, windows: bool) -> bool {
    let wanted = key(addition, windows);
    if wanted.is_empty() || rows.iter().any(|v| key(v, windows) == wanted) {
        return false;
    }
    rows.push(addition.into());
    true
}
pub(super) fn plan(
    mut state: Value,
    rows: &[Thread],
    provider: &str,
    windows: bool,
) -> Result<(Value, usize, usize), String> {
    if !state.is_object() {
        return Err("项目索引不是 JSON 对象，原文件未覆盖。".into());
    }
    let mut saved = roots(state.get(ROOTS), windows);
    let mut order = roots(state.get(ORDER), windows);
    let mut assignments = state
        .get(ASSIGNMENTS)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let projectless = state
        .get("projectless-thread-ids")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut added = 0;
    let mut roots_added = 0;
    for row in rows {
        if row.archived
            || row.provider != provider
            || !row.has_user_event
            || row.id.is_empty()
            || assignments.contains_key(&row.id)
            || projectless.iter().any(|v| v.as_str() == Some(&row.id))
        {
            continue;
        }
        let cwd = path_text(&row.cwd, windows);
        if cwd.is_empty() {
            continue;
        }
        let cwd_key = key(&cwd, windows);
        let root = saved
            .iter()
            .filter(|root| {
                let k = key(root, windows);
                !k.is_empty()
                    && (cwd_key == k
                        || cwd_key.starts_with(&(k.trim_end_matches('/').to_owned() + "/")))
            })
            .max_by_key(|root| key(root, windows).len())
            .cloned()
            .unwrap_or_else(|| cwd.clone());
        if merge(&mut saved, &root, windows) {
            roots_added += 1;
        }
        merge(&mut order, &root, windows);
        assignments.insert(row.id.clone(),json!({"projectKind":"local","projectId":root,"path":root,"pendingCoreUpdate":cwd_key!=key(&root,windows)}));
        added += 1;
    }
    if added > 0 || roots_added > 0 {
        set_roots(&mut state, ROOTS, &saved);
        set_roots(&mut state, ORDER, &order);
        state[ASSIGNMENTS] = Value::Object(assignments);
    }
    Ok((state, added, roots_added))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn row(id: &str, cwd: &str) -> Thread {
        Thread {
            id: id.into(),
            cwd: cwd.into(),
            provider: "openai".into(),
            archived: false,
            has_user_event: true,
            rollout: String::new(),
        }
    }
    #[test]
    fn longest_root_is_used_and_existing_assignments_projectless_and_archived_are_preserved() {
        let state = json!({ROOTS:{"roots":["D:\\work","D:\\work\\nested"],"keep":"yes"},ASSIGNMENTS:{"assigned":{"custom":"untouched"}},"projectless-thread-ids":["projectless"],"other":true});
        let mut archived = row("archived", "D:\\new");
        archived.archived = true;
        let rows = vec![
            row("child", "d:/work/nested/src"),
            row("assigned", "D:/work"),
            row("projectless", "D:/work"),
            archived,
        ];
        let (out, count, roots) = plan(state.clone(), &rows, "openai", true).unwrap();
        assert_eq!((count, roots), (1, 0));
        assert_eq!(out[ASSIGNMENTS]["child"]["projectId"], r"D:\work\nested");
        assert_eq!(out[ASSIGNMENTS]["assigned"], state[ASSIGNMENTS]["assigned"]);
        assert_eq!(out[ROOTS]["keep"], "yes");
        assert_eq!(out["other"], true);
        assert!(out[ASSIGNMENTS].get("archived").is_none());
    }
    #[test]
    fn mac_paths_keep_case_and_slashes() {
        let state = json!({ROOTS:["/Users/Test/Work"]});
        let (out, count, roots) = plan(
            state,
            &[
                row("one", "/Users/Test/Work/src"),
                row("two", "/Users/Test/work"),
            ],
            "openai",
            false,
        )
        .unwrap();
        assert_eq!((count, roots), (2, 1));
        assert_eq!(out[ASSIGNMENTS]["one"]["path"], "/Users/Test/Work");
        assert_eq!(out[ASSIGNMENTS]["two"]["path"], "/Users/Test/work");
    }
    #[test]
    fn windows_wsl_and_extended_drive_paths_match_v1_keys() {
        assert_eq!(key(r"\\?\D:\work\", true), "/mnt/d/work");
        assert_eq!(key(r"\\wsl.localhost\Ubuntu\home\user", true), "/home/user");
        assert_eq!(key(r"\\?\UNC\wsl$\Ubuntu\home\user", true), "/home/user");
    }
    #[test]
    fn missing_index_is_created_once_and_other_provider_rows_stay_hidden() {
        let mut other = row("other", "D:\\other");
        other.provider = "different".into();
        let rows = vec![row("new", "D:\\new"), other];
        let (out, count, roots) = plan(json!({}), &rows, "openai", true).unwrap();
        assert_eq!((count, roots), (1, 1));
        let (again, count, roots) = plan(out.clone(), &rows, "openai", true).unwrap();
        assert_eq!(again, out);
        assert_eq!((count, roots), (0, 0));
    }
}
