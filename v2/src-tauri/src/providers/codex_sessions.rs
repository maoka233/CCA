use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::core::repository::atomic_write;

const MAX_NATIVE_ROLLOUT_REPAIR_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CodexSessionSummary {
    pub sessions_dir_exists: bool,
    pub archived_sessions_dir_exists: bool,
    pub session_index_exists: bool,
    pub state_db_count: usize,
    pub thread_rows: Option<usize>,
    pub thread_identity_sha256: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRecord {
    pub id: String,
    pub rollout_path: String,
    pub model_provider: String,
    pub model: String,
    pub cwd: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolloutMetadata {
    pub thread_id: String,
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub model_provider: String,
    pub multi_agent_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRepairReport {
    pub thread_id: String,
    pub rollout_path: String,
    pub previous_provider: String,
    pub requested_provider: String,
    pub changed: bool,
    pub backup_path: Option<String>,
    pub source_sha256: String,
    pub result_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRestoreReport {
    pub thread_id: String,
    pub rollout_path: String,
    pub restored: bool,
    pub restored_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewlineRepairGroup {
    pub start_line: usize,
    pub end_line: usize,
    pub physical_lines: usize,
    pub record_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewlineRepairPlan {
    pub status: String,
    pub thread_id: String,
    pub rollout_path: String,
    pub original_sha256: Option<String>,
    pub replacement_sha256: Option<String>,
    pub invalid_physical_lines: usize,
    pub recovered_records: usize,
    pub groups: Vec<NewlineRepairGroup>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewlineRepairApplyReport {
    pub thread_id: String,
    pub rollout_path: String,
    pub changed: bool,
    pub backup_path: Option<String>,
    pub source_sha256: String,
    pub result_sha256: String,
    pub recovered_records: usize,
}

pub fn summarize(codex_home: &Path) -> CodexSessionSummary {
    let dbs = state_db_paths(codex_home);
    let mut summary = CodexSessionSummary {
        sessions_dir_exists: codex_home.join("sessions").is_dir(),
        archived_sessions_dir_exists: codex_home.join("archived_sessions").is_dir(),
        session_index_exists: codex_home.join("session_index.jsonl").is_file(),
        state_db_count: dbs.len(),
        ..Default::default()
    };

    match thread_records_from_dbs(&dbs) {
        Ok(mut records) => {
            records.sort_by(|left, right| left.id.cmp(&right.id));
            let rows = records.iter().map(thread_identity_row).collect::<Vec<_>>();
            summary.thread_rows = Some(rows.len());
            summary.thread_identity_sha256 = Some(hex_sha256(rows.join("\n").as_bytes()));
        }
        Err(error) => summary.error = Some(error),
    }
    summary
}

pub fn list_threads(codex_home: &Path) -> Result<Vec<ThreadRecord>, String> {
    let dbs = state_db_paths(codex_home);
    let mut records = thread_records_from_dbs(&dbs)?;
    records.sort_by(|left, right| left.id.cmp(&right.id));
    records.dedup_by(|left, right| left.id == right.id && left.rollout_path == right.rollout_path);
    Ok(records)
}

pub fn inspect_rollout(codex_home: &Path, thread_id: &str) -> Result<RolloutMetadata, String> {
    let record = find_thread(codex_home, thread_id)?;
    let path = authoritative_rollout_path(codex_home, &record.rollout_path, thread_id)?;
    let bytes = fs::read(&path).map_err(|error| error.to_string())?;
    let first = first_jsonl_object(&bytes)?;
    let payload = session_meta_payload(&first, thread_id)?;
    Ok(RolloutMetadata {
        thread_id: thread_id.into(),
        path: path.display().to_string(),
        size: bytes.len() as u64,
        sha256: hex_sha256(&bytes),
        model_provider: normalized_provider(payload.get("model_provider")),
        multi_agent_version: payload
            .get("multi_agent_version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned(),
    })
}

pub fn repair_rollout_provider(
    codex_home: &Path,
    backup_root: &Path,
    thread_id: &str,
    requested_provider: &str,
) -> Result<ProviderRepairReport, String> {
    let provider = normalized_provider(Some(&Value::String(requested_provider.to_owned())));
    let record = find_thread(codex_home, thread_id)?;
    let path = authoritative_rollout_path(codex_home, &record.rollout_path, thread_id)?;
    let metadata = fs::metadata(&path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_NATIVE_ROLLOUT_REPAIR_BYTES {
        return Err(format!(
            "rollout is {} bytes; native V2 repair is currently limited to {} bytes, so this session stays on the V1 migration path",
            metadata.len(), MAX_NATIVE_ROLLOUT_REPAIR_BYTES
        ));
    }

    let before = fs::read(&path).map_err(|error| error.to_string())?;
    let source_sha256 = hex_sha256(&before);
    let first_line_end = before
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|index| index + 1)
        .unwrap_or(before.len());
    let first = first_jsonl_object(&before)?;
    let payload = session_meta_payload(&first, thread_id)?;
    let previous_provider = normalized_provider(payload.get("model_provider"));
    if previous_provider == provider {
        return Ok(ProviderRepairReport {
            thread_id: thread_id.into(),
            rollout_path: path.display().to_string(),
            previous_provider,
            requested_provider: provider,
            changed: false,
            backup_path: None,
            source_sha256: source_sha256.clone(),
            result_sha256: source_sha256,
        });
    }

    let mut updated = first;
    let updated_payload = updated
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "session_meta payload is not an object".to_string())?;
    updated_payload.insert("model_provider".into(), Value::String(provider.clone()));
    let mut replacement = serde_json::to_vec(&updated).map_err(|error| error.to_string())?;
    replacement.push(b'\n');
    replacement.extend_from_slice(&before[first_line_end..]);

    // Prove the replacement still belongs to the same session before touching disk.
    let check = first_jsonl_object(&replacement)?;
    let _ = session_meta_payload(&check, thread_id)?;

    let plan_id = Uuid::new_v4();
    let backup_dir = backup_root.join(format!("session-repair-{plan_id}"));
    fs::create_dir_all(&backup_dir).map_err(|error| error.to_string())?;
    let backup_path = backup_dir.join(
        path.file_name()
            .ok_or_else(|| "rollout path has no filename".to_string())?,
    );
    fs::write(&backup_path, &before).map_err(|error| error.to_string())?;
    let backup_bytes = fs::read(&backup_path).map_err(|error| error.to_string())?;
    if hex_sha256(&backup_bytes) != source_sha256 {
        let _ = fs::remove_dir_all(&backup_dir);
        return Err("rollout backup hash verification failed".into());
    }

    if let Err(error) = atomic_write(&path, &replacement) {
        let _ = fs::remove_dir_all(&backup_dir);
        return Err(error.to_string());
    }

    let result = fs::read(&path).map_err(|error| error.to_string())?;
    let result_sha256 = hex_sha256(&result);
    let verified = first_jsonl_object(&result)
        .and_then(|value| {
            session_meta_payload(&value, thread_id)
                .map(|payload| normalized_provider(payload.get("model_provider")))
        })
        .is_ok_and(|observed| observed == provider);
    if !verified {
        let rollback = atomic_write(&path, &before).map_err(|error| error.to_string());
        return match rollback {
            Ok(()) => Err("rollout provider postcondition failed; original bytes restored".into()),
            Err(rollback_error) => Err(format!(
                "rollout provider postcondition failed and rollback failed: {rollback_error}; verified backup remains at {}",
                backup_path.display()
            )),
        };
    }

    Ok(ProviderRepairReport {
        thread_id: thread_id.into(),
        rollout_path: path.display().to_string(),
        previous_provider,
        requested_provider: provider,
        changed: true,
        backup_path: Some(backup_path.display().to_string()),
        source_sha256,
        result_sha256,
    })
}

pub fn restore_provider_repair(
    codex_home: &Path,
    backup_root: &Path,
    thread_id: &str,
    backup_path: &Path,
    expected_source_sha256: &str,
    expected_current_sha256: &str,
) -> Result<ProviderRestoreReport, String> {
    if expected_source_sha256.len() != 64 || expected_current_sha256.len() != 64 {
        return Err("restore requires canonical SHA-256 digests".into());
    }
    let record = find_thread(codex_home, thread_id)?;
    let rollout = authoritative_rollout_path(codex_home, &record.rollout_path, thread_id)?;
    let backup_root = canonical_existing_dir(backup_root, "session repair backup root")?;
    let backup = fs::canonicalize(backup_path).map_err(|error| error.to_string())?;
    if !backup.starts_with(&backup_root) || !backup.is_file() {
        return Err("backup path is not an authoritative CCA V2 session-repair backup".into());
    }
    reject_symlink_components(&backup_root, &backup)?;

    let current = fs::read(&rollout).map_err(|error| error.to_string())?;
    let current_sha256 = hex_sha256(&current);
    if current_sha256 != expected_current_sha256 {
        return Err(format!(
            "rollout changed after repair (current {current_sha256}); refusing to overwrite newer conversation data"
        ));
    }
    let backup_bytes = fs::read(&backup).map_err(|error| error.to_string())?;
    let backup_sha256 = hex_sha256(&backup_bytes);
    if backup_sha256 != expected_source_sha256 {
        return Err("backup SHA-256 no longer matches the original repair source".into());
    }
    let first = first_jsonl_object(&backup_bytes)?;
    let _ = session_meta_payload(&first, thread_id)?;

    atomic_write(&rollout, &backup_bytes).map_err(|error| error.to_string())?;
    let restored = fs::read(&rollout).map_err(|error| error.to_string())?;
    let restored_sha256 = hex_sha256(&restored);
    if restored_sha256 != expected_source_sha256 {
        return Err(format!(
            "restore postcondition failed; expected {expected_source_sha256}, observed {restored_sha256}"
        ));
    }
    Ok(ProviderRestoreReport {
        thread_id: thread_id.into(),
        rollout_path: rollout.display().to_string(),
        restored: true,
        restored_sha256,
    })
}

fn find_thread(codex_home: &Path, thread_id: &str) -> Result<ThreadRecord, String> {
    if thread_id.trim().is_empty() {
        return Err("thread_id must not be empty".into());
    }
    let matches = list_threads(codex_home)?
        .into_iter()
        .filter(|record| record.id == thread_id)
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [record] => Ok(record.clone()),
        [] => Err(format!("Codex thread not found: {thread_id}")),
        _ => Err(format!(
            "Codex thread {thread_id} appears in multiple authoritative state databases; refusing repair"
        )),
    }
}

fn authoritative_rollout_path(
    codex_home: &Path,
    path_text: &str,
    thread_id: &str,
) -> Result<PathBuf, String> {
    let home = canonical_existing_dir(codex_home, "Codex home")?;
    let requested = PathBuf::from(path_text);
    if !requested.is_absolute() {
        return Err(format!("rollout path is not absolute: {path_text}"));
    }
    reject_parent_components(&requested)?;
    let target = fs::canonicalize(&requested).map_err(|error| error.to_string())?;
    if !target.is_file() {
        return Err(format!(
            "rollout path is not a regular file: {}",
            target.display()
        ));
    }
    let sessions = home.join("sessions");
    let archived = home.join("archived_sessions");
    let in_allowed_root = [sessions, archived]
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .any(|root| target.starts_with(root));
    if !in_allowed_root {
        return Err(format!(
            "rollout path is outside Codex sessions/archived_sessions: {}",
            target.display()
        ));
    }
    reject_symlink_components(&home, &target)?;
    let bytes = fs::read(&target).map_err(|error| error.to_string())?;
    let first = first_jsonl_object(&bytes)?;
    let _ = session_meta_payload(&first, thread_id)?;
    Ok(target)
}

fn canonical_existing_dir(path: &Path, label: &str) -> Result<PathBuf, String> {
    let canonical = fs::canonicalize(path).map_err(|error| format!("{label}: {error}"))?;
    if !canonical.is_dir() {
        return Err(format!(
            "{label} is not a directory: {}",
            canonical.display()
        ));
    }
    Ok(canonical)
}

fn reject_parent_components(path: &Path) -> Result<(), String> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!(
            "path contains a parent-directory component: {}",
            path.display()
        ));
    }
    Ok(())
}

fn reject_symlink_components(root: &Path, target: &Path) -> Result<(), String> {
    let relative = target
        .strip_prefix(root)
        .map_err(|_| "rollout is outside Codex home".to_string())?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        let metadata = fs::symlink_metadata(&current).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "rollout path uses a symlink: {}",
                current.display()
            ));
        }
    }
    Ok(())
}

fn first_jsonl_object(bytes: &[u8]) -> Result<Value, String> {
    if bytes.is_empty() {
        return Err("rollout is empty".into());
    }
    if bytes.contains(&b'\r') {
        return Err("rollout uses unsupported CR/CRLF line endings".into());
    }
    let end = bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .unwrap_or(bytes.len());
    let value: Value = serde_json::from_slice(&bytes[..end]).map_err(|error| error.to_string())?;
    if !value.is_object() {
        return Err("first rollout JSONL record is not an object".into());
    }
    Ok(value)
}

fn session_meta_payload<'a>(
    first: &'a Value,
    thread_id: &str,
) -> Result<&'a serde_json::Map<String, Value>, String> {
    if first.get("type").and_then(Value::as_str) != Some("session_meta") {
        return Err("first rollout record is not session_meta".into());
    }
    let payload = first
        .get("payload")
        .and_then(Value::as_object)
        .ok_or_else(|| "session_meta payload is not an object".to_string())?;
    let observed = payload
        .get("id")
        .or_else(|| payload.get("session_id"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if observed != thread_id {
        return Err(format!(
            "rollout session_meta belongs to {observed:?}, not requested thread {thread_id:?}"
        ));
    }
    Ok(payload)
}

fn normalized_provider(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("openai")
        .to_owned()
}

pub fn plan_rollout_newline_repair(
    codex_home: &Path,
    thread_id: &str,
) -> Result<NewlineRepairPlan, String> {
    let record = find_thread(codex_home, thread_id)?;
    let path = authoritative_rollout_path(codex_home, &record.rollout_path, thread_id)?;
    let bytes = fs::read(&path).map_err(|error| error.to_string())?;
    Ok(build_newline_repair_plan(&path, thread_id, &bytes).0)
}

pub fn apply_rollout_newline_repair(
    codex_home: &Path,
    backup_root: &Path,
    thread_id: &str,
) -> Result<NewlineRepairApplyReport, String> {
    let record = find_thread(codex_home, thread_id)?;
    let path = authoritative_rollout_path(codex_home, &record.rollout_path, thread_id)?;
    let metadata = fs::metadata(&path).map_err(|error| error.to_string())?;
    if metadata.len() > MAX_NATIVE_ROLLOUT_REPAIR_BYTES {
        return Err(format!(
            "rollout is {} bytes; native V2 repair is currently limited to {} bytes, so this session stays on the V1 migration path",
            metadata.len(), MAX_NATIVE_ROLLOUT_REPAIR_BYTES
        ));
    }
    let before = fs::read(&path).map_err(|error| error.to_string())?;
    let (plan, replacement) = build_newline_repair_plan(&path, thread_id, &before);
    if plan.status == "clean" {
        let hash = hex_sha256(&before);
        return Ok(NewlineRepairApplyReport {
            thread_id: thread_id.into(),
            rollout_path: path.display().to_string(),
            changed: false,
            backup_path: None,
            source_sha256: hash.clone(),
            result_sha256: hash,
            recovered_records: 0,
        });
    }
    if plan.status != "repairable" {
        return Err(format!(
            "rollout repair is unsafe: {}",
            plan.errors.join("; ")
        ));
    }
    let replacement =
        replacement.ok_or_else(|| "repairable plan has no replacement bytes".to_string())?;
    let source_sha256 = plan
        .original_sha256
        .clone()
        .ok_or_else(|| "repair plan has no source hash".to_string())?;
    let expected_result_sha256 = plan
        .replacement_sha256
        .clone()
        .ok_or_else(|| "repair plan has no replacement hash".to_string())?;

    let plan_id = Uuid::new_v4();
    let backup_dir = backup_root.join(format!("session-repair-{plan_id}"));
    fs::create_dir_all(&backup_dir).map_err(|error| error.to_string())?;
    let backup_path = backup_dir.join(
        path.file_name()
            .ok_or_else(|| "rollout path has no filename".to_string())?,
    );
    fs::write(&backup_path, &before).map_err(|error| error.to_string())?;
    let backup_bytes = fs::read(&backup_path).map_err(|error| error.to_string())?;
    if hex_sha256(&backup_bytes) != source_sha256 {
        let _ = fs::remove_dir_all(&backup_dir);
        return Err("rollout backup hash verification failed".into());
    }

    if let Err(error) = atomic_write(&path, &replacement) {
        let _ = fs::remove_dir_all(&backup_dir);
        return Err(error.to_string());
    }
    let result = fs::read(&path).map_err(|error| error.to_string())?;
    let result_sha256 = hex_sha256(&result);
    let ids = session_meta_ids(&result).map_err(|error| error.to_string());
    let valid = result_sha256 == expected_result_sha256
        && ids
            .as_ref()
            .is_ok_and(|values| values.len() == 1 && values[0] == thread_id);
    if !valid {
        let rollback = atomic_write(&path, &before).map_err(|error| error.to_string());
        return match rollback {
            Ok(()) => Err("newline repair postcondition failed; original bytes restored".into()),
            Err(rollback_error) => Err(format!(
                "newline repair postcondition failed and rollback failed: {rollback_error}; verified backup remains at {}",
                backup_path.display()
            )),
        };
    }
    Ok(NewlineRepairApplyReport {
        thread_id: thread_id.into(),
        rollout_path: path.display().to_string(),
        changed: true,
        backup_path: Some(backup_path.display().to_string()),
        source_sha256,
        result_sha256,
        recovered_records: plan.recovered_records,
    })
}

fn build_newline_repair_plan(
    path: &Path,
    thread_id: &str,
    before: &[u8],
) -> (NewlineRepairPlan, Option<Vec<u8>>) {
    let unsafe_plan =
        |errors: Vec<String>, invalid: usize, groups: Vec<NewlineRepairGroup>| NewlineRepairPlan {
            status: "unsafe".into(),
            thread_id: thread_id.into(),
            rollout_path: path.display().to_string(),
            original_sha256: Some(hex_sha256(before)),
            replacement_sha256: None,
            invalid_physical_lines: invalid,
            recovered_records: groups.len(),
            groups,
            errors,
        };
    if before.is_empty() {
        return (
            unsafe_plan(vec!["rollout has no JSONL records".into()], 0, Vec::new()),
            None,
        );
    }
    if before.contains(&b'\r') {
        return (
            unsafe_plan(
                vec!["rollout uses unsupported CR/CRLF line endings".into()],
                0,
                Vec::new(),
            ),
            None,
        );
    }
    let complete = before.ends_with(b"\n");
    let mut physical = before
        .split(|byte| *byte == b'\n')
        .map(|line| line.to_vec())
        .collect::<Vec<_>>();
    if complete {
        physical.pop();
    }
    if physical.is_empty() {
        return (
            unsafe_plan(vec!["rollout has no JSONL records".into()], 0, Vec::new()),
            None,
        );
    }
    let mut invalid = Vec::new();
    for (index, line) in physical.iter().enumerate() {
        if serde_json::from_slice::<Value>(line)
            .ok()
            .filter(Value::is_object)
            .is_none()
        {
            invalid.push(index);
        }
    }
    if invalid.is_empty() {
        let ids = session_meta_ids(before).unwrap_or_default();
        if ids.len() == 1 && ids[0] == thread_id {
            return (
                NewlineRepairPlan {
                    status: "clean".into(),
                    thread_id: thread_id.into(),
                    rollout_path: path.display().to_string(),
                    original_sha256: Some(hex_sha256(before)),
                    replacement_sha256: Some(hex_sha256(before)),
                    invalid_physical_lines: 0,
                    recovered_records: 0,
                    groups: Vec::new(),
                    errors: Vec::new(),
                },
                Some(before.to_vec()),
            );
        }
        return (
            unsafe_plan(
                vec!["rollout does not contain exactly one matching session_meta".into()],
                0,
                Vec::new(),
            ),
            None,
        );
    }
    let mut groups_idx: Vec<Vec<usize>> = Vec::new();
    for index in &invalid {
        if groups_idx
            .last()
            .is_some_and(|g| g.last().is_some_and(|last| *index == *last + 1))
        {
            groups_idx.last_mut().unwrap().push(*index);
        } else {
            groups_idx.push(vec![*index]);
        }
    }
    let mut errors = Vec::new();
    let mut groups = Vec::new();
    let mut replacements: Vec<Option<(usize, Vec<u8>)>> = vec![None; physical.len()];
    for group in groups_idx {
        let start = group[0];
        let end = *group.last().unwrap();
        if group.len() < 2 {
            errors.push(format!("line {}: isolated invalid JSONL record", start + 1));
            continue;
        }
        let fragments = group
            .iter()
            .map(|index| physical[*index].as_slice())
            .collect::<Vec<_>>();
        let joined = fragments.concat();
        let mut offset = 0usize;
        let mut offsets = Vec::new();
        for fragment in fragments.iter().take(fragments.len() - 1) {
            offset += fragment.len();
            offsets.push(offset);
        }
        if !offsets
            .iter()
            .all(|offset| json_string_open_before(&joined, *offset))
        {
            errors.push(format!(
                "lines {}-{}: physical newline is outside a JSON string",
                start + 1,
                end + 1
            ));
            continue;
        }
        let mut repaired = Vec::new();
        for (position, fragment) in fragments.iter().enumerate() {
            if position > 0 {
                repaired.extend_from_slice(b"\\n");
            }
            repaired.extend_from_slice(fragment);
        }
        let value: Value = match serde_json::from_slice::<Value>(&repaired) {
            Ok(value) if value.is_object() => value,
            Ok(_) => {
                errors.push(format!(
                    "lines {}-{}: repair candidate is not an object",
                    start + 1,
                    end + 1
                ));
                continue;
            }
            Err(error) => {
                errors.push(format!(
                    "lines {}-{}: repair candidate is invalid: {error}",
                    start + 1,
                    end + 1
                ));
                continue;
            }
        };
        let record_type = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if record_type.is_empty() {
            errors.push(format!(
                "lines {}-{}: repaired record has no type",
                start + 1,
                end + 1
            ));
            continue;
        }
        replacements[start] = Some((end, repaired));
        groups.push(NewlineRepairGroup {
            start_line: start + 1,
            end_line: end + 1,
            physical_lines: group.len(),
            record_type,
        });
    }
    if !errors.is_empty() {
        return (unsafe_plan(errors, invalid.len(), groups), None);
    }
    let mut after = Vec::with_capacity(before.len() + invalid.len());
    let mut index = 0usize;
    while index < physical.len() {
        if let Some((end, repaired)) = replacements[index].as_ref() {
            after.extend_from_slice(repaired);
            after.push(b'\n');
            index = *end + 1;
        } else {
            after.extend_from_slice(&physical[index]);
            if index + 1 < physical.len() || complete {
                after.push(b'\n');
            }
            index += 1;
        }
    }
    let ids = match session_meta_ids(&after) {
        Ok(ids) => ids,
        Err(error) => {
            return (
                unsafe_plan(
                    vec![format!("post-repair JSONL validation failed: {error}")],
                    invalid.len(),
                    groups,
                ),
                None,
            )
        }
    };
    if ids.len() != 1 || ids[0] != thread_id {
        return (
            unsafe_plan(
                vec![
                    "post-repair rollout does not contain exactly one matching session_meta".into(),
                ],
                invalid.len(),
                groups,
            ),
            None,
        );
    }
    let plan = NewlineRepairPlan {
        status: "repairable".into(),
        thread_id: thread_id.into(),
        rollout_path: path.display().to_string(),
        original_sha256: Some(hex_sha256(before)),
        replacement_sha256: Some(hex_sha256(&after)),
        invalid_physical_lines: invalid.len(),
        recovered_records: groups.len(),
        groups,
        errors: Vec::new(),
    };
    (plan, Some(after))
}

fn json_string_open_before(data: &[u8], offset: usize) -> bool {
    let mut in_string = false;
    let mut escaped = false;
    for byte in data.iter().take(offset) {
        if in_string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_string = false;
            }
        } else if *byte == b'"' {
            in_string = true;
        }
    }
    in_string
}

fn session_meta_ids(bytes: &[u8]) -> Result<Vec<String>, String> {
    if bytes.contains(&b'\r') {
        return Err("CR/CRLF line endings are unsupported".into());
    }
    let mut ids = Vec::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_slice(line).map_err(|error| error.to_string())?;
        if value.get("type").and_then(Value::as_str) != Some("session_meta") {
            continue;
        }
        let payload = value.get("payload").and_then(Value::as_object);
        if let Some(id) = payload
            .and_then(|payload| payload.get("id").or_else(|| payload.get("session_id")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

pub(crate) fn state_db_paths(codex_home: &Path) -> Vec<PathBuf> {
    let mut result = Vec::new();
    collect_state_dbs(codex_home, &mut result);
    collect_state_dbs(&codex_home.join("sqlite"), &mut result);
    result.sort();
    result.dedup();
    result
}

fn collect_state_dbs(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if path.is_file() && name.starts_with("state") && name.ends_with(".sqlite") {
            out.push(path);
        }
    }
}

fn thread_records_from_dbs(dbs: &[PathBuf]) -> Result<Vec<ThreadRecord>, String> {
    let mut result = Vec::new();
    for db in dbs {
        result.extend(read_thread_records(db)?);
    }
    Ok(result)
}

fn read_thread_records(path: &Path) -> Result<Vec<ThreadRecord>, String> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| error.to_string())?;
    let has_threads: i64 = connection
        .query_row(
            "select count(*) from sqlite_master where type='table' and name='threads'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if has_threads == 0 {
        return Ok(Vec::new());
    }
    let mut statement = connection
        .prepare(
            "select id, rollout_path, model_provider, coalesce(model,''), cwd, title \
             from threads order by id",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok(ThreadRecord {
                id: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                rollout_path: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                model_provider: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                model: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                cwd: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                title: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
            })
        })
        .map_err(|error| error.to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|error| error.to_string())
}

fn thread_identity_row(record: &ThreadRecord) -> String {
    [
        record.id.as_str(),
        record.rollout_path.as_str(),
        record.model_provider.as_str(),
        record.model.as_str(),
        record.cwd.as_str(),
        record.title.as_str(),
    ]
    .join("\t")
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_root(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("cca-v2-{label}-{stamp}"))
    }

    fn seed_thread(root: &Path, thread_id: &str, rollout: &Path) {
        let db = root.join("state_1.sqlite");
        let connection = Connection::open(&db).unwrap();
        connection.execute_batch(
            "create table threads (id text, rollout_path text, model_provider text, model text, cwd text, title text);",
        ).unwrap();
        connection
            .execute(
                "insert into threads values (?1,?2,?3,?4,?5,?6)",
                params![
                    thread_id,
                    rollout.display().to_string(),
                    "openai",
                    "gpt-5",
                    "/tmp",
                    "Title"
                ],
            )
            .unwrap();
    }

    #[test]
    fn summarizes_thread_identity_without_writing_database() {
        let root = test_root("session-summary");
        fs::create_dir_all(root.join("sessions")).unwrap();
        let rollout = root.join("sessions/thread-1.jsonl");
        fs::write(&rollout, b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-1\",\"model_provider\":\"openai\"}}\n").unwrap();
        seed_thread(&root, "thread-1", &rollout);
        let db = root.join("state_1.sqlite");
        let before = fs::metadata(&db).unwrap().len();
        let summary = summarize(&root);
        let after = fs::metadata(&db).unwrap().len();
        assert_eq!(summary.thread_rows, Some(1));
        assert_eq!(before, after);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn provider_repair_backs_up_and_preserves_tail() {
        let root = test_root("provider-repair");
        let sessions = root.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        let rollout = sessions.join("thread-1.jsonl");
        let tail = b"{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5\"}}\n";
        let mut original = b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-1\",\"model_provider\":\"openai\"}}\n".to_vec();
        original.extend_from_slice(tail);
        fs::write(&rollout, &original).unwrap();
        seed_thread(&root, "thread-1", &rollout);
        let backup = root.join("backups");
        let report = repair_rollout_provider(&root, &backup, "thread-1", "cca_work").unwrap();
        assert!(report.changed);
        let after = fs::read(&rollout).unwrap();
        assert!(String::from_utf8_lossy(&after).contains("\"model_provider\":\"cca_work\""));
        assert!(after.ends_with(tail));
        let backup_bytes = fs::read(report.backup_path.unwrap()).unwrap();
        assert_eq!(backup_bytes, original);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_mismatched_thread_before_writing() {
        let root = test_root("provider-owner-guard");
        let sessions = root.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        let rollout = sessions.join("thread-1.jsonl");
        let original = b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"other-thread\",\"model_provider\":\"openai\"}}\n";
        fs::write(&rollout, original).unwrap();
        seed_thread(&root, "thread-1", &rollout);
        let result = repair_rollout_provider(&root, &root.join("backups"), "thread-1", "cca_work");
        assert!(result.is_err());
        assert_eq!(fs::read(&rollout).unwrap(), original);
        assert!(!root.join("backups").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restores_only_when_current_rollout_is_still_the_repair_result() {
        let root = test_root("provider-restore");
        let sessions = root.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        let rollout = sessions.join("thread-1.jsonl");
        let original = b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-1\",\"model_provider\":\"openai\"}}\n{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5\"}}\n";
        fs::write(&rollout, original).unwrap();
        seed_thread(&root, "thread-1", &rollout);
        let backup_root = root.join("backups");
        let repair = repair_rollout_provider(&root, &backup_root, "thread-1", "cca_work").unwrap();
        let restore = restore_provider_repair(
            &root,
            &backup_root,
            "thread-1",
            Path::new(repair.backup_path.as_deref().unwrap()),
            &repair.source_sha256,
            &repair.result_sha256,
        )
        .unwrap();
        assert!(restore.restored);
        assert_eq!(fs::read(&rollout).unwrap(), original);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn plans_literal_newline_repair_only_inside_json_string() {
        let thread_id = "thread-1";
        let path = Path::new("/tmp/thread-1.jsonl");
        let bytes = b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-1\",\"model_provider\":\"openai\"}}\n{\"type\":\"response_item\",\"payload\":{\"text\":\"hello\nworld\"}}\n";
        let (plan, after) = build_newline_repair_plan(path, thread_id, bytes);
        assert_eq!(plan.status, "repairable");
        assert_eq!(plan.invalid_physical_lines, 2);
        assert_eq!(plan.recovered_records, 1);
        let after = after.unwrap();
        let lines = after
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), 2);
        let repaired: Value = serde_json::from_slice(lines[1]).unwrap();
        assert_eq!(repaired["payload"]["text"], "hello\nworld");
    }

    #[test]
    fn applies_newline_repair_with_backup_and_can_restore() {
        let root = test_root("newline-repair-apply");
        let sessions = root.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        let rollout = sessions.join("thread-1.jsonl");
        let original = b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-1\"}}\n{\"type\":\"response_item\",\"payload\":{\"text\":\"hello\nworld\"}}\n";
        fs::write(&rollout, original).unwrap();
        seed_thread(&root, "thread-1", &rollout);
        let backup_root = root.join("backups");
        let repair = apply_rollout_newline_repair(&root, &backup_root, "thread-1").unwrap();
        assert!(repair.changed);
        let after = fs::read(&rollout).unwrap();
        let lines = after
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), 2);
        let repaired: Value = serde_json::from_slice(lines[1]).unwrap();
        assert_eq!(repaired["payload"]["text"], "hello\nworld");
        restore_provider_repair(
            &root,
            &backup_root,
            "thread-1",
            Path::new(repair.backup_path.as_deref().unwrap()),
            &repair.source_sha256,
            &repair.result_sha256,
        )
        .unwrap();
        assert_eq!(fs::read(&rollout).unwrap(), original);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_newline_repair_outside_json_string() {
        let path = Path::new("/tmp/thread-1.jsonl");
        let bytes = b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-1\"}}\n{\"type\":\n\"response_item\"}\n";
        let (plan, after) = build_newline_repair_plan(path, "thread-1", bytes);
        assert_eq!(plan.status, "unsafe");
        assert!(after.is_none());
        assert!(plan
            .errors
            .iter()
            .any(|error| error.contains("outside a JSON string")));
    }

    #[test]
    fn refuses_crlf_rollout_repair() {
        let path = Path::new("/tmp/thread-1.jsonl");
        let bytes = b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-1\"}}\r\n";
        let (plan, after) = build_newline_repair_plan(path, "thread-1", bytes);
        assert_eq!(plan.status, "unsafe");
        assert!(after.is_none());
    }

    #[test]
    fn refuses_restore_after_new_conversation_bytes_arrive() {
        let root = test_root("provider-restore-newer-data");
        let sessions = root.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        let rollout = sessions.join("thread-1.jsonl");
        let original = b"{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-1\",\"model_provider\":\"openai\"}}\n";
        fs::write(&rollout, original).unwrap();
        seed_thread(&root, "thread-1", &rollout);
        let backup_root = root.join("backups");
        let repair = repair_rollout_provider(&root, &backup_root, "thread-1", "cca_work").unwrap();
        let mut newer = fs::read(&rollout).unwrap();
        newer.extend_from_slice(b"{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5\"}}\n");
        fs::write(&rollout, &newer).unwrap();
        let result = restore_provider_repair(
            &root,
            &backup_root,
            "thread-1",
            Path::new(repair.backup_path.as_deref().unwrap()),
            &repair.source_sha256,
            &repair.result_sha256,
        );
        assert!(result.is_err());
        assert_eq!(fs::read(&rollout).unwrap(), newer);
        fs::remove_dir_all(root).unwrap();
    }
}
