//! Validate an account using the installed official language server in a private temporary home.
//! This module never reads/replaces the live application's named credential slot.
use super::state;
use crate::platform::PlatformAdapter;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

pub struct Staging {
    pub root: PathBuf,
}
impl Staging {
    pub fn new(config: &Path) -> Result<Self, String> {
        let root = config
            .join("oauth-sessions")
            .join(format!("ag-native-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).map_err(|_| "无法创建独立验证目录")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
                .map_err(|_| "无法限制验证目录权限")?;
        }
        Ok(Self { root })
    }
    pub fn prepare(
        &self,
        token: &Value,
        email: &str,
        project: &BTreeMap<String, String>,
    ) -> Result<PathBuf, String> {
        let gemini = self.root.join(".gemini");
        let mut creds = token.clone();
        creds["expiry_date"] = json!(state::expiry(token)? * 1000);
        for (path, value) in [
            (gemini.join("oauth_creds.json"), creds),
            (
                gemini.join("google_accounts.json"),
                json!({"active":email,"old":[]}),
            ),
            (
                gemini.join("jetski-standalone-oauth-token"),
                json!({"token":token,"auth_method":"consumer"}),
            ),
            (
                gemini.join("antigravity/User/settings.json"),
                json!(project),
            ),
        ] {
            crate::core::repository::atomic_write(
                &path,
                &serde_json::to_vec(&value).map_err(|_| "验证配置序列化失败")?,
            )
            .map_err(|_| "无法写入临时验证配置")?;
        }
        Ok(gemini)
    }
    pub fn cleanup(&self) -> Result<(), String> {
        match fs::remove_dir_all(&self.root) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(format!(
                "验证已结束，但临时凭据目录清理失败，请手动删除：{}",
                self.root.display()
            )),
        }
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}
pub fn command(
    server: &Path,
    stage: &Path,
    gemini: &Path,
    csrf: &str,
    project: &BTreeMap<String, String>,
) -> Command {
    let mut command = Command::new(server);
    command
        .current_dir(stage)
        .args([
            "--standalone",
            "--headless",
            "--disable_telemetry=true",
            "--app_data_dir=antigravity",
            "--config_dir=config",
            "--http_server_port=0",
            "--https_server_port=0",
            "--lsp_port=0",
            "--override_ide_name=antigravity",
            "--subclient_type=hub",
            "--override_user_agent_name=antigravity",
            "--api_server_url=https://generativelanguage.googleapis.com",
            "--cloud_code_endpoint=https://daily-cloudcode-pa.googleapis.com",
        ])
        .arg(format!("--gemini_dir={}", gemini.display()))
        .arg(format!("--csrf_token={csrf}"))
        .env("HOME", stage)
        .env("USERPROFILE", stage)
        .env("XDG_CONFIG_HOME", stage.join(".config"))
        .env("APPDATA", stage.join("AppData/Roaming"))
        .env("LOCALAPPDATA", stage.join("AppData/Local"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Verified against the installed language_server --help. Avoid spawning unrelated sidecars for auth-only validation.
    if let Some(id) = project
        .get("enterpriseGcpProjectId")
        .filter(|s| !s.is_empty())
    {
        command.arg(format!("--google_cloud_project={id}"));
    }
    for key in [
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_CLOUD_PROJECT",
        "GCLOUD_PROJECT",
        "CLOUDSDK_CORE_PROJECT",
    ] {
        command.env_remove(key);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}
struct Process {
    child: Child,
    platform: Arc<dyn PlatformAdapter>,
}
impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.platform.stop_process_tree(self.child.id());
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}
pub fn port_from_line(line: &str) -> Option<u16> {
    let rest = line.split_once("listening on random port at ")?.1;
    if !rest.contains("for HTTPS (gRPC)") {
        return None;
    }
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u16>().ok().filter(|p| *p > 0)
}
fn pump(stream: impl Read + Send + 'static, tx: mpsc::Sender<u16>) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader
                .by_ref()
                .take(64 * 1024 + 1)
                .read_until(b'\n', &mut line)
            {
                Ok(0) | Err(_) => break,
                Ok(_) if line.len() > 64 * 1024 => break,
                _ => {
                    if let Some(port) = port_from_line(&String::from_utf8_lossy(&line)) {
                        if tx.send(port).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });
}
async fn rpc(
    client: &reqwest::Client,
    base: &str,
    csrf: &str,
    method: &str,
) -> Result<Value, String> {
    let mut response = client
        .post(format!(
            "{base}/exa.language_server_pb.LanguageServerService/{method}"
        ))
        .header("Content-Type", "application/json")
        .header("Connect-Protocol-Version", "1")
        .header("x-codeium-csrf-token", csrf)
        .body("{}")
        .send()
        .await
        .map_err(|_| "后台认证服务暂不可达")?;
    if !response.status().is_success() {
        return Err(format!(
            "后台认证服务返回 HTTP {}",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "后台认证响应未完成")? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err("后台认证响应过大".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "后台认证响应格式无效".into())
}
pub async fn verify_endpoint(
    client: &reqwest::Client,
    base: &str,
    csrf: &str,
    expected: &str,
) -> Result<bool, String> {
    let url = reqwest::Url::parse(base).map_err(|_| "后台地址无效")?;
    if !matches!(url.host_str(), Some("127.0.0.1")) || url.port().is_none() {
        return Err("后台验证只允许本机独立进程端点".into());
    }
    let token = rpc(client, base, csrf, "HasAuthToken").await?;
    let auth = rpc(client, base, csrf, "GetAuthStatus").await?;
    let user = rpc(client, base, csrf, "GetUserStatus").await?;
    let email = user.get("userStatus").and_then(|s| state::text(s, "email"));
    if email.is_some_and(|s| !s.eq_ignore_ascii_case(expected)) {
        return Err("后台服务返回另一个账号，未保存当前授权结果。".into());
    }
    Ok(token["hasToken"] == true
        && auth["authResult"]["hasValidAuth"] == true
        && email.is_some_and(|s| s.eq_ignore_ascii_case(expected)))
}
pub async fn validate(
    platform: Arc<dyn PlatformAdapter>,
    server: &Path,
    stage: &Staging,
    token: &Value,
    email: &str,
    project: &BTreeMap<String, String>,
) -> Result<(), String> {
    let gemini = stage.prepare(token, email, project)?;
    let csrf = uuid::Uuid::new_v4().to_string();
    let mut process = Process {
        child: command(server, &stage.root, &gemini, &csrf, project)
            .spawn()
            .map_err(|_| "无法启动安装的 Antigravity 后台验证服务")?,
        platform,
    };
    let (tx, rx) = mpsc::channel();
    if let Some(out) = process.child.stdout.take() {
        pump(out, tx.clone());
    }
    if let Some(err) = process.child.stderr.take() {
        pump(err, tx.clone());
    }
    drop(tx);
    // The certificate exception is confined to a discovered loopback child endpoint; Google traffic retains TLS verification.
    let client = reqwest::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(1))
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| "无法创建后台验证客户端")?;
    let deadline = Instant::now() + Duration::from_secs(35);
    let mut port = None;
    while Instant::now() < deadline {
        while let Ok(p) = rx.try_recv() {
            port = Some(p);
        }
        if let Some(p) = port {
            match verify_endpoint(&client, &format!("https://127.0.0.1:{p}"), &csrf, email).await {
                Ok(true) => return Ok(()),
                Err(e) if e.contains("另一个账号") => return Err(e),
                _ => {}
            }
        }
        if matches!(process.child.try_wait(), Ok(Some(_))) {
            return Err("Antigravity 后台验证进程提前退出，未保存未经确认的账号。".into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err("Google 授权已完成，但 Antigravity 后台认证与账号身份尚未确认，未保存不完整账号。".into())
}
