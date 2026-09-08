use super::*;
use crate::native_test_support::TestPlatform;
use std::fs;
fn input(value: Value) -> Input {
    serde_json::from_value(value).unwrap()
}
fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}
fn agent() -> String {
    "---\n# ai-tool-manager-managed: claude-agent-v1\nname: \"fixture\"\ndescription: \"Fixture\"\nmodel: \"inherit\"\neffort: \"high\"\n---\nSynthetic prompt.\n".into()
}
#[test]
fn settings_and_effort_match_eleven_actual_v1_reference_cases() {
    let fixtures: Value =
        serde_json::from_str(include_str!("../../testdata/claude-global-v1-parity.json")).unwrap();
    assert_eq!(fixtures["cases"].as_array().unwrap().len(), 11);
    for case in fixtures["cases"].as_array().unwrap() {
        let p = TestPlatform::new();
        let home = p.root.join("claude");
        write_json(&home.join("settings.json"), &case["settings"]);
        write_json(&home.join(agents::DEFAULTS), &case["defaults"]);
        fs::create_dir_all(home.join("agents")).unwrap();
        fs::write(
            home.join("agents/ai-tool-manager-fixture.md"),
            case["managed"].as_str().unwrap(),
        )
        .unwrap();
        fs::write(
            home.join("agents/user.md"),
            case["unmanaged"].as_str().unwrap(),
        )
        .unwrap();
        let mut actual = apply(&home, &input(case["input"].clone())).unwrap();
        actual["path"] = json!("<SETTINGS>");
        assert_eq!(actual, case["expected"], "{}", case["name"]);
        let saved: Value =
            serde_json::from_slice(&fs::read(home.join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved, case["expected_settings"], "{}", case["name"]);
        let text = fs::read_to_string(home.join("agents/ai-tool-manager-fixture.md")).unwrap();
        let effort = text
            .lines()
            .find_map(|line| line.strip_prefix("effort:"))
            .map(|s| s.trim().trim_matches('"'))
            .unwrap_or("");
        assert_eq!(effort, case["expected_effort"].as_str().unwrap());
        assert_eq!(
            fs::read_to_string(home.join("agents/user.md")).unwrap(),
            case["unmanaged"].as_str().unwrap()
        );
        assert_eq!(
            home.join(agents::DEFAULTS).exists(),
            case["defaults_exists"].as_bool().unwrap()
        );
        assert!(!actual.to_string().contains("synthetic-not-a-real-key"));
    }
}
#[test]
fn all_invalid_inputs_are_rejected_before_any_file_changes() {
    for value in [
        json!({"max_context_tokens":"0"}),
        json!({"max_context_tokens":"-1"}),
        json!({"max_context_tokens":"1.5"}),
        json!({"autocompact_pct":"NaN"}),
        json!({"autocompact_pct":"inf"}),
        json!({"autocompact_pct":"0.9"}),
        json!({"autocompact_pct":"101"}),
        json!({"managed_agent_effort":"ultra"}),
        json!({"max_context_tokens":"200000","managed_agent_effort":"invalid"}),
    ] {
        let p = TestPlatform::new();
        let path = p.write(
            "claude/settings.json",
            b"{\"env\":{\"KEEP\":\"unchanged\"}}",
        );
        let managed = p.write(
            "claude/agents/ai-tool-manager-fixture.md",
            agent().as_bytes(),
        );
        let before = fs::read(&path).unwrap();
        let before_agent = fs::read(&managed).unwrap();
        assert!(apply(&p.root.join("claude"), &input(value)).is_err());
        assert_eq!(fs::read(path).unwrap(), before);
        assert_eq!(fs::read(managed).unwrap(), before_agent);
    }
}
#[test]
fn changing_percentage_removes_the_fixed_window_but_other_changes_preserve_it() {
    let p = TestPlatform::new();
    let home = p.root.join("claude");
    write_json(
        &home.join("settings.json"),
        &json!({"env":{"CLAUDE_CODE_AUTO_COMPACT_WINDOW":"180000","CLAUDE_AUTOCOMPACT_PCT_OVERRIDE":"80","KEEP":"yes"}}),
    );
    let result = apply(&home, &input(json!({"global_subagent_model":"new"}))).unwrap();
    assert_eq!(result["fixed_autocompact_window"], "180000");
    assert_eq!(result["autocompact_pct_active"], false);
    let result = apply(&home, &input(json!({"autocompact_pct":"90"}))).unwrap();
    assert_eq!(result["fixed_autocompact_window"], "");
    assert_eq!(result["autocompact_pct_active"], true);
}
#[test]
fn invalid_settings_or_agent_defaults_path_does_not_apply_partial_settings() {
    let p = TestPlatform::new();
    let home = p.root.join("claude");
    let path = p.write("claude/settings.json", b"{\"env\":[]}");
    let before = fs::read(&path).unwrap();
    assert!(apply(&home, &input(json!({"max_context_tokens":"100000"}))).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::write(&path, b"{\"env\":{\"KEEP\":\"yes\"}}").unwrap();
    let before = fs::read(&path).unwrap();
    fs::create_dir(home.join(agents::DEFAULTS)).unwrap();
    assert!(apply(
        &home,
        &input(json!({"max_context_tokens":"100000","managed_agent_effort":"max"}))
    )
    .is_err());
    assert_eq!(fs::read(path).unwrap(), before);
}
#[test]
fn read_only_status_does_not_create_missing_configuration() {
    let p = TestPlatform::new();
    let home = p.root.join("missing");
    let value = status(&home).unwrap();
    assert_eq!(value["max_context_tokens"], "");
    assert_eq!(value["managed_agent_effort"], "");
    assert!(!home.exists());
}
#[test]
fn clearing_effort_removes_default_file_and_keeps_user_prompt() {
    let p = TestPlatform::new();
    let home = p.root.join("claude");
    p.write(
        "claude/agents/ai-tool-manager-fixture.md",
        agent().as_bytes(),
    );
    write_json(&home.join(agents::DEFAULTS), &json!({"effort":"high"}));
    let result = apply(&home, &input(json!({"managed_agent_effort":"clear"}))).unwrap();
    assert_eq!(result["managed_agents_changed"], 1);
    assert!(!home.join(agents::DEFAULTS).exists());
    let text = fs::read_to_string(home.join("agents/ai-tool-manager-fixture.md")).unwrap();
    assert!(text.ends_with("Synthetic prompt.\n"));
    assert!(!text.contains("effort:"));
}
#[cfg(unix)]
#[test]
fn linked_managed_agent_is_skipped_without_modifying_its_target() {
    let p = TestPlatform::new();
    let home = p.root.join("claude");
    fs::create_dir_all(home.join("agents")).unwrap();
    let external = p.write("outside.md", agent().as_bytes());
    std::os::unix::fs::symlink(&external, home.join("agents/linked.md")).unwrap();
    let result = apply(&home, &input(json!({"managed_agent_effort":"max"}))).unwrap();
    assert_eq!(result["unmanaged_agents_skipped"], 1);
    assert_eq!(fs::read_to_string(external).unwrap(), agent());
}
