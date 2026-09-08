//! Native, import-only V1 compatibility. Reads data files; never runs V1 code.
//! Existing V2 records are deliberately preserved, including native edits/reauthorizations.
mod profiles;
mod secrets;
#[cfg(test)]
mod tests;

use crate::{
    core::{secret, ProfileRepository},
    platform::PlatformAdapter,
};
use profiles::PreparedProfile;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

static IMPORT_LOCK: Mutex<()> = Mutex::new(());

pub struct MigrationSources {
    pub claude_profiles: Option<PathBuf>,
    pub codex_profiles: PathBuf,
    pub antigravity_profiles: Option<PathBuf>,
}

#[derive(Serialize)]
pub struct MigrationItem {
    pub service: String,
    pub id: String,
    pub detail: String,
}
#[derive(Default, Serialize)]
pub struct MigrationReport {
    pub imported: Vec<MigrationItem>,
    pub skipped: Vec<MigrationItem>,
    pub failed: Vec<MigrationItem>,
}
impl MigrationReport {
    pub fn summary(&self) -> String {
        let mut text = format!(
            "Rust 原生导入：新增 {} 项，保留已有 {} 项，失败 {} 项。",
            self.imported.len(),
            self.skipped.len(),
            self.failed.len()
        );
        for item in &self.failed {
            text.push_str(&format!("\n{}/{}: {}", item.service, item.id, item.detail));
        }
        if !self.skipped.is_empty() {
            text.push_str("\n已有 V2 配置及凭证未覆盖；重新授权请使用对应账号的授权入口。");
        }
        text
    }
}
fn item(service: &str, id: &str, detail: impl Into<String>) -> MigrationItem {
    MigrationItem {
        service: service.into(),
        id: id.into(),
        detail: detail.into(),
    }
}

pub fn discover_sources() -> MigrationSources {
    // The optional override is a DATA location, not a Python/repository dependency.
    let claude_profiles = if let Some(root) = std::env::var_os("CCA_V1_ROOT") {
        Some(PathBuf::from(root).join("data/claude/Profiles"))
    } else {
        let mut roots = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            roots.push(cwd);
        }
        if let Ok(exe) = std::env::current_exe() {
            roots.extend(exe.ancestors().skip(1).take(6).map(Path::to_path_buf));
        }
        roots
            .into_iter()
            .map(|root| root.join("data/claude/Profiles"))
            .find(|path| path.is_dir())
    };
    MigrationSources {
        claude_profiles,
        codex_profiles: crate::providers::codex::codex_home().join("AccountProfiles"),
        antigravity_profiles: crate::providers::antigravity_state::discover_app_root()
            .map(|root| root.join("AccountProfiles")),
    }
}

fn read_document(path: &Path) -> Result<Value, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read source file: {}", e.kind()))?;
    secrets::parse_json(&bytes)
}
fn entries(root: &Path) -> Result<Vec<PathBuf>, String> {
    match fs::metadata(root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot inspect V1 profile directory: {}", e.kind())),
        Ok(meta) if !meta.is_dir() => return Err("V1 profile path is not a directory".into()),
        _ => {}
    }
    let mut paths = fs::read_dir(root)
        .map_err(|e| format!("cannot list V1 profiles: {}", e.kind()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("cannot list V1 profiles: {}", e.kind()))?;
    paths.sort();
    Ok(paths)
}

fn persist(
    platform: &dyn PlatformAdapter,
    repository: &ProfileRepository,
    prepared: &PreparedProfile,
) -> Result<(), String> {
    let record = &prepared.record;
    record.validate()?;
    let key = record
        .secret_ref
        .as_deref()
        .ok_or("imported profile has no credential key")?;
    let namespace = secret::namespace(&record.service);
    // A prior orphaned credential is restored if metadata storage fails.
    let before = platform
        .load_secret(&namespace, key)
        .map_err(|e| e.to_string())?;
    platform
        .store_secret(&namespace, key, &prepared.secret)
        .map_err(|e| e.to_string())?;
    if let Err(error) = repository.save(record) {
        let rollback = match before {
            Some(bytes) => platform.store_secret(&namespace, key, &bytes),
            None => platform.delete_secret(&namespace, key),
        };
        return Err(match rollback {
            Ok(()) => format!("profile save failed; credential rolled back: {error}"),
            Err(_) => format!("profile save failed and credential rollback failed: {error}"),
        });
    }
    Ok(())
}

pub fn migrate(
    platform: &dyn PlatformAdapter,
    sources: &MigrationSources,
) -> Result<MigrationReport, String> {
    let _guard = IMPORT_LOCK
        .lock()
        .map_err(|_| "profile import lock unavailable")?;
    let repository = ProfileRepository::new(platform.config_root());
    let mut report = MigrationReport::default();
    for (service, root) in [
        ("claude", sources.claude_profiles.as_deref()),
        ("codex", Some(sources.codex_profiles.as_path())),
        ("antigravity", sources.antigravity_profiles.as_deref()),
    ] {
        let Some(root) = root else {
            continue;
        };
        let existing = match repository.list(service) {
            Ok(rows) => rows,
            Err(error) => {
                report.failed.push(item(service, "*", format!("cannot inspect existing V2 profiles; no changes made for this service: {error}")));
                continue;
            }
        };
        // Case-insensitive identity prevents Windows file-name collisions on every platform.
        let mut occupied: BTreeSet<String> = existing
            .iter()
            .map(|record| record.id.to_ascii_lowercase())
            .collect();
        let paths = match entries(root) {
            Ok(paths) => paths,
            Err(error) => {
                report.failed.push(item(service, "*", error));
                continue;
            }
        };
        for path in paths {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name.to_ascii_lowercase().contains(".bak-") {
                continue;
            }
            let (name, source) = if service == "claude" {
                if !path.is_file()
                    || !path
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("json"))
                {
                    continue;
                }
                (
                    path.file_stem().and_then(|s| s.to_str()).unwrap_or(name),
                    path.clone(),
                )
            } else {
                if !path.is_dir() || (service == "antigravity" && name.starts_with('_')) {
                    continue;
                }
                let source = path.join(if service == "codex" {
                    "auth.json"
                } else {
                    "db_items.json"
                });
                if !source.is_file() {
                    continue;
                }
                (name, source)
            };
            let id = profiles::sanitize_id(name);
            if occupied.contains(&id.to_ascii_lowercase()) {
                report.skipped.push(item(
                    service,
                    &id,
                    "existing V2 profile or normalized-name collision; original preserved",
                ));
                continue;
            }
            let prepared = (|| {
                let raw = read_document(&source)?;
                match service {
                    "claude" => profiles::claude(name, raw),
                    "codex" => {
                        let config = path.join("config_profile.json");
                        profiles::codex(
                            name,
                            raw,
                            if config.is_file() {
                                read_document(&config)?
                            } else {
                                json!({})
                            },
                        )
                    }
                    "antigravity" => profiles::antigravity(name, &path, raw),
                    _ => unreachable!(),
                }
            })();
            match prepared.and_then(|profile| persist(platform, &repository, &profile)) {
                Ok(()) => {
                    occupied.insert(id.to_ascii_lowercase());
                    report
                        .imported
                        .push(item(service, &id, "imported into OS credential store"));
                }
                Err(error) => report.failed.push(item(service, &id, error)),
            }
        }
    }
    Ok(report)
}
