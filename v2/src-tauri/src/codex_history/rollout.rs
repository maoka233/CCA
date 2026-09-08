//! Streaming session-header updates; body bytes and model/reasoning metadata are unchanged.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Component, Path, PathBuf},
};
const MAX_HEADER: usize = 1024 * 1024;
const MAX_EVENT_LINE: usize = 8 * 1024 * 1024;
fn io(error: std::io::Error) -> String {
    format!("会话文件操作失败：{}", error.kind())
}
fn path(home: &Path, text: &str) -> Result<Option<PathBuf>, String> {
    let requested = PathBuf::from(text);
    if !requested.is_absolute()
        || requested
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("会话路径不是受支持的绝对路径。".into());
    }
    let root = fs::canonicalize(home).map_err(io)?;
    let lexical = requested.strip_prefix(home).ok();
    if let Some(relative) = lexical {
        let mut part = home.to_path_buf();
        for c in relative.components() {
            part.push(c);
            match fs::symlink_metadata(&part) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err("会话路径包含链接，未修改。".into())
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io(e)),
                _ => {}
            }
        }
    }
    let target = match fs::canonicalize(&requested) {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    if !target.is_file()
        || !["sessions", "archived_sessions"]
            .iter()
            .filter_map(|name| fs::canonicalize(root.join(name)).ok())
            .any(|allowed| allowed.starts_with(&root) && target.starts_with(allowed))
    {
        return Err("会话文件不在 Codex 会话目录中，未修改。".into());
    }
    let relative = target
        .strip_prefix(&root)
        .map_err(|_| "会话路径越出 Codex 目录。")?;
    let mut part = root.clone();
    for c in relative.components() {
        part.push(c);
        if fs::symlink_metadata(&part)
            .map_err(io)?
            .file_type()
            .is_symlink()
        {
            return Err("会话路径包含链接，未修改。".into());
        }
    }
    Ok(Some(target))
}
fn header(reader: &mut BufReader<File>, thread: &str) -> Result<(Vec<u8>, Value), String> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take((MAX_HEADER + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(io)?;
    if bytes.len() > MAX_HEADER {
        return Err("会话首条元数据过大，未修改。".into());
    }
    let raw = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let value: Value =
        serde_json::from_slice(raw).map_err(|_| "会话首条记录不是有效 JSON，未修改。")?;
    if value["type"] != "session_meta" || value["payload"]["id"].as_str() != Some(thread) {
        return Err("会话元数据身份与数据库不一致，未修改。".into());
    }
    Ok((bytes, value))
}
fn scan_user_event(mut reader: impl BufRead) -> Result<bool, String> {
    loop {
        let mut line = Vec::new();
        let mut oversized = false;
        let mut read_any = false;
        loop {
            let buffer = reader.fill_buf().map_err(io)?;
            if buffer.is_empty() {
                break;
            }
            read_any = true;
            let end = buffer
                .iter()
                .position(|b| *b == b'\n')
                .map(|n| n + 1)
                .unwrap_or(buffer.len());
            let complete = buffer[end - 1] == b'\n';
            if !oversized {
                if line.len() + end <= MAX_EVENT_LINE {
                    line.extend_from_slice(&buffer[..end]);
                } else {
                    oversized = true;
                    line.clear();
                }
            }
            reader.consume(end);
            if complete {
                break;
            }
        }
        if !read_any {
            return Ok(false);
        }
        if !oversized {
            if let Ok(value) = serde_json::from_slice::<Value>(&line) {
                let p = &value["payload"];
                if p["type"] == "user_message"
                    || (value["type"] == "response_item" && p["role"] == "user")
                {
                    return Ok(true);
                }
            }
        }
    }
}
pub(super) struct Observation {
    pub path: Option<PathBuf>,
    pub has_user_event: bool,
}
pub(super) fn inspect(
    home: &Path,
    text: &str,
    id: &str,
    known_user: bool,
) -> Result<Observation, String> {
    if text.trim().is_empty() {
        return Ok(Observation {
            path: None,
            has_user_event: known_user,
        });
    }
    let Some(path) = path(home, text)? else {
        return Ok(Observation {
            path: None,
            has_user_event: known_user,
        });
    };
    let mut reader = BufReader::new(File::open(&path).map_err(io)?);
    header(&mut reader, id)?;
    let has_user_event = known_user || scan_user_event(reader)?;
    Ok(Observation {
        path: Some(path),
        has_user_event,
    })
}
fn same(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    before.len() == after.len() && before.modified().ok() == after.modified().ok()
}
fn key(path: &Path) -> String {
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}
pub(super) struct Change {
    pub source: PathBuf,
    pub backup: PathBuf,
    pub changed: bool,
}
pub(super) fn update(
    path: &Path,
    id: &str,
    provider: &str,
    backup_root: &Path,
) -> Result<Change, String> {
    let before = fs::metadata(path).map_err(io)?;
    let mut reader = BufReader::new(File::open(path).map_err(io)?);
    let (old, mut value) = header(&mut reader, id)?;
    let current = value["payload"]["model_provider"]
        .as_str()
        .unwrap_or("openai")
        .trim();
    if (if current.is_empty() {
        "openai"
    } else {
        current
    }) == provider
    {
        return Ok(Change {
            source: path.into(),
            backup: PathBuf::new(),
            changed: false,
        });
    }
    value["payload"]["model_provider"] = Value::String(provider.into());
    let backup = backup_root
        .join("rollouts")
        .join(format!("{}.jsonl", key(path)));
    fs::create_dir_all(backup.parent().unwrap()).map_err(io)?;
    if !backup.exists() {
        if fs::hard_link(path, &backup).is_err() {
            fs::copy(path, &backup).map_err(io)?;
        }
    }
    let tmp = path.with_file_name(format!(".cca-history-{}.tmp", uuid::Uuid::new_v4()));
    let result: Result<(), String> = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut writer = BufWriter::new(options.open(&tmp).map_err(io)?);
        if old.starts_with(&[0xef, 0xbb, 0xbf]) {
            writer.write_all(&[0xef, 0xbb, 0xbf]).map_err(io)?;
        }
        serde_json::to_writer(&mut writer, &value).map_err(|_| "无法编码会话元数据。")?;
        if old.ends_with(b"\r\n") {
            writer.write_all(b"\r\n").map_err(io)?;
        } else if old.ends_with(b"\n") {
            writer.write_all(b"\n").map_err(io)?;
        }
        std::io::copy(&mut reader, &mut writer).map_err(io)?;
        writer.flush().map_err(io)?;
        writer.get_ref().sync_all().map_err(io)?;
        drop(writer);
        drop(reader);
        if !same(&before, &fs::metadata(path).map_err(io)?) {
            return Err("会话文件在修复期间发生变化，未覆盖。".into());
        }
        fs::rename(&tmp, path).map_err(io)?;
        Ok(())
    })();
    let _ = fs::remove_file(&tmp);
    result?;
    Ok(Change {
        source: path.into(),
        backup,
        changed: true,
    })
}
pub(super) fn restore(change: &Change) -> Result<(), String> {
    if !change.changed {
        return Ok(());
    }
    let tmp = change
        .source
        .with_file_name(format!(".cca-restore-{}.tmp", uuid::Uuid::new_v4()));
    let result: Result<(), String> = (|| {
        if fs::hard_link(&change.backup, &tmp).is_err() {
            fs::copy(&change.backup, &tmp).map_err(io)?;
        }
        fs::rename(&tmp, &change.source).map_err(io)
    })();
    let _ = fs::remove_file(tmp);
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_test_support::TestPlatform;
    use serde_json::json;
    fn bytes(id: &str) -> Vec<u8> {
        format!("{}\r\n{}\r\n",json!({"type":"session_meta","payload":{"id":id,"model_provider":"old","model":"keep-model","reasoning_effort":"xhigh"}}),json!({"type":"response_item","payload":{"role":"user","content":"synthetic message"}})).into_bytes()
    }
    #[test]
    fn provider_update_keeps_body_crlf_and_model_then_can_restore_original() {
        let p = TestPlatform::new();
        let raw = bytes("id");
        let path = p.write("sessions/rollout.jsonl", &raw);
        let observed = inspect(&p.root, path.to_str().unwrap(), "id", false).unwrap();
        assert!(observed.has_user_event);
        let change = update(&path, "id", "new", &p.root.join("backups")).unwrap();
        let saved = fs::read(&path).unwrap();
        let first_end = raw.iter().position(|b| *b == b'\n').unwrap();
        let new_end = saved.iter().position(|b| *b == b'\n').unwrap();
        assert_eq!(&raw[first_end + 1..], &saved[new_end + 1..]);
        let value: Value = serde_json::from_slice(&saved[..new_end]).unwrap();
        assert_eq!(value["payload"]["model"], "keep-model");
        assert_eq!(value["payload"]["reasoning_effort"], "xhigh");
        assert!(change.changed);
        restore(&change).unwrap();
        assert_eq!(fs::read(path).unwrap(), raw);
    }
    #[test]
    fn wrong_identity_and_external_files_are_rejected() {
        let p = TestPlatform::new();
        let file = p.write("sessions/rollout.jsonl", &bytes("real"));
        assert!(inspect(&p.root, file.to_str().unwrap(), "wrong", false).is_err());
        let outside = p.write("not-sessions.jsonl", &bytes("real"));
        assert!(inspect(&p.root, outside.to_str().unwrap(), "real", false).is_err());
    }
    #[test]
    fn missing_body_is_reported_and_never_invented() {
        let p = TestPlatform::new();
        let path = p.root.join("sessions/missing.jsonl");
        let result = inspect(&p.root, path.to_str().unwrap(), "id", true).unwrap();
        assert!(result.path.is_none());
        assert!(result.has_user_event);
        assert!(!path.exists());
    }
    #[test]
    fn huge_event_line_is_skipped_without_losing_following_user_event() {
        let mut bytes = vec![b'x'; MAX_EVENT_LINE + 1];
        bytes.extend(b"\n{\"payload\":{\"type\":\"user_message\"}}\n");
        assert!(scan_user_event(std::io::Cursor::new(bytes)).unwrap());
    }
    #[test]
    fn files_larger_than_old_64mb_limit_are_streamed_with_body_preserved() {
        let p = TestPlatform::new();
        let path = p.write("sessions/large.jsonl", &bytes("large"));
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        let block = vec![b' '; 1024 * 1024];
        for _ in 0..65 {
            file.write_all(&block).unwrap();
        }
        file.write_all(b"\n").unwrap();
        drop(file);
        let size = fs::metadata(&path).unwrap().len();
        let change = update(&path, "large", "new", &p.root.join("backups")).unwrap();
        assert!(change.changed);
        assert_eq!(fs::metadata(&path).unwrap().len(), size);
        let mut before = BufReader::new(File::open(&change.backup).unwrap());
        let mut after = BufReader::new(File::open(&path).unwrap());
        let mut line = Vec::new();
        before.read_until(b'\n', &mut line).unwrap();
        line.clear();
        after.read_until(b'\n', &mut line).unwrap();
        let mut a = Sha256::new();
        let mut b = Sha256::new();
        std::io::copy(&mut before, &mut a).unwrap();
        std::io::copy(&mut after, &mut b).unwrap();
        assert_eq!(a.finalize(), b.finalize());
    }
}
