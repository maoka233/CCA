//! Browser OAuth protocol kept compatible with V1 and the official Codex login contract.
//! Reference: https://github.com/openai/codex/blob/main/codex-rs/login/src/server.rs
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub const ISSUER: &str = "https://auth.openai.com";
pub const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const SCOPES: &str =
    "openid profile email offline_access api.connectors.read api.connectors.invoke";
#[derive(Debug)]
pub enum LoginError {
    Cancelled,
    TimedOut,
    Failed(String),
}
impl From<String> for LoginError {
    fn from(s: String) -> Self {
        Self::Failed(s)
    }
}

pub fn random_secret() -> String {
    // UUID v4 uses the OS-backed random source. Four values provide 488 random bits.
    let mut bytes = Vec::with_capacity(64);
    for _ in 0..4 {
        bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    URL_SAFE_NO_PAD.encode(bytes)
}
pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}
pub fn authorize_url(
    issuer: &str,
    redirect: &str,
    verifier: &str,
    state: &str,
) -> Result<String, String> {
    let mut url =
        reqwest::Url::parse(&format!("{issuer}/oauth/authorize")).map_err(|_| "授权地址无效")?;
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", CLIENT_ID),
        ("redirect_uri", redirect),
        ("scope", SCOPES),
        ("code_challenge", challenge(verifier).as_str()),
        ("code_challenge_method", "S256"),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("originator", "codex_desktop"),
        ("state", state),
    ]);
    Ok(url.into())
}
pub fn bind(ports: &[u16]) -> Result<TcpListener, String> {
    for port in ports {
        let attempt = (|| -> std::io::Result<TcpListener> {
            let socket = socket2::Socket::new(
                socket2::Domain::IPV4,
                socket2::Type::STREAM,
                Some(socket2::Protocol::TCP),
            )?;
            #[cfg(unix)]
            socket.set_reuse_address(true)?;
            socket.bind(&SocketAddrV4::new(Ipv4Addr::LOCALHOST, *port).into())?;
            socket.listen(16)?;
            socket.set_nonblocking(true)?;
            Ok(socket.into())
        })();
        if let Ok(listener) = attempt {
            return Ok(listener);
        }
    }
    Err(
        "无法监听 Codex 登录回调端口 1455/1457。请结束其他未完成的登录后重试；没有关闭其他程序。"
            .into(),
    )
}
fn read_request(stream: &mut TcpStream, cancel: &AtomicBool, deadline: Instant) -> Option<String> {
    stream
        .set_read_timeout(Some(Duration::from_millis(150)))
        .ok()?;
    stream
        .set_write_timeout(Some(Duration::from_millis(250)))
        .ok()?;
    let stop = deadline.min(Instant::now() + Duration::from_secs(1));
    let mut bytes = Vec::new();
    let mut buf = [0u8; 1024];
    while bytes.len() <= 16 * 1024 && Instant::now() < stop && !cancel.load(Ordering::SeqCst) {
        match stream.read(&mut buf) {
            Ok(0) => return None,
            Ok(n) => {
                bytes.extend_from_slice(&buf[..n]);
                if bytes.windows(4).any(|b| b == b"\r\n\r\n") {
                    return String::from_utf8(bytes).ok();
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return None,
        }
    }
    None
}
// No Debug/Serialize: a successful result contains the short-lived authorization code.
pub enum Callback {
    Ignore(u16),
    Code(String),
    Denied,
}
pub fn callback(request: &str, expected_state: &str, port: u16) -> Callback {
    callback_at(request, expected_state, port, "/auth/callback")
}
pub fn callback_at(
    request: &str,
    expected_state: &str,
    port: u16,
    callback_path: &str,
) -> Callback {
    let mut lines = request.lines();
    let Some(line) = lines.next() else {
        return Callback::Ignore(400);
    };
    let parts: Vec<_> = line.split_whitespace().collect();
    if parts.len() != 3 || parts[0] != "GET" || !matches!(parts[2], "HTTP/1.1" | "HTTP/1.0") {
        return Callback::Ignore(405);
    }
    if !parts[1].starts_with('/') || parts[1].starts_with("//") {
        return Callback::Ignore(400);
    }
    let hosts: Vec<_> = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| key.eq_ignore_ascii_case("host"))
        .map(|(_, value)| value.trim().to_ascii_lowercase())
        .collect();
    if hosts.len() != 1
        || ![format!("localhost:{port}"), format!("127.0.0.1:{port}")].contains(&hosts[0])
    {
        return Callback::Ignore(400);
    }
    let Ok(url) = reqwest::Url::parse(&format!("http://localhost:{port}{}", parts[1])) else {
        return Callback::Ignore(400);
    };
    if url.path() != callback_path {
        return Callback::Ignore(404);
    }
    let mut params = BTreeMap::new();
    for (key, value) in url.query_pairs() {
        if params
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return Callback::Ignore(400);
        }
    }
    if params.get("state").map(String::as_str) != Some(expected_state) {
        return Callback::Ignore(400);
    }
    if params.contains_key("error") {
        return Callback::Denied;
    }
    match params.remove("code") {
        Some(code) if !code.trim().is_empty() => Callback::Code(code),
        _ => Callback::Ignore(400),
    }
}
fn respond(stream: &mut TcpStream, code: u16, text: &str) {
    let reason = match code {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Bad Request",
    };
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>CCA Codex 登录</title><p>{text}</p>"
    );
    let header = format!("HTTP/1.1 {code} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n", body.len());
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.shutdown(std::net::Shutdown::Both);
}
pub fn wait_callback(
    listener: &TcpListener,
    state: &str,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<String, LoginError> {
    wait_callback_at(listener, state, cancel, deadline, "/auth/callback")
}
pub fn wait_callback_at(
    listener: &TcpListener,
    state: &str,
    cancel: &AtomicBool,
    deadline: Instant,
    callback_path: &str,
) -> Result<String, LoginError> {
    let port = listener
        .local_addr()
        .map_err(|_| LoginError::Failed("无法读取回调监听状态。".into()))?
        .port();
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(LoginError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(LoginError::TimedOut);
        }
        match listener.accept() {
            Ok((mut stream, peer)) => {
                if !peer.ip().is_loopback() {
                    continue;
                }
                let Some(request) = read_request(&mut stream, cancel, deadline) else {
                    continue;
                };
                match callback_at(&request, state, port, callback_path) {
                    Callback::Ignore(code) => respond(
                        &mut stream,
                        code,
                        "此请求不是当前登录的有效回调；请继续在授权页面完成登录。",
                    ),
                    Callback::Denied => {
                        respond(
                            &mut stream,
                            200,
                            "授权未完成，现有账号没有改变。请返回 CCA 重试。",
                        );
                        return Err(LoginError::Failed(
                            "浏览器授权被拒绝或已取消，原有账号未改变。".into(),
                        ));
                    }
                    Callback::Code(code) => {
                        respond(
                            &mut stream,
                            200,
                            "已收到授权回调，CCA 正在验证并保存账号。请返回 CCA 查看最终结果。",
                        );
                        return Ok(code);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(40))
            }
            Err(_) => {
                return Err(LoginError::Failed(
                    "登录回调监听失败，原有账号未改变。".into(),
                ))
            }
        }
    }
}
async fn form(
    client: &reqwest::Client,
    issuer: &str,
    fields: &[(&str, &str)],
) -> Result<Value, String> {
    // No redirects or retries after HTTP rejection: authorization codes are single-use.
    let mut response = client
        .post(format!("{issuer}/oauth/token"))
        .form(fields)
        .send()
        .await
        .map_err(|e| crate::network::request_error("Codex 授权令牌交换", e))?;
    if !response.status().is_success() {
        return Err(format!(
            "Codex 授权服务器返回 HTTP {}；原有账号未改变。",
            response.status().as_u16()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取授权响应失败")? {
        if bytes.len() + chunk.len() > 128 * 1024 {
            return Err("授权响应超过支持的大小。".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "授权服务器没有返回有效 JSON。".into())
}
pub async fn exchange(
    client: &reqwest::Client,
    issuer: &str,
    redirect: &str,
    verifier: &str,
    code: &str,
) -> Result<Value, String> {
    let payload = form(
        client,
        issuer,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", CLIENT_ID),
            ("code", code),
            ("redirect_uri", redirect),
            ("code_verifier", verifier),
        ],
    )
    .await?;
    let mut tokens = serde_json::Map::new();
    for key in ["id_token", "access_token", "refresh_token"] {
        let value = payload[key]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("授权响应缺少 {key}。"))?;
        tokens.insert(key.into(), Value::String(value.into()));
    }
    let mut auth = json!({"auth_mode":"chatgpt", "OPENAI_API_KEY":null, "tokens":tokens});
    let identity = super::profile::identity(&auth)?;
    if let Some(workspace) = identity.workspace_id {
        auth["tokens"]["account_id"] = Value::String(workspace);
    }
    // As in V1/official Codex, this compatibility API-key exchange is optional.
    let id_token = auth["tokens"]["id_token"].as_str().unwrap();
    let api_key = form(
        client,
        issuer,
        &[
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:token-exchange",
            ),
            ("client_id", CLIENT_ID),
            ("requested_token", "openai-api-key"),
            ("subject_token", id_token),
            (
                "subject_token_type",
                "urn:ietf:params:oauth:token-type:id_token",
            ),
        ],
    )
    .await
    .ok()
    .and_then(|value| {
        value
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    });
    auth["OPENAI_API_KEY"] = api_key.map(Value::String).unwrap_or(Value::Null);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "系统时间异常")?;
    let timestamp = chrono::DateTime::<chrono::Utc>::from_timestamp(now.as_secs() as i64, 0)
        .ok_or("系统时间超出支持范围")?;
    auth["last_refresh"] =
        Value::String(timestamp.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    Ok(auth)
}
pub fn open_browser(url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url).map_err(|_| "授权地址无效")?;
    let official = matches!(
        (parsed.host_str(), parsed.path()),
        (Some("auth.openai.com"), "/oauth/authorize")
            | (Some("accounts.google.com"), "/o/oauth2/v2/auth")
    );
    if parsed.scheme() != "https"
        || !official
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return Err("不是 Codex 官方授权地址。".into());
    }
    #[cfg(target_os = "windows")]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler")
            .creation_flags(0x08000000);
        c
    };
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");
    let mut child = command
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| "无法自动打开浏览器，请复制授权链接手动打开。")?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
