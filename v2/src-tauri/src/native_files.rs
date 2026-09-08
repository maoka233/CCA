//! Small, exception-safe updates for native configuration operations.
//! Expected bytes prevent overwriting changes made while a dialog/operation was preparing.
use crate::core::repository::atomic_write;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct Edit {
    pub path: PathBuf,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}
pub fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() => {
            return Err(format!("不是可修改的普通文件：{}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("无法检查配置文件：{}", error.kind())),
        _ => {}
    }
    fs::read(path)
        .map(Some)
        .map_err(|error| format!("无法读取配置文件：{}", error.kind()))
}
fn write(path: &Path, value: Option<&[u8]>) -> Result<(), String> {
    if let Some(bytes) = value {
        atomic_write(path, bytes).map_err(|e| format!("无法保存配置：{}", e.kind()))
    } else {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("无法清除配置：{}", e.kind())),
        }
    }
}
pub fn commit(edits: &[Edit]) -> Result<(), String> {
    commit_using(edits, write)
}
fn commit_using(
    edits: &[Edit],
    mut writer: impl FnMut(&Path, Option<&[u8]>) -> Result<(), String>,
) -> Result<(), String> {
    for edit in edits {
        if read(&edit.path)? != edit.before {
            return Err(format!(
                "配置已被其他操作修改，未覆盖：{}",
                edit.path.display()
            ));
        }
    }
    let mut applied: Vec<&Edit> = Vec::new();
    for edit in edits {
        if edit.before == edit.after {
            continue;
        }
        applied.push(edit);
        if let Err(error) = writer(&edit.path, edit.after.as_deref()) {
            let mut failed = Vec::new();
            for old in applied.iter().rev() {
                if writer(&old.path, old.before.as_deref()).is_err() {
                    failed.push(old.path.display().to_string());
                }
            }
            return Err(if failed.is_empty() {
                format!("{error}；此前修改已回滚。")
            } else {
                format!("{error}；以下文件回滚未完成：{}", failed.join(", "))
            });
        }
    }
    Ok(())
}
pub fn json(bytes: Option<&[u8]>) -> Result<serde_json::Value, String> {
    match bytes {
        None => Ok(serde_json::json!({})),
        Some(bytes) => {
            let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
            let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| {
                format!(
                    "配置 JSON 无效（第 {} 行、第 {} 列），未覆盖。",
                    e.line(),
                    e.column()
                )
            })?;
            if !value.is_object() {
                return Err("配置 JSON 必须是对象，未覆盖。".into());
            }
            Ok(value)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_test_support::TestPlatform;
    #[test]
    fn optional_edits_write_and_delete_without_touching_other_files() {
        let p = TestPlatform::new();
        let a = p.write("a", b"old");
        let b = p.write("b", b"remove");
        let keep = p.write("keep", b"unchanged");
        commit(&[
            Edit {
                path: a.clone(),
                before: Some(b"old".to_vec()),
                after: Some(b"new".to_vec()),
            },
            Edit {
                path: b.clone(),
                before: Some(b"remove".to_vec()),
                after: None,
            },
        ])
        .unwrap();
        assert_eq!(fs::read(a).unwrap(), b"new");
        assert!(!b.exists());
        assert_eq!(fs::read(keep).unwrap(), b"unchanged");
    }
    #[test]
    fn changed_source_aborts_before_any_other_update() {
        let p = TestPlatform::new();
        let a = p.write("a", b"old");
        let b = p.write("b", b"external-change");
        assert!(commit(&[
            Edit {
                path: a.clone(),
                before: Some(b"old".to_vec()),
                after: None
            },
            Edit {
                path: b,
                before: Some(b"expected".to_vec()),
                after: None
            }
        ])
        .is_err());
        assert_eq!(fs::read(a).unwrap(), b"old");
    }
    #[test]
    fn write_failure_rolls_back_preceding_deletion() {
        let p = TestPlatform::new();
        let a = p.write("a", b"restore-me");
        let b = p.write("b", b"old");
        let mut attempts = 0;
        let result = commit_using(
            &[
                Edit {
                    path: a.clone(),
                    before: Some(b"restore-me".to_vec()),
                    after: None,
                },
                Edit {
                    path: b.clone(),
                    before: Some(b"old".to_vec()),
                    after: Some(b"new".to_vec()),
                },
            ],
            |path, value| {
                attempts += 1;
                if attempts == 2 {
                    return Err("injected write failure".into());
                }
                write(path, value)
            },
        );
        assert!(result.unwrap_err().contains("回滚"));
        assert_eq!(attempts, 4);
        assert_eq!(fs::read(a).unwrap(), b"restore-me");
        assert_eq!(fs::read(b).unwrap(), b"old");
    }
    #[test]
    fn invalid_json_errors_do_not_echo_values() {
        let error = json(Some(b"{\"secret\": must-not-echo-this}")).unwrap_err();
        assert!(!error.contains("must-not-echo"));
        assert!(json(Some(b"[]")).is_err());
    }
}
