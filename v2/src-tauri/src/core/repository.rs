use std::{
    fs, io,
    path::{Path, PathBuf},
};

use thiserror::Error;
use uuid::Uuid;

use super::profile::{validate_id, validate_service, ProfileRecord};

#[derive(Debug, Error)]
pub enum RepositoryError {
    #[error("invalid profile: {0}")]
    Invalid(String),
    #[error("profile storage error: {0}")]
    Io(#[from] io::Error),
    #[error("profile JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct ProfileRepository {
    root: PathBuf,
}

impl ProfileRepository {
    pub fn new(config_root: impl Into<PathBuf>) -> Self {
        Self {
            root: config_root.into().join("profiles"),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn list(&self, service: &str) -> Result<Vec<ProfileRecord>, RepositoryError> {
        validate_service(service).map_err(RepositoryError::Invalid)?;
        let dir = self.root.join(service);
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut records = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            let bytes = fs::read(&path)?;
            let record: ProfileRecord = serde_json::from_slice(&bytes)?;
            record.validate().map_err(RepositoryError::Invalid)?;
            if record.service != service {
                return Err(RepositoryError::Invalid(format!(
                    "profile {} is stored under the wrong service directory",
                    record.id
                )));
            }
            records.push(record);
        }
        records.sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));
        Ok(records)
    }

    pub fn load(&self, service: &str, id: &str) -> Result<Option<ProfileRecord>, RepositoryError> {
        let path = self.profile_path(service, id)?;
        if !path.is_file() {
            return Ok(None);
        }
        let record: ProfileRecord = serde_json::from_slice(&fs::read(path)?)?;
        record.validate().map_err(RepositoryError::Invalid)?;
        if record.service != service || record.id != id {
            return Err(RepositoryError::Invalid(
                "profile path and payload identity disagree".into(),
            ));
        }
        Ok(Some(record))
    }

    pub fn save(&self, record: &ProfileRecord) -> Result<(), RepositoryError> {
        record.validate().map_err(RepositoryError::Invalid)?;
        let path = self.profile_path(&record.service, &record.id)?;
        let data = serde_json::to_vec_pretty(record)?;
        atomic_write(&path, &data)?;
        Ok(())
    }

    pub fn delete(&self, service: &str, id: &str) -> Result<bool, RepositoryError> {
        let path = self.profile_path(service, id)?;
        match fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub fn active_marker(&self, service: &str) -> Result<PathBuf, RepositoryError> {
        validate_service(service).map_err(RepositoryError::Invalid)?;
        Ok(self
            .root
            .parent()
            .unwrap_or(&self.root)
            .join("active")
            .join(format!("{service}.json")))
    }

    fn profile_path(&self, service: &str, id: &str) -> Result<PathBuf, RepositoryError> {
        validate_service(service).map_err(RepositoryError::Invalid)?;
        validate_id(id).map_err(RepositoryError::Invalid)?;
        Ok(self.root.join(service).join(format!("{id}.json")))
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".cca-{}.tmp", Uuid::new_v4()));
    let result = (|| {
        fs::write(&temporary, bytes)?;
        fs::rename(&temporary, path)?;
        restrict_private(path)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result
}

#[cfg(unix)]
fn restrict_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_private(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::core::profile::ProfileKind;

    fn temp_root() -> PathBuf {
        std::env::temp_dir().join(format!("cca-v2-repository-{}", Uuid::new_v4()))
    }

    #[test]
    fn metadata_roundtrips_without_a_secret_value() {
        let root = temp_root();
        let repo = ProfileRepository::new(&root);
        let record = ProfileRecord {
            id: "api-1".into(),
            service: "claude".into(),
            name: "API 1".into(),
            kind: ProfileKind::Api,
            account: None,
            connection: BTreeMap::from([("base_url".into(), "https://example.invalid".into())]),
            secret_ref: Some("api-1".into()),
        };
        repo.save(&record).unwrap();
        assert_eq!(repo.load("claude", "api-1").unwrap(), Some(record));
        let _ = fs::remove_dir_all(root);
    }
}
