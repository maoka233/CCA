use std::{
    env,
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
    ptr,
};

use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_NOT_FOUND},
    Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    },
};

use uuid::Uuid;

use super::{ClientInstall, PlatformAdapter, PlatformError};

fn hidden_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new(program);
    command.creation_flags(0x08000000);
    command
}

const SECRET_CHUNK_BYTES: usize = 2200;
const CHUNK_MARKER_PREFIX: &[u8] = b"CCA2CHUNK\0";

#[derive(Default)]
pub struct WindowsPlatform;

impl WindowsPlatform {
    fn credential_target(namespace: &str, key: &str) -> String {
        format!("{namespace}:{key}")
    }
}

impl PlatformAdapter for WindowsPlatform {
    fn platform_name(&self) -> &'static str {
        "windows"
    }

    fn config_root(&self) -> PathBuf {
        if let Some(path) = env::var_os("CCA_V2_DATA_DIR").map(PathBuf::from) {
            return path;
        }
        env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(dirs_fallback)
            .join("CCA")
    }

    fn discover_client(&self, ids: &[&str]) -> Result<Option<ClientInstall>, PlatformError> {
        let mut cli_candidate = None;
        let roots = [
            env::var_os("LOCALAPPDATA").map(PathBuf::from),
            env::var_os("ProgramFiles").map(PathBuf::from),
        ];
        for id in ids {
            for root in roots.iter().flatten() {
                let candidates = [
                    root.join("Programs").join(id).join(format!("{id}.exe")),
                    root.join(id).join(format!("{id}.exe")),
                ];
                if let Some(executable) = candidates.into_iter().find(|path| path.is_file()) {
                    return Ok(Some(ClientInstall {
                        id: (*id).into(),
                        display_name: (*id).into(),
                        executable,
                        data_root: None,
                        launchable: true,
                    }));
                }
            }
        }
        for id in ids {
            let output = hidden_command("where.exe")
                .arg(id)
                .output()
                .map_err(|error| PlatformError::Failed(error.to_string()))?;
            if !output.status.success() {
                continue;
            }
            if let Some(executable) = String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(PathBuf::from)
                .find(|path| path.is_file())
            {
                // PATH frequently contains the Codex CLI before the installed Store app.
                // A file named codex.exe alone is not proof of a desktop installation.
                cli_candidate.get_or_insert(ClientInstall {
                    id: (*id).into(),
                    display_name: format!("{id} CLI"),
                    executable,
                    data_root: None,
                    launchable: false,
                });
            }
        }

        // Windows Store Codex is currently packaged as OpenAI.Codex and the
        // desktop shell is ChatGPT.exe.  It often does not live on PATH and
        // WindowsApps can deny ordinary directory enumeration, so ask AppX
        // for the registered install location instead of guessing one path.
        if ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case("ChatGPT") || id.eq_ignore_ascii_case("Codex"))
        {
            let script = "$pkg=Get-AppxPackage -Name 'OpenAI.Codex*' -ErrorAction SilentlyContinue | Sort-Object Version -Descending | Select-Object -First 1; if($pkg){$root=$pkg.InstallLocation; @((Join-Path $root 'ChatGPT.exe'),(Join-Path $root 'app\\ChatGPT.exe'),(Join-Path $root 'Codex.exe'),(Join-Path $root 'app\\Codex.exe')) | Where-Object { Test-Path $_ } | Select-Object -First 1}";
            if let Ok(output) = hidden_command("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .output()
            {
                if output.status.success() {
                    if let Some(executable) = String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .map(PathBuf::from)
                        .find(|path| path.is_file())
                    {
                        return Ok(Some(ClientInstall {
                            id: "ChatGPT".into(),
                            display_name: "Codex Desktop".into(),
                            executable,
                            data_root: None,
                            launchable: true,
                        }));
                    }
                }
            }
        }

        // Portable/non-standard installs are common during development.  If
        // the desktop is already running, use its authoritative executable
        // path rather than reporting "installed directory not found".
        let process_names: Vec<String> = ids
            .iter()
            .flat_map(|id| {
                let name = id.trim_end_matches(".exe");
                [format!("{name}.exe"), name.to_string()]
            })
            .collect();
        let quoted = process_names
            .iter()
            .map(|name| format!("'{}'", name.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(",");
        let script = format!("$names=@({quoted}); Get-Process -ErrorAction SilentlyContinue | Where-Object {{ $_.MainWindowHandle -ne 0 -and (($names -contains $_.ProcessName) -or ($names -contains ($_.ProcessName+'.exe'))) }} | ForEach-Object {{ $_.Path }} | Where-Object {{ $_ -and (Test-Path $_) }} | Select-Object -First 1");
        if let Ok(output) = hidden_command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
        {
            if output.status.success() {
                if let Some(executable) = String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(PathBuf::from)
                    .find(|path| path.is_file())
                {
                    let file_name = executable
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("");
                    let launchable = file_name.eq_ignore_ascii_case("ChatGPT.exe")
                        || file_name.eq_ignore_ascii_case("Codex.exe");
                    return Ok(Some(ClientInstall {
                        id: file_name.trim_end_matches(".exe").into(),
                        display_name: if launchable {
                            "Codex Desktop (running)".into()
                        } else {
                            format!("{} (running)", file_name)
                        },
                        executable,
                        data_root: None,
                        launchable,
                    }));
                }
            }
        }
        if ids.iter().any(|id| id.eq_ignore_ascii_case("Codex")) {
            if let Some(client) = super::codex_install::discover_portable() {
                return Ok(Some(client));
            }
            // Registered shortcuts also cover non-Store/portable installations when
            // the desktop is closed. Keep stale targets so a newer sibling build
            // can be resolved without a developer-source-directory fallback.
            if let Ok(output) = hidden_command("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    include_str!("codex_shortcut_targets.ps1"),
                ])
                .output()
            {
                if output.status.success() {
                    let bytes = output
                        .stdout
                        .strip_prefix(&[0xef, 0xbb, 0xbf])
                        .unwrap_or(&output.stdout);
                    if let Ok(targets) = serde_json::from_slice::<Vec<PathBuf>>(bytes) {
                        for target in targets {
                            if let Some(client) =
                                super::codex_install::from_shortcut_target(&target)
                            {
                                return Ok(Some(client));
                            }
                        }
                    }
                }
            }
        }
        Ok(cli_candidate)
    }

    fn client_process_ids(&self, client: &ClientInstall) -> Result<Vec<u32>, PlatformError> {
        let target = client
            .executable
            .to_string_lossy()
            .replace('/', "\\")
            .trim_start_matches(r"\\?\")
            .replace('\'', "''");
        let script=format!("Get-Process -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -eq '{target}' }} | ForEach-Object {{ $_.Id }}");
        let output = hidden_command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .map_err(|e| PlatformError::Failed(e.to_string()))?;
        if !output.status.success() {
            return Err(PlatformError::Failed("无法查询 Codex 桌面进程。".into()));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect())
    }

    fn client_running(&self, process_names: &[&str]) -> Result<bool, PlatformError> {
        Ok(!self.process_ids(process_names)?.is_empty())
    }

    fn process_ids(&self, process_names: &[&str]) -> Result<Vec<u32>, PlatformError> {
        let output = hidden_command("tasklist")
            .args(["/FO", "CSV", "/NH"])
            .output()
            .map_err(|error| PlatformError::Failed(error.to_string()))?;
        if !output.status.success() {
            return Err(PlatformError::Failed(format!(
                "tasklist exited with {}",
                output.status
            )));
        }
        let needles: Vec<String> = process_names
            .iter()
            .flat_map(|name| {
                let base = name.trim().to_ascii_lowercase();
                if base.ends_with(".exe") {
                    vec![base]
                } else {
                    vec![base.clone(), format!("{base}.exe")]
                }
            })
            .filter(|name| !name.is_empty())
            .collect();
        let mut pids = Vec::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let fields: Vec<String> = line
                .trim()
                .trim_matches('\"')
                .split("\",\"")
                .map(|value| value.trim_matches('\"').to_string())
                .collect();
            if fields.len() < 2 {
                continue;
            }
            if !needles
                .iter()
                .any(|needle| needle == &fields[0].to_ascii_lowercase())
            {
                continue;
            }
            let pid_text = fields[1].replace(',', "");
            if let Ok(pid) = pid_text.parse::<u32>() {
                pids.push(pid);
            }
        }
        Ok(pids)
    }

    fn launch(&self, executable: &Path, args: &[String]) -> Result<(), PlatformError> {
        hidden_command(executable)
            .args(args)
            .spawn()
            .map_err(|error| PlatformError::Failed(error.to_string()))?;
        Ok(())
    }

    fn stop_process_tree(&self, pid: u32) -> Result<(), PlatformError> {
        let status = hidden_command("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status()
            .map_err(|error| PlatformError::Failed(error.to_string()))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::Failed(format!(
                "taskkill exited with {status}"
            )))
        }
    }

    fn store_secret(&self, namespace: &str, key: &str, value: &[u8]) -> Result<(), PlatformError> {
        write_chunked_secret(&Self::credential_target(namespace, key), key, value)
    }

    fn load_secret(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        read_chunked_secret(&Self::credential_target(namespace, key))
    }

    fn delete_secret(&self, namespace: &str, key: &str) -> Result<(), PlatformError> {
        delete_chunked_secret(&Self::credential_target(namespace, key))
    }

    fn load_named_credential(&self, target: &str) -> Result<Option<Vec<u8>>, PlatformError> {
        read_generic_credential(target)
    }

    fn store_named_credential(
        &self,
        target: &str,
        username: &str,
        value: &[u8],
    ) -> Result<(), PlatformError> {
        write_generic_credential(target, username, value)
    }

    fn delete_named_credential(&self, target: &str) -> Result<(), PlatformError> {
        delete_generic_credential(target)
    }
}

fn chunk_target(base: &str, generation: &str, index: usize) -> String {
    format!("{base}:chunk:{generation}:{index}")
}

fn chunk_marker(bytes: &[u8]) -> Option<(String, usize, usize)> {
    if !bytes.starts_with(CHUNK_MARKER_PREFIX) {
        return None;
    }
    let payload =
        serde_json::from_slice::<serde_json::Value>(&bytes[CHUNK_MARKER_PREFIX.len()..]).ok()?;
    let generation = payload.get("generation")?.as_str()?.to_owned();
    let parts = usize::try_from(payload.get("parts")?.as_u64()?).ok()?;
    let total = usize::try_from(payload.get("bytes")?.as_u64()?).ok()?;
    if generation.is_empty() || parts == 0 {
        return None;
    }
    Some((generation, parts, total))
}

fn cleanup_chunk_generation(base: &str, generation: &str, parts: usize) {
    for index in 0..parts {
        let _ = delete_generic_credential(&chunk_target(base, generation, index));
    }
}

fn write_chunked_secret(base: &str, username: &str, value: &[u8]) -> Result<(), PlatformError> {
    let previous = read_generic_credential(base)?;
    let previous_marker = previous.as_deref().and_then(chunk_marker);
    if value.len() <= SECRET_CHUNK_BYTES {
        write_generic_credential(base, username, value)?;
        if let Some((generation, parts, _)) = previous_marker {
            cleanup_chunk_generation(base, &generation, parts);
        }
        return Ok(());
    }

    let generation = Uuid::new_v4().simple().to_string();
    let chunks: Vec<&[u8]> = value.chunks(SECRET_CHUNK_BYTES).collect();
    for (index, chunk) in chunks.iter().enumerate() {
        if let Err(error) =
            write_generic_credential(&chunk_target(base, &generation, index), username, chunk)
        {
            cleanup_chunk_generation(base, &generation, index);
            return Err(error);
        }
    }
    let mut marker = CHUNK_MARKER_PREFIX.to_vec();
    marker.extend_from_slice(
        serde_json::json!({
            "generation": generation,
            "parts": chunks.len(),
            "bytes": value.len(),
        })
        .to_string()
        .as_bytes(),
    );
    if let Err(error) = write_generic_credential(base, username, &marker) {
        cleanup_chunk_generation(base, &generation, chunks.len());
        return Err(error);
    }
    if let Some((old_generation, old_parts, _)) = previous_marker {
        cleanup_chunk_generation(base, &old_generation, old_parts);
    }
    Ok(())
}

fn read_chunked_secret(base: &str) -> Result<Option<Vec<u8>>, PlatformError> {
    let Some(value) = read_generic_credential(base)? else {
        return Ok(None);
    };
    let Some((generation, parts, total)) = chunk_marker(&value) else {
        return Ok(Some(value));
    };
    let mut joined = Vec::with_capacity(total);
    for index in 0..parts {
        let target = chunk_target(base, &generation, index);
        let chunk = read_generic_credential(&target)?.ok_or_else(|| {
            PlatformError::Failed(format!(
                "Credential Manager secret is incomplete: missing chunk {index}"
            ))
        })?;
        joined.extend_from_slice(&chunk);
    }
    if joined.len() != total {
        return Err(PlatformError::Failed(format!(
            "Credential Manager secret length mismatch: expected {total}, got {}",
            joined.len()
        )));
    }
    Ok(Some(joined))
}

fn delete_chunked_secret(base: &str) -> Result<(), PlatformError> {
    let marker = read_generic_credential(base)?
        .as_deref()
        .and_then(chunk_marker);
    delete_generic_credential(base)?;
    if let Some((generation, parts, _)) = marker {
        cleanup_chunk_generation(base, &generation, parts);
    }
    Ok(())
}

fn read_generic_credential(target: &str) -> Result<Option<Vec<u8>>, PlatformError> {
    let target = wide(target);
    let mut raw: *mut CREDENTIALW = ptr::null_mut();
    let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) };
    if ok == 0 {
        let error = unsafe { GetLastError() };
        if error == ERROR_NOT_FOUND {
            return Ok(None);
        }
        return Err(PlatformError::Failed(format!(
            "Credential Manager read failed (Win32 error {error})"
        )));
    }
    if raw.is_null() {
        return Err(PlatformError::Failed(
            "Credential Manager returned a null credential".into(),
        ));
    }
    let value = unsafe {
        let credential = &*raw;
        let slice = std::slice::from_raw_parts(
            credential.CredentialBlob,
            credential.CredentialBlobSize as usize,
        );
        let value = slice.to_vec();
        CredFree(raw.cast::<c_void>());
        value
    };
    Ok(Some(value))
}

fn write_generic_credential(
    target: &str,
    username: &str,
    value: &[u8],
) -> Result<(), PlatformError> {
    let mut target = wide(target);
    let mut user = wide(username);
    let mut blob = value.to_vec();
    let mut credential = CREDENTIALW::default();
    credential.Type = CRED_TYPE_GENERIC;
    credential.TargetName = target.as_mut_ptr();
    credential.CredentialBlobSize = u32::try_from(blob.len())
        .map_err(|_| PlatformError::Failed("credential is too large".into()))?;
    credential.CredentialBlob = blob.as_mut_ptr();
    credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
    credential.UserName = user.as_mut_ptr();
    let ok = unsafe { CredWriteW(&credential, 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(last_error("Credential Manager write failed"))
    }
}

fn delete_generic_credential(target: &str) -> Result<(), PlatformError> {
    let target = wide(target);
    let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok != 0 {
        return Ok(());
    }
    let error = unsafe { GetLastError() };
    if error == ERROR_NOT_FOUND {
        Ok(())
    } else {
        Err(PlatformError::Failed(format!(
            "Credential Manager delete failed (Win32 error {error})"
        )))
    }
}

fn wide(value: &str) -> Vec<u16> {
    std::ffi::OsStr::new(value)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

fn last_error(context: &str) -> PlatformError {
    let error = unsafe { GetLastError() };
    PlatformError::Failed(format!("{context} (Win32 error {error})"))
}

fn dirs_fallback() -> PathBuf {
    env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}
