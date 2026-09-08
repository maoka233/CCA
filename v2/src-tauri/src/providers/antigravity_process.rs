//! Read-only discovery of the running Antigravity backend, independent of CCA launches/logs.
//! Command-line credentials stay in memory and are never included in diagnostics.
use super::antigravity_runtime::LanguageServerEndpoint;
use std::path::Path;

pub fn live_endpoints(app_root: &Path) -> Vec<LanguageServerEndpoint> {
    #[cfg(target_os = "windows")]
    {
        use std::{os::windows::process::CommandExt, process::Command};
        let script = "$rows=@(Get-CimInstance Win32_Process -Filter \"Name = 'language_server.exe' OR Name = 'language_server_windows_x64.exe'\" | Sort-Object CreationDate -Descending | ForEach-Object { @{pid=$_.ProcessId; command_line=$_.CommandLine; executable=$_.ExecutablePath} }); ConvertTo-Json -InputObject $rows -Compress";
        let output = Command::new("powershell.exe")
            .creation_flags(0x08000000)
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output();
        let Ok(output) = output else {
            return Vec::new();
        };
        if !output.status.success() {
            return Vec::new();
        }
        let Ok(rows) = serde_json::from_slice::<Vec<serde_json::Value>>(&output.stdout) else {
            return Vec::new();
        };
        if rows.is_empty() {
            return Vec::new();
        }
        // Current standalone builds use --https_server_port 0 and may have no language_server.log.
        let ports = Command::new("netstat.exe")
            .creation_flags(0x08000000)
            .args(["-ano", "-p", "tcp"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
            .unwrap_or_default();
        return endpoints_from_processes(&rows, &ports, app_root);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app_root;
        Vec::new()
    }
}

#[cfg(any(target_os = "windows", test))]
fn endpoints_from_processes(
    rows: &[serde_json::Value],
    netstat: &str,
    app_root: &Path,
) -> Vec<LanguageServerEndpoint> {
    let mut endpoints = Vec::new();
    for row in rows {
        let Some(command) = row["command_line"].as_str() else {
            continue;
        };
        let executable = row["executable"]
            .as_str()
            .unwrap_or_default()
            .replace('\\', "/")
            .to_ascii_lowercase();
        if !executable.contains("/antigravity/") {
            continue;
        }
        let Some(data_dir) = argument(command, "--app_data_dir") else {
            continue;
        };
        if !matches_root(&data_dir, app_root) {
            continue;
        }
        let Some(token) = argument(command, "--csrf_token").filter(|value| !value.is_empty())
        else {
            continue;
        };
        let Some(port) =
            argument(command, "--https_server_port").and_then(|value| value.parse::<u16>().ok())
        else {
            continue;
        };
        let ports = if port == 0 {
            let Some(pid) = row["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()) else {
                continue;
            };
            listening_ports(netstat, pid)
        } else {
            vec![port]
        };
        for port in ports {
            let endpoint = LanguageServerEndpoint {
                port,
                csrf_token: token.clone(),
            };
            if !endpoints.contains(&endpoint) {
                endpoints.push(endpoint);
            }
        }
    }
    endpoints
}

#[cfg(any(target_os = "windows", test))]
fn matches_root(data_dir: &str, app_root: &Path) -> bool {
    let normalize = |value: &str| {
        value
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    };
    let value = normalize(data_dir);
    let root = normalize(&app_root.to_string_lossy());
    if value.contains('/') || value.contains(':') {
        value == root
    } else {
        root.rsplit('/').next() == Some(value.as_str())
    }
}

#[cfg(any(target_os = "windows", test))]
fn argument(command: &str, flag: &str) -> Option<String> {
    // Preserve Windows backslashes; support both --flag value and --flag="value with spaces".
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for ch in command.chars() {
        if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && (ch == '\'' || ch == '"') {
            quote = Some(ch);
        } else if quote.is_none() && ch.is_whitespace() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(ch);
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    for (index, word) in words.iter().enumerate() {
        if word == flag {
            return words
                .get(index + 1)
                .filter(|value| !value.starts_with("--"))
                .cloned();
        }
        if let Some(value) = word.strip_prefix(&format!("{flag}=")) {
            return Some(value.to_owned());
        }
    }
    None
}

#[cfg(any(target_os = "windows", test))]
fn listening_ports(text: &str, pid: u32) -> Vec<u16> {
    let mut ports = Vec::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 5
            || !fields[0].eq_ignore_ascii_case("TCP")
            || fields[3] != "LISTENING"
            || fields[4].parse::<u32>().ok() != Some(pid)
        {
            continue;
        }
        let Some((address, port)) = fields[1].rsplit_once(':') else {
            continue;
        };
        if !["127.0.0.1", "0.0.0.0", "[::1]", "[::]"].contains(&address) {
            continue;
        }
        if let Ok(port) = port.parse::<u16>() {
            if port > 0 && !ports.contains(&port) {
                ports.push(port);
            }
        }
    }
    ports
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn arguments_preserve_paths_and_accept_equals() {
        let cmd = r#""C:\Program Files\Antigravity\server.exe" --app_data_dir="C:\Users\Name With Space\Antigravity" --https_server_port 1234 --csrf_token example"#;
        assert_eq!(
            argument(cmd, "--app_data_dir").as_deref(),
            Some(r"C:\Users\Name With Space\Antigravity")
        );
        assert_eq!(
            argument(cmd, "--https_server_port").as_deref(),
            Some("1234")
        );
        assert_eq!(argument(cmd, "--server_port"), None);
    }
    #[test]
    fn only_listening_loopback_ports_of_the_target_process_are_used() {
        let data = "TCP 127.0.0.1:1234 0.0.0.0:0 LISTENING 17\nTCP 127.0.0.1:1235 127.0.0.1:99 ESTABLISHED 17\nTCP 127.0.0.1:4444 0.0.0.0:0 LISTENING 18\nTCP [::1]:1236 [::]:0 LISTENING 17\nTCP 10.0.0.5:5555 0.0.0.0:0 LISTENING 17";
        assert_eq!(listening_ports(data, 17), vec![1234, 1236]);
    }
    #[test]
    fn external_launch_with_random_port_needs_no_cca_history_or_log() {
        let rows = vec![
            json!({"pid":17,"executable":r"C:\Apps\antigravity\resources\bin\language_server.exe", "command_line":"server --https_server_port 0 --app_data_dir antigravity --csrf_token test-only"}),
        ];
        let endpoints = endpoints_from_processes(
            &rows,
            "TCP 127.0.0.1:1234 0.0.0.0:0 LISTENING 17",
            Path::new("C:/Users/test/Antigravity"),
        );
        assert_eq!(endpoints.len(), 1);
        assert_eq!(endpoints[0].port, 1234);
    }
    #[test]
    fn another_client_or_data_root_is_not_adopted() {
        let rows = vec![
            json!({"pid":17,"executable":r"C:\Apps\other\language_server.exe", "command_line":"server --https_server_port 1234 --app_data_dir antigravity --csrf_token test-only"}),
        ];
        assert!(
            endpoints_from_processes(&rows, "", Path::new("C:/Users/test/Antigravity")).is_empty()
        );
        assert!(!matches_root(
            "C:/Other/Antigravity",
            Path::new("C:/Users/test/Antigravity")
        ));
        assert!(matches_root(
            "antigravity",
            Path::new("C:/Users/test/Antigravity")
        ));
    }
}
