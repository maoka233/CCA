//! Read-only compatibility with V1's installed/portable Codex cache layout.
use super::ClientInstall;
use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

fn desktop_at(app: &Path) -> Option<ClientInstall> {
    if !app.join("resources/app.asar").is_file() {
        return None;
    }
    for name in ["ChatGPT.exe", "Codex.exe"] {
        let exe = app.join(name);
        if exe.is_file() {
            return Some(ClientInstall {
                id: "Codex".into(),
                display_name: "Codex Desktop (portable)".into(),
                executable: exe,
                data_root: None,
                launchable: true,
            });
        }
    }
    None
}
pub(super) fn from_cache(root: &Path) -> Option<ClientInstall> {
    if let Ok(bytes) = fs::read(root.join("installed_asar_cache.json")) {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            if let Some(paths) = value.get("paths").and_then(|p| p.as_array()) {
                for path in paths.iter().filter_map(|p| p.as_str()).map(PathBuf::from) {
                    if path.is_file() {
                        if let Some(app) = path.parent().and_then(Path::parent) {
                            if let Some(client) = desktop_at(app) {
                                return Some(client);
                            }
                        }
                    }
                }
            }
        }
    }
    let mut builds = fs::read_dir(root.join("PD"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect::<Vec<_>>();
    builds.sort_by_key(|p| {
        std::cmp::Reverse(
            p.metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH),
        )
    });
    builds
        .iter()
        .find_map(|build| desktop_at(&build.join("app")))
}
/// Locate a desktop from its registered shortcut, including V1 portable builds
/// whose shortcut still points at a version removed during an update. The shortcut
/// supplies the cache location; no developer/repository path is compiled in.
/// Reading installed app data here does not execute or import V1 code.
pub(super) fn from_shortcut_target(target: &Path) -> Option<ClientInstall> {
    if !target.is_absolute()
        || target
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return None;
    }
    let name = target.file_name()?.to_str()?;
    if !["ChatGPT.exe", "Codex.exe"]
        .iter()
        .any(|exe| name.eq_ignore_ascii_case(exe))
    {
        return None;
    }
    let app = target.parent()?;
    if let Some(client) = desktop_at(app) {
        return Some(client);
    }
    // Restrict stale-target recovery to the recognized PD/codex_<version>/app
    // layout. An arbitrary broken shortcut must not trigger a whole-disk scan.
    if !app.file_name()?.to_str()?.eq_ignore_ascii_case("app") {
        return None;
    }
    let build = app.parent()?;
    let build_name = build.file_name()?.to_str()?.to_ascii_lowercase();
    if !build_name.starts_with("codex_") || build_name.len() <= "codex_".len() {
        return None;
    }
    let versions = build.parent()?;
    if !versions.file_name()?.to_str()?.eq_ignore_ascii_case("PD") {
        return None;
    }
    from_cache(versions.parent()?)
}

pub(super) fn discover_portable() -> Option<ClientInstall> {
    let mut roots = Vec::new();
    if let Some(root) = std::env::var_os("CCA_MANAGER_CODEX_CACHE") {
        roots.push(PathBuf::from(root));
    }
    if let Some(root) =
        std::env::var_os("CCA_MANAGER_HOME").or_else(|| std::env::var_os("AI_TOOL_MANAGER_HOME"))
    {
        roots.push(PathBuf::from(root).join("Cache/CodexDesktop"));
    }
    if let Some(root) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(root).join("CCA Manager/Cache/CodexDesktop"));
    }
    roots.iter().find_map(|root| from_cache(root))
}
#[cfg(test)]
mod shortcut_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_desktop_needs_asar_and_prefers_chatgpt_shell() {
        let root = std::env::temp_dir().join(format!("cca-discovery-{}", uuid::Uuid::new_v4()));
        let app = root.join("PD/test/app");
        fs::create_dir_all(app.join("resources")).unwrap();
        fs::write(app.join("Codex.exe"), b"fixture").unwrap();
        assert!(from_cache(&root).is_none());
        fs::write(app.join("resources/app.asar"), b"fixture").unwrap();
        fs::write(app.join("ChatGPT.exe"), b"fixture").unwrap();
        let client = from_cache(&root).unwrap();
        assert!(client.launchable);
        assert_eq!(client.executable.file_name().unwrap(), "ChatGPT.exe");
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn stale_cache_paths_are_not_launchable() {
        let root = std::env::temp_dir().join(format!("cca-discovery-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("installed_asar_cache.json"),
            br#"{"paths":["missing/resources/app.asar"]}"#,
        )
        .unwrap();
        assert!(from_cache(&root).is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
