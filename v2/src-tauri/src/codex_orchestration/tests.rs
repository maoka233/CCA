use super::*;
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cca-native-policy-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}
fn bridge() -> Value {
    json!({"schemaVersion":1,"protocol":"ai-tool-manager.codex-bridge/1","pid":123,"instanceId":"a".repeat(32),"token":"b".repeat(64),"pipe":r"\\.\pipe\codex-tool-ultra-fixture123","allowedMethods":["thread/loaded/list","thread/archive","thread/unarchive"],"capabilities":["orchestration-policy-v1","ultra-v2-request-overlay-v1","proactive-multi-agent-policy-v2"]})
}
#[test]
fn public_status_matches_sixteen_actual_v1_reference_cases() {
    let fixtures: Value =
        serde_json::from_str(include_str!("../../testdata/orchestration-v1-parity.json")).unwrap();
    assert_eq!(fixtures["cases"].as_array().unwrap().len(), 16);
    for case in fixtures["cases"].as_array().unwrap() {
        let temp = Temp::new();
        let home = &temp.0;
        let dir = home.join(DIRECTORY);
        fs::create_dir_all(&dir).unwrap();
        for (key, name) in [
            ("policy", "orchestration-policy.json"),
            ("legacy", "proactive-policy.json"),
            ("bridge", "state.json"),
        ] {
            if let Some(value) = case.get(key) {
                write_json(&dir.join(name), value);
            }
        }
        if let Some(raw) = case["policy_raw"].as_str() {
            fs::write(policy_path(home), raw).unwrap();
        }
        if let Some(raw) = case["agents"].as_str() {
            fs::write(home.join("AGENTS.md"), raw).unwrap();
        }
        let pids: Vec<_> = case["root_pids"]
            .as_array()
            .map(|rows| rows.iter().map(|v| v.as_u64().unwrap() as u32).collect())
            .unwrap_or_default();
        let mut actual = status(home, &pids);
        actual["state_path"] = json!("<STATE>");
        actual["agents_anchor_path"] = json!("<AGENTS>");
        assert_eq!(actual, case["expected"], "V1 parity case: {}", case["name"]);
    }
}
#[test]
fn saved_policy_is_not_reported_effective_without_a_live_compatible_bridge() {
    let temp = Temp::new();
    apply(&temp.0, true, true).unwrap();
    let value = status(&temp.0, &[]);
    assert_eq!(value["ultra_v2_compatibility_enabled"], true);
    assert_eq!(value["proactive_multi_agent_enabled"], true);
    assert_eq!(value["ultra_v2_compatibility_effective"], false);
    assert_eq!(value["proactive_multi_agent_effective"], false);
}
#[test]
fn apply_preserves_user_instructions_and_never_duplicates_the_managed_block() {
    let temp = Temp::new();
    let path = temp.0.join("AGENTS.md");
    fs::write(&path, "User-owned instructions.\n").unwrap();
    apply(&temp.0, true, true).unwrap();
    let first = fs::read(&path).unwrap();
    apply(&temp.0, true, true).unwrap();
    assert_eq!(fs::read(&path).unwrap(), first);
    assert!(String::from_utf8(first.clone())
        .unwrap()
        .starts_with("User-owned instructions.\n\n"));
    apply(&temp.0, false, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), first);
    assert_eq!(
        read_policy(&temp.0),
        Policy {
            ultra: false,
            proactive: false,
            source: "unified"
        }
    );
}
#[test]
fn legacy_anchor_upgrade_preserves_bom_crlf_and_surrounding_user_text() {
    let temp = Temp::new();
    let path = temp.0.join("AGENTS.md");
    let text = format!(
        "\u{feff}User before\r\n\r\n{}\r\nUser after\r\n",
        anchor_text(true).replace('\n', "\r\n")
    );
    fs::write(&path, text.as_bytes()).unwrap();
    apply(&temp.0, true, true).unwrap();
    let updated = fs::read(&path).unwrap();
    assert!(updated.starts_with(b"\xef\xbb\xbfUser before\r\n"));
    assert!(updated.ends_with(b"User after\r\n"));
    let text = String::from_utf8(updated).unwrap();
    assert!(!text.contains(LEGACY_START));
    assert!(text.contains(START));
    assert!(!text.replace("\r\n", "").contains('\n'));
}
#[test]
fn edited_or_incomplete_anchor_refuses_to_overwrite_either_file() {
    for text in [
        format!("{START}\nEdited by user\n{END}\n"),
        START.into(),
        format!("{}{}", anchor_text(false), anchor_text(false)),
    ] {
        let temp = Temp::new();
        let path = temp.0.join("AGENTS.md");
        fs::write(&path, &text).unwrap();
        apply(&temp.0, false, false).unwrap();
        let before = fs::read(policy_path(&temp.0)).unwrap();
        assert!(apply(&temp.0, true, true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        assert_eq!(fs::read(policy_path(&temp.0)).unwrap(), before);
    }
}
#[test]
fn invalid_unified_policy_does_not_fall_back_to_enabled_legacy_policy() {
    let temp = Temp::new();
    write_json(
        &temp.0.join(DIRECTORY).join("proactive-policy.json"),
        &json!({"schemaVersion":1,"enabled":true}),
    );
    for value in [
        json!({}),
        json!({"schemaVersion":1,"ultraV2CompatibilityEnabled":1,"proactiveMultiAgentEnabled":true}),
        json!({"schemaVersion":1,"ultraV2CompatibilityEnabled":true,"proactiveMultiAgentEnabled":true,"unknown":true}),
    ] {
        write_json(&policy_path(&temp.0), &value);
        assert_eq!(
            read_policy(&temp.0),
            Policy {
                ultra: false,
                proactive: false,
                source: "invalid"
            }
        );
    }
}
#[test]
fn bridge_state_requires_exact_capabilities_live_owner_and_well_formed_identifiers() {
    let original = bridge();
    assert_eq!(validated_capabilities(&original, &[123]).len(), 3);
    for pids in [vec![], vec![456], vec![123, 456]] {
        assert!(validated_capabilities(&original, &pids).is_empty());
    }
    for (key, value) in [
        ("token", json!("invalid")),
        ("instanceId", json!("invalid")),
        ("pid", json!(true)),
        ("pipe", json!("untrusted")),
        ("allowedMethods", json!(["thread/archive"])),
        ("capabilities", json!(["unknown"])),
        (
            "capabilities",
            json!(["orchestration-policy-v1", "orchestration-policy-v1"]),
        ),
    ] {
        let mut changed = original.clone();
        changed[key] = value;
        assert!(validated_capabilities(&changed, &[123]).is_empty(), "{key}");
    }
}
#[test]
fn status_never_returns_bridge_authentication_material() {
    let temp = Temp::new();
    write_json(&temp.0.join(DIRECTORY).join("state.json"), &bridge());
    let text = serde_json::to_string(&status(&temp.0, &[123])).unwrap();
    assert!(!text.contains(&"b".repeat(64)));
    assert!(!text.contains("instanceId"));
    assert!(!text.contains("allowedMethods"));
}
#[test]
fn oversized_policy_and_agent_files_are_rejected() {
    let temp = Temp::new();
    fs::create_dir_all(temp.0.join(DIRECTORY)).unwrap();
    fs::write(policy_path(&temp.0), " ".repeat(4097)).unwrap();
    assert_eq!(read_policy(&temp.0).source, "invalid");
    fs::write(temp.0.join("AGENTS.md"), "x".repeat(1024 * 1024 + 1)).unwrap();
    assert!(apply(&temp.0, true, true).is_err());
}
#[test]
fn invalid_write_paths_leave_user_agents_untouched() {
    let temp = Temp::new();
    fs::write(temp.0.join("AGENTS.md"), "user content").unwrap();
    fs::write(temp.0.join(DIRECTORY), "not a directory").unwrap();
    assert!(apply(&temp.0, true, true).is_err());
    assert_eq!(
        fs::read_to_string(temp.0.join("AGENTS.md")).unwrap(),
        "user content"
    );
}
#[cfg(unix)]
#[test]
fn symlinked_agents_are_not_modified() {
    let temp = Temp::new();
    let other = temp.0.join("other.md");
    fs::write(&other, "untouched").unwrap();
    std::os::unix::fs::symlink(&other, temp.0.join("AGENTS.md")).unwrap();
    assert!(apply(&temp.0, true, true).is_err());
    assert_eq!(fs::read_to_string(other).unwrap(), "untouched");
}
