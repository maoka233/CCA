use std::{
    fs, io,
    path::{Path, PathBuf},
};

use super::repository::atomic_write;

#[derive(Debug)]
struct Snapshot {
    path: PathBuf,
    before: Option<Vec<u8>>,
}

/// Small logical transaction for client-owned live configuration files.
///
/// It provides exception-safe rollback within the running process. Crash-safe,
/// encrypted journaling is a separate layer and is intentionally not claimed
/// here yet.
pub struct FileBatch {
    snapshots: Vec<Snapshot>,
}

impl FileBatch {
    pub fn capture(paths: impl IntoIterator<Item = PathBuf>) -> io::Result<Self> {
        let mut snapshots = Vec::new();
        for path in paths {
            let before = match fs::read(&path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            snapshots.push(Snapshot { path, before });
        }
        Ok(Self { snapshots })
    }

    pub fn apply(&self, writes: &[(PathBuf, Vec<u8>)]) -> io::Result<()> {
        let mut written = Vec::new();
        for (path, bytes) in writes {
            match atomic_write(path, bytes) {
                Ok(()) => written.push(path.clone()),
                Err(error) => {
                    let rollback = self.rollback_paths(&written);
                    return match rollback {
                        Ok(()) => Err(error),
                        Err(rollback_error) => Err(io::Error::other(format!(
                            "write failed: {error}; rollback incomplete: {rollback_error}"
                        ))),
                    };
                }
            }
        }
        Ok(())
    }

    pub fn restore_all(&self) -> io::Result<()> {
        let paths: Vec<PathBuf> = self
            .snapshots
            .iter()
            .map(|snapshot| snapshot.path.clone())
            .collect();
        self.rollback_paths(&paths)
    }

    fn rollback_paths(&self, written: &[PathBuf]) -> io::Result<()> {
        for path in written.iter().rev() {
            let snapshot = self
                .snapshots
                .iter()
                .find(|snapshot| same_path(&snapshot.path, path))
                .ok_or_else(|| {
                    io::Error::other(format!("missing rollback snapshot for {}", path.display()))
                })?;
            match &snapshot.before {
                Some(bytes) => atomic_write(path, bytes)?,
                None => match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                },
            }
        }
        Ok(())
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(target_os = "windows"))]
    {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn captures_missing_and_existing_files() {
        let root = std::env::temp_dir().join(format!("cca-v2-batch-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let a = root.join("a.json");
        let b = root.join("b.toml");
        fs::write(&a, b"old").unwrap();
        let batch = FileBatch::capture([a.clone(), b.clone()]).unwrap();
        batch
            .apply(&[
                (a.clone(), b"new".to_vec()),
                (b.clone(), b"value=1".to_vec()),
            ])
            .unwrap();
        assert_eq!(fs::read(a).unwrap(), b"new");
        assert_eq!(fs::read(b).unwrap(), b"value=1");
        let _ = fs::remove_dir_all(root);
    }
}
