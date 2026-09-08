use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

use security_framework::{
    os::macos::keychain::{CreateOptions, SecKeychain},
    passwords::{delete_generic_password, get_generic_password, set_generic_password},
};

use super::{ClientInstall, PlatformAdapter, PlatformError};

#[derive(Default)]
pub struct MacOsPlatform;

fn test_keychain() -> Result<Option<SecKeychain>, PlatformError> {
    let Some(path) = env::var_os("CCA_V2_TEST_KEYCHAIN_PATH").map(PathBuf::from) else {
        return Ok(None);
    };
    let password =
        env::var("CCA_V2_TEST_KEYCHAIN_PASSWORD").unwrap_or_else(|_| "cca-v2-test".into());
    let mut keychain = if path.exists() {
        SecKeychain::open(&path)
            .map_err(|error| PlatformError::Failed(format!("test Keychain open failed: {error}")))?
    } else {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| PlatformError::Failed(error.to_string()))?;
        }
        let mut options = CreateOptions::new();
        options.password(&password).prompt_user(false);
        options.create(&path).map_err(|error| {
            PlatformError::Failed(format!("test Keychain create failed: {error}"))
        })?
    };
    keychain
        .unlock(Some(&password))
        .map_err(|error| PlatformError::Failed(format!("test Keychain unlock failed: {error}")))?;
    Ok(Some(keychain))
}

impl PlatformAdapter for MacOsPlatform {
    fn platform_name(&self) -> &'static str {
        "macos"
    }

    fn config_root(&self) -> PathBuf {
        if let Some(path) = env::var_os("CCA_V2_DATA_DIR").map(PathBuf::from) {
            return path;
        }
        env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Library/Application Support/CCA")
    }

    fn discover_client(&self, ids: &[&str]) -> Result<Option<ClientInstall>, PlatformError> {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
            roots.push(home.join("Applications"));
        }
        for id in ids {
            for root in &roots {
                let app = root.join(format!("{id}.app"));
                if app.is_dir() {
                    return Ok(Some(ClientInstall {
                        id: (*id).into(),
                        display_name: (*id).into(),
                        executable: app,
                        data_root: None,
                        launchable: true,
                    }));
                }
            }
        }
        for id in ids {
            let output = Command::new("which")
                .arg(id)
                .output()
                .map_err(|error| PlatformError::Failed(error.to_string()))?;
            if !output.status.success() {
                continue;
            }
            let executable = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
            if executable.is_file() {
                return Ok(Some(ClientInstall {
                    id: (*id).into(),
                    display_name: format!("{id} CLI"),
                    executable,
                    data_root: None,
                    launchable: false,
                }));
            }
        }
        Ok(None)
    }

    fn client_running(&self, process_names: &[&str]) -> Result<bool, PlatformError> {
        Ok(!self.process_ids(process_names)?.is_empty())
    }

    fn process_ids(&self, process_names: &[&str]) -> Result<Vec<u32>, PlatformError> {
        let output = Command::new("ps")
            .args(["-axo", "pid=,comm="])
            .output()
            .map_err(|error| PlatformError::Failed(error.to_string()))?;
        if !output.status.success() {
            return Err(PlatformError::Failed(format!(
                "ps exited with {}",
                output.status
            )));
        }
        let needles: Vec<String> = process_names
            .iter()
            .map(|name| name.trim().to_ascii_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        let mut pids = Vec::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let mut parts = line.trim().splitn(2, char::is_whitespace);
            let Some(pid_text) = parts.next() else {
                continue;
            };
            let Some(command) = parts.next() else {
                continue;
            };
            let Some(name) = Path::new(command.trim())
                .file_name()
                .and_then(|name| name.to_str())
            else {
                continue;
            };
            if needles
                .iter()
                .any(|needle| needle == &name.to_ascii_lowercase())
            {
                if let Ok(pid) = pid_text.trim().parse::<u32>() {
                    pids.push(pid);
                }
            }
        }
        Ok(pids)
    }

    fn launch(&self, executable: &Path, args: &[String]) -> Result<(), PlatformError> {
        let mut command = Command::new("open");
        command.arg(executable);
        if !args.is_empty() {
            command.arg("--args").args(args);
        }
        let status = command
            .status()
            .map_err(|e| PlatformError::Failed(e.to_string()))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::Failed(format!("open exited with {status}")))
        }
    }

    fn stop_process_tree(&self, pid: u32) -> Result<(), PlatformError> {
        let status = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .map_err(|e| PlatformError::Failed(e.to_string()))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::Failed(format!("kill exited with {status}")))
        }
    }

    fn store_secret(&self, namespace: &str, key: &str, value: &[u8]) -> Result<(), PlatformError> {
        if let Some(keychain) = test_keychain()? {
            return keychain
                .set_generic_password(namespace, key, value)
                .map_err(|error| PlatformError::Failed(format!("Keychain write failed: {error}")));
        }
        set_generic_password(namespace, key, value)
            .map_err(|error| PlatformError::Failed(format!("Keychain write failed: {error}")))
    }

    fn load_secret(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        if let Some(keychain) = test_keychain()? {
            return match keychain.find_generic_password(namespace, key) {
                Ok((value, _item)) => Ok(Some(value.as_ref().to_vec())),
                Err(error) if error.code() == -25300 => Ok(None),
                Err(error) => Err(PlatformError::Failed(format!(
                    "Keychain read failed: {error}"
                ))),
            };
        }
        match get_generic_password(namespace, key) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.code() == -25300 => Ok(None),
            Err(error) => Err(PlatformError::Failed(format!(
                "Keychain read failed: {error}"
            ))),
        }
    }

    fn delete_secret(&self, namespace: &str, key: &str) -> Result<(), PlatformError> {
        if let Some(keychain) = test_keychain()? {
            return match keychain.find_generic_password(namespace, key) {
                Ok((_value, item)) => {
                    item.delete();
                    Ok(())
                }
                Err(error) if error.code() == -25300 => Ok(()),
                Err(error) => Err(PlatformError::Failed(format!(
                    "Keychain delete failed: {error}"
                ))),
            };
        }
        match delete_generic_password(namespace, key) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == -25300 => Ok(()),
            Err(error) => Err(PlatformError::Failed(format!(
                "Keychain delete failed: {error}"
            ))),
        }
    }
}
