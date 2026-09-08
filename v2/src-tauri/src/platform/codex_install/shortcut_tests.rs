use super::*;
use crate::native_test_support::TestPlatform;

fn desktop(root: &Path) {
    fs::create_dir_all(root.join("resources")).unwrap();
    fs::write(root.join("resources/app.asar"), b"synthetic app resource").unwrap();
    fs::write(root.join("ChatGPT.exe"), b"synthetic desktop shell").unwrap();
    fs::write(root.join("Codex.exe"), b"synthetic companion").unwrap();
}

#[test]
fn registered_portable_shortcut_finds_closed_desktop_without_source_roots() {
    let fixture = TestPlatform::new();
    let app = fixture.root.join("nonstandard-client");
    desktop(&app);
    let found = from_shortcut_target(&app.join("Codex.exe")).unwrap();
    assert!(found.launchable);
    assert_eq!(found.executable, app.join("ChatGPT.exe"));
}

#[test]
fn stale_version_shortcut_resolves_complete_sibling_after_update() {
    let fixture = TestPlatform::new();
    let cache = fixture.root.join("user-data/cache");
    let current = cache.join("PD/codex_new/app");
    desktop(&current);
    let stale = cache.join("PD/codex_removed/app/Codex.exe");
    assert!(!stale.exists());
    // This is the actual failure shape: empty installed cache and an obsolete shortcut.
    fs::write(cache.join("installed_asar_cache.json"), br#"{"paths":[]}"#).unwrap();
    assert_eq!(
        from_shortcut_target(&stale).unwrap().executable,
        current.join("ChatGPT.exe")
    );
    assert!(!stale.exists()); // Discovery must not rewrite the shortcut's missing target.
}

#[test]
fn valid_shortcut_keeps_its_selected_version() {
    let fixture = TestPlatform::new();
    let old = fixture.root.join("PD/codex_original/app");
    let new = fixture.root.join("PD/codex_other/app");
    desktop(&old);
    desktop(&new);
    assert_eq!(
        from_shortcut_target(&old.join("Codex.exe"))
            .unwrap()
            .executable,
        old.join("ChatGPT.exe")
    );
}

#[test]
fn incomplete_sibling_or_cli_only_directory_is_not_a_desktop() {
    let fixture = TestPlatform::new();
    let cli = fixture.root.join("cli");
    fs::create_dir_all(&cli).unwrap();
    fs::write(cli.join("Codex.exe"), b"synthetic CLI").unwrap();
    assert!(from_shortcut_target(&cli.join("Codex.exe")).is_none());
    let incomplete = fixture.root.join("PD/codex_partial/app");
    fs::create_dir_all(&incomplete).unwrap();
    fs::write(incomplete.join("Codex.exe"), b"incomplete").unwrap();
    assert!(from_shortcut_target(&fixture.root.join("PD/codex_removed/app/Codex.exe")).is_none());
}

#[test]
fn unrelated_shortcuts_and_relative_targets_do_not_trigger_cache_scanning() {
    let fixture = TestPlatform::new();
    desktop(&fixture.root.join("PD/codex_current/app"));
    for relative in [
        "PD/other_removed/app/Codex.exe",
        "PD/codex_removed/app/powershell.exe",
        "PD/codex_removed/other/Codex.exe",
        "codex_removed/app/Codex.exe",
    ] {
        assert!(
            from_shortcut_target(&fixture.root.join(relative)).is_none(),
            "{relative}"
        );
    }
    assert!(from_shortcut_target(Path::new("PD/codex_removed/app/Codex.exe")).is_none());
    assert!(
        from_shortcut_target(&fixture.root.join("PD/../PD/codex_removed/app/Codex.exe")).is_none()
    );
}

#[test]
fn unicode_and_space_in_registered_install_location_are_preserved() {
    let fixture = TestPlatform::new();
    let cache = fixture.root.join("用户 软件/Codex cache");
    let current = cache.join("PD/codex_current/app");
    desktop(&current);
    assert_eq!(
        from_shortcut_target(&cache.join("PD/codex_deleted/app/Codex.exe"))
            .unwrap()
            .executable,
        current.join("ChatGPT.exe")
    );
}

#[test]
fn shortcut_probe_is_read_only_and_does_not_depend_on_developer_paths() {
    let script = include_str!("../codex_shortcut_targets.ps1");
    assert!(script.contains("GetFolderPath('Programs')"));
    assert!(script.contains("GetFolderPath('DesktopDirectory')"));
    assert!(script.contains("ConvertTo-Json -InputObject $result"));
    for forbidden in [
        ".Save(",
        "Start-Process",
        "Remove-Item",
        "CCA_V1_ROOT",
        "CARGO_MANIFEST_DIR",
        "ai_manager.py",
    ] {
        assert!(!script.contains(forbidden), "{forbidden}");
    }
}
