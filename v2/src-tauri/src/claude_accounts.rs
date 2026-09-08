//! Claude subscription login is delegated to the installed official CLI.
//! CCA never implements the OAuth exchange and never changes the live login while adding an account.
use crate::{
    core::{secret, AccountIdentity, ProfileKind, ProfileRecord, ProfileRepository},
    platform::{current_platform, PlatformAdapter},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Deserialize)]
pub struct LoginInput {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub replace: bool,
}
#[derive(Clone, Serialize)]
pub struct LoginStatus {
    pub session_id: String,
    pub state: String,
    pub authorize_url: Option<String>,
    pub message: String,
    pub profile: Option<ProfileRecord>,
}
struct Session {
    status: LoginStatus,
    cancel: Arc<AtomicBool>,
    pid: u32,
    root: PathBuf,
}
static SESSIONS: OnceLock<Mutex<BTreeMap<String, Session>>> = OnceLock::new();
fn sessions() -> &'static Mutex<BTreeMap<String, Session>> {
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub fn validate_credentials(value: &Value) -> Result<(), String> {
    let oauth = value
        .get("claudeAiOauth")
        .ok_or("没有 Claude OAuth 登录凭据，请完成官方浏览器授权。")?;
    if !["accessToken", "refreshToken"].iter().any(|key| {
        oauth
            .get(*key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    }) {
        return Err("Claude OAuth 凭据缺少令牌，请重新授权。".into());
    }
    Ok(())
}
pub fn credentials(value: &Value) -> &Value {
    value.get("credentials").unwrap_or(value)
}
fn text(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}

pub fn save_account(
    platform: &dyn PlatformAdapter,
    input: &LoginInput,
    auth: Value,
    metadata: Value,
) -> Result<ProfileRecord, String> {
    validate_credentials(&auth)?;
    let repository = ProfileRepository::new(platform.config_root());
    let old = repository
        .load("claude", &input.id)
        .map_err(|e| e.to_string())?;
    if !input.replace && old.is_some() {
        return Err("此标识已存在，不能覆盖已有配置。".into());
    }
    if input.replace
        && old
            .as_ref()
            .map_or(true, |p| p.kind != ProfileKind::Account)
    {
        return Err("只能重新授权已存在的 Claude 账号。".into());
    }
    let account = metadata.get("oauthAccount").unwrap_or(&metadata);
    let email = text(account, &["emailAddress", "email"]);
    let subject = text(account, &["accountUuid", "accountId", "uuid"]);
    let identity = AccountIdentity {
        profile_id: input.id.clone(),
        subject,
        email: email.clone(),
        workspace_id: text(account, &["organizationUuid", "orgId"]),
    };
    if let Some(previous) = old.as_ref().and_then(|p| p.account.as_ref()) {
        match previous.compare_user(&identity) {
            crate::core::identity::IdentityMatch::DifferentUser => {
                return Err("授权了另一个账号；原账号未被覆盖，请使用“新建账号”。".into())
            }
            crate::core::identity::IdentityMatch::Ambiguous
                if previous.subject.is_some() || previous.email.is_some() =>
            {
                return Err(
                    "无法确认授权结果是否属于原账号，因此没有覆盖。请重试或另建账号。".into(),
                )
            }
            _ => {}
        }
    }
    let record = ProfileRecord {
        id: input.id.clone(),
        service: "claude".into(),
        name: if input.name.trim().is_empty() {
            email.unwrap_or_else(|| input.id.clone())
        } else {
            input.name.trim().into()
        },
        kind: ProfileKind::Account,
        account: Some(identity),
        connection: BTreeMap::from([
            ("auth_provider".into(), "claude-ai".into()),
            ("cca_source".into(), "native".into()),
        ]),
        secret_ref: Some(
            old.as_ref()
                .and_then(|p| p.secret_ref.clone())
                .unwrap_or_else(|| input.id.clone()),
        ),
    };
    record.validate()?;
    let key = record.secret_ref.as_deref().unwrap();
    let ns = secret::namespace("claude");
    let before = platform.load_secret(&ns, key).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(&json!({"credentials":auth,"oauth_account":account}))
        .map_err(|e| e.to_string())?;
    platform
        .store_secret(&ns, key, &bytes)
        .map_err(|e| e.to_string())?;
    if let Err(error) = repository.save(&record) {
        if let Some(before) = before {
            let _ = platform.store_secret(&ns, key, &before);
        } else {
            let _ = platform.delete_secret(&ns, key);
        }
        return Err(error.to_string());
    }
    Ok(record)
}

pub(crate) fn cli_command() -> Result<Command, String> {
    #[cfg(target_os = "windows")]
    {
        let home = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default();
        let native = home.join(".local/bin/claude.exe");
        if native.is_file() {
            return Ok(Command::new(native));
        }
        let npm_root = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join("npm/node_modules/@anthropic-ai/claude-code");
        let native_npm = npm_root.join("bin/claude.exe");
        if native_npm.is_file() {
            return Ok(Command::new(native_npm));
        }
        let npm = npm_root.join("cli.js");
        if npm.is_file() {
            let mut cmd = Command::new("node");
            cmd.arg(npm);
            return Ok(cmd);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut candidates = Vec::new();
        if let Some(home) = std::env::var_os("HOME") {
            candidates.push(PathBuf::from(home).join(".local/bin/claude"));
        }
        candidates.extend([
            PathBuf::from("/opt/homebrew/bin/claude"),
            PathBuf::from("/usr/local/bin/claude"),
        ]);
        for candidate in candidates {
            if candidate.is_file() {
                return Ok(Command::new(candidate));
            }
        }
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let file = dir.join(if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        });
        if file.is_file() {
            return Ok(Command::new(file));
        }
    }
    Err("未找到官方 Claude Code CLI。安装后再使用浏览器 OAuth 登录。".into())
}
fn isolated_env(command: &mut Command, root: &Path) {
    command
        .env("CLAUDE_CONFIG_DIR", root)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .current_dir(root);
    for key in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ] {
        command.env_remove(key);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
}
fn set_status(id: &str, state: &str, message: &str, profile: Option<ProfileRecord>) {
    if let Ok(mut rows) = sessions().lock() {
        if let Some(row) = rows.get_mut(id) {
            row.status.state = state.into();
            row.status.message = message.into();
            row.status.profile = profile;
        }
    }
}
fn trusted_authorize_url(candidate: &str) -> Option<String> {
    let url = reqwest::Url::parse(candidate).ok()?;
    let trusted = matches!(
        url.host_str(),
        Some("claude.ai" | "claude.com" | "platform.claude.com" | "console.anthropic.com")
    );
    if url.scheme() == "https"
        && trusted
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && (url.path().contains("oauth") || url.path().contains("authorize"))
    {
        Some(url.to_string())
    } else {
        None
    }
}

fn capture_urls(id: String, stream: impl std::io::Read + Send + 'static) {
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            for piece in line.split_whitespace() {
                let candidate = piece
                    .trim_matches(|ch: char| ch == '\"' || ch == '\'' || ch == '<' || ch == '>');
                if let Some(url) = trusted_authorize_url(candidate) {
                    if let Ok(mut rows) = sessions().lock() {
                        if let Some(row) = rows.get_mut(&id) {
                            if row.status.state == "waiting" {
                                row.status.authorize_url = Some(url);
                                row.status.message = "请在浏览器中完成 Claude 官方授权。".into();
                            }
                        }
                    }
                }
            }
        }
    });
}

fn configure_login_io(command: &mut Command) {
    // Keep ChildStdin owned by the waiting worker. EOF makes newer official CLI
    // versions exit at their optional paste-code prompt before browser completion.
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
}

pub fn begin(input: LoginInput) -> Result<LoginStatus, String> {
    let platform: Arc<dyn PlatformAdapter> = Arc::from(current_platform());
    // Validate the requested id before creating directories or starting the browser.
    let probe = ProfileRecord {
        id: input.id.clone(),
        service: "claude".into(),
        name: input.name.clone(),
        kind: ProfileKind::Account,
        account: None,
        connection: BTreeMap::new(),
        secret_ref: None,
    };
    probe.validate()?;
    let existing = ProfileRepository::new(platform.config_root())
        .load("claude", &input.id)
        .map_err(|e| e.to_string())?;
    if !input.replace && existing.is_some() {
        return Err("标识已存在，请更换标识或使用重新授权。".into());
    }
    if input.replace
        && existing
            .as_ref()
            .map_or(true, |p| p.kind != ProfileKind::Account)
    {
        return Err("重新授权目标不是已存在的账号。".into());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let root = platform.config_root().join("oauth-sessions").join(&id);
    let mut command = cli_command()?;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    isolated_env(&mut command, &root);
    command.args(["auth", "login", "--claudeai"]);
    if !input.email.trim().is_empty() {
        command.arg("--email").arg(input.email.trim());
    }
    configure_login_io(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_dir_all(&root);
            return Err(format!("无法启动官方 Claude 登录：{error}"));
        }
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let status = LoginStatus {
        session_id: id.clone(),
        state: "waiting".into(),
        authorize_url: None,
        message: "正在打开官方浏览器登录；现有账号与 API 不变。".into(),
        profile: None,
    };
    sessions().lock().map_err(|_| "登录状态不可用")?.insert(
        id.clone(),
        Session {
            status: status.clone(),
            cancel: cancel.clone(),
            pid: child.id(),
            root: root.clone(),
        },
    );
    if let Some(out) = child.stdout.take() {
        capture_urls(id.clone(), out);
    }
    if let Some(err) = child.stderr.take() {
        capture_urls(id.clone(), err);
    }
    std::thread::spawn(move || {
        let start = Instant::now();
        loop {
            if cancel.load(Ordering::SeqCst) || start.elapsed() > Duration::from_secs(600) {
                let _ = platform.stop_process_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                set_status(&id, "cancelled", "登录已取消或超时，原有账号未修改。", None);
                break;
            }
            match child.try_wait() {
                Ok(Some(exit)) => {
                    if exit.success() {
                        let result = (|| {
                            let auth = read_cli_credentials(&root)?;
                            let metadata = read_login_metadata(&root);
                            save_account(platform.as_ref(), &input, auth, metadata)
                        })();
                        match result {
                            Ok(profile) => set_status(
                                &id,
                                "completed",
                                "OAuth 账号已保存。双击列表可切换；当前登录未被覆盖。",
                                Some(profile),
                            ),
                            Err(error) => set_status(&id, "error", &error, None),
                        }
                    } else {
                        set_status(
                            &id,
                            "error",
                            "官方登录未完成。请重试并在浏览器完成授权；原有账号未修改。",
                            None,
                        );
                    }
                    break;
                }
                Err(_) => {
                    set_status(&id, "error", "无法读取官方登录进程状态。", None);
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(250)),
            }
        }
        let _ = fs::remove_dir_all(&root);
    });
    Ok(status)
}
fn read_login_metadata(root: &Path) -> Value {
    for path in [root.join(".claude.json"), root.with_extension("json")] {
        if let Ok(bytes) = fs::read(path) {
            if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                if value.get("oauthAccount").is_some() {
                    return value;
                }
            }
        }
    }
    json!({})
}
fn read_cli_credentials(root: &Path) -> Result<Value, String> {
    let bytes = fs::read(root.join(".credentials.json"))
        .map_err(|_| "官方登录结束，但未找到该独立登录目录的凭据；没有读取其他账号的凭据。")?;
    serde_json::from_slice(&bytes).map_err(|_| "官方登录凭据不是有效 JSON。".into())
}
pub fn poll(id: String) -> Result<LoginStatus, String> {
    sessions()
        .lock()
        .map_err(|_| "登录状态不可用")?
        .get(&id)
        .map(|s| s.status.clone())
        .ok_or_else(|| "此登录已过期，请重新开始。".into())
}
pub fn cancel(id: String) -> Result<(), String> {
    if let Some(session) = sessions().lock().map_err(|_| "登录状态不可用")?.get(&id) {
        session.cancel.store(true, Ordering::SeqCst);
    }
    Ok(())
}
pub fn cancel_all() {
    let pending = if let Ok(rows) = sessions().lock() {
        rows.values()
            .filter(|s| s.status.state == "waiting")
            .map(|session| {
                session.cancel.store(true, Ordering::SeqCst);
                (session.pid, session.root.clone())
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    // App exit cannot rely on a detached worker getting another polling tick.
    let platform = current_platform();
    for (pid, root) in pending {
        let _ = platform.stop_process_tree(pid);
        let _ = fs::remove_dir_all(root);
    }
}
pub fn capture(input: LoginInput) -> Result<ProfileRecord, String> {
    let root = crate::providers::claude::claude_settings_path()
        .parent()
        .ok_or("Claude 目录不可用")?
        .to_path_buf();
    let auth = read_cli_credentials(&root)?;
    let metadata = read_login_metadata(&root);
    save_account(current_platform().as_ref(), &input, auth, metadata)
}

#[cfg(test)]
mod authorize_url_tests {
    use super::*;
    #[test]
    fn login_worker_owns_input_until_it_finishes_or_cancels() {
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("powershell.exe");
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$null=[Console]::In.ReadToEnd()",
            ]);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", "cat >/dev/null"]);
            c
        };
        configure_login_io(&mut cmd);
        let mut child = cmd.spawn().expect("OS fixture starts");
        assert!(
            child.stdin.is_some(),
            "OAuth worker must retain its own input handle"
        );
        std::thread::sleep(Duration::from_millis(30));
        assert!(child.try_wait().unwrap().is_none());
        drop(child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("fixture did not observe EOF");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[test]
    fn recognizes_current_and_legacy_official_cli_authorize_urls() {
        for address in [
            "https://claude.com/cai/oauth/authorize?state=synthetic-only",
            "https://claude.ai/oauth/authorize?state=synthetic-only",
            "https://platform.claude.com/oauth/authorize?state=synthetic-only",
            "https://console.anthropic.com/oauth/authorize?state=synthetic-only",
        ] {
            assert_eq!(trusted_authorize_url(address).as_deref(), Some(address));
        }
    }
    #[test]
    fn rejects_lookalikes_plain_http_userinfo_and_unrelated_pages() {
        for address in [
            "https://claude.com.attacker.invalid/cai/oauth/authorize",
            "https://attacker.invalid/oauth/authorize?next=https://claude.com",
            "http://claude.com/cai/oauth/authorize",
            "https://name:password@claude.com/cai/oauth/authorize",
            "https://claude.com:8443/cai/oauth/authorize",
            "https://claude.com/pricing",
        ] {
            assert!(trusted_authorize_url(address).is_none());
        }
    }
}
