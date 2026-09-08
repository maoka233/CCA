//! In-process Codex browser login. Only the final saved profile leaves this module.
//! Authorization never changes the live account; activation is a separate native command.
mod profile;
pub(crate) mod protocol;
#[cfg(test)]
mod tests;
use crate::{
    core::ProfileRecord,
    platform::{current_platform, PlatformAdapter},
};
pub use profile::LoginInput;
use protocol::LoginError;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Serialize)]
pub struct LoginStatus {
    pub session_id: String,
    pub state: String,
    pub authorize_url: Option<String>,
    pub message: String,
    pub profile: Option<ProfileRecord>,
}
impl LoginStatus {
    fn pending(&self) -> bool {
        matches!(
            self.state.as_str(),
            "waiting" | "exchanging" | "saving" | "cancelling"
        )
    }
}
struct Session {
    status: Mutex<LoginStatus>,
    cancel: AtomicBool,
}
static SESSIONS: OnceLock<Mutex<BTreeMap<String, Arc<Session>>>> = OnceLock::new();
fn sessions() -> &'static Mutex<BTreeMap<String, Arc<Session>>> {
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}
struct Options {
    ports: Vec<u16>,
    issuer: String,
    timeout: Duration,
    open_browser: bool,
}

pub fn begin(input: LoginInput) -> Result<LoginStatus, String> {
    let platform: Arc<dyn PlatformAdapter> = Arc::from(current_platform());
    let mut rows = sessions().lock().map_err(|_| "登录状态不可用")?;
    if rows
        .values()
        .any(|s| s.status.lock().map(|v| v.pending()).unwrap_or(true))
    {
        return Err("已有 Codex 登录正在进行，请完成或取消后再新建。".into());
    }
    if rows.len() >= 16 {
        rows.clear();
    }
    let (session, status) = launch(
        platform,
        input,
        Options {
            ports: vec![1455, 1457],
            issuer: protocol::ISSUER.into(),
            timeout: Duration::from_secs(600),
            open_browser: true,
        },
    )?;
    rows.insert(status.session_id.clone(), session);
    Ok(status)
}
fn launch(
    platform: Arc<dyn PlatformAdapter>,
    input: LoginInput,
    options: Options,
) -> Result<(Arc<Session>, LoginStatus), String> {
    profile::validate_input(platform.as_ref(), &input)?;
    let client = crate::network::oauth_client(&platform.config_root())?;
    let listener = protocol::bind(&options.ports)?;
    let port = listener
        .local_addr()
        .map_err(|_| "无法读取登录端口")?
        .port();
    let redirect = format!("http://localhost:{port}/auth/callback");
    let verifier = protocol::random_secret();
    let state = protocol::random_secret();
    let url = protocol::authorize_url(&options.issuer, &redirect, &verifier, &state)?;
    let status = LoginStatus {
        session_id: uuid::Uuid::new_v4().to_string(),
        state: "waiting".into(),
        authorize_url: Some(url.clone()),
        message: "请在浏览器完成 Codex 官方授权；当前账号、API 和会话保持不变。".into(),
        profile: None,
    };
    let session = Arc::new(Session {
        status: Mutex::new(status.clone()),
        cancel: AtomicBool::new(false),
    });
    let worker = session.clone();
    std::thread::Builder::new()
        .name("cca-codex-oauth".into())
        .spawn(move || {
            let deadline = Instant::now() + options.timeout;
            if options.open_browser && !worker.cancel.load(Ordering::SeqCst) {
                if let Err(message) = protocol::open_browser(&url) {
                    if let Ok(mut status) = worker.status.lock() {
                        status.message = message;
                    }
                }
            }
            let result = (|| -> Result<serde_json::Value, LoginError> {
                let code = protocol::wait_callback(&listener, &state, &worker.cancel, deadline)?;
                {
                    let mut status = worker
                        .status
                        .lock()
                        .map_err(|_| LoginError::Failed("登录状态不可用".into()))?;
                    if worker.cancel.load(Ordering::SeqCst) {
                        return Err(LoginError::Cancelled);
                    }
                    status.state = "exchanging".into();
                    status.authorize_url = None;
                    status.message = "已收到浏览器回调，正在验证并交换账号凭据。".into();
                }
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| LoginError::Failed("无法启动授权网络任务".into()))?;
                runtime.block_on(async {
                    let operation = Box::pin(protocol::exchange(
                        &client,
                        &options.issuer,
                        &redirect,
                        &verifier,
                        &code,
                    ));
                    let interrupted = Box::pin(async {
                        loop {
                            if worker.cancel.load(Ordering::SeqCst) {
                                return LoginError::Cancelled;
                            }
                            if Instant::now() >= deadline {
                                return LoginError::TimedOut;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    });
                    match futures_util::future::select(operation, interrupted).await {
                        futures_util::future::Either::Left((result, _)) => {
                            result.map_err(LoginError::Failed)
                        }
                        futures_util::future::Either::Right((error, _)) => Err(error),
                    }
                })
            })();
            // Release the loopback port before publishing a terminal state.
            drop(listener);
            if let Ok(mut status) = worker.status.lock() {
                let result = if worker.cancel.load(Ordering::SeqCst) {
                    Err(LoginError::Cancelled)
                } else if Instant::now() >= deadline {
                    Err(LoginError::TimedOut)
                } else {
                    result
                };
                let saved = result.and_then(|auth| {
                    // Cancellation and commit use the same lock: no cancelled task can save later.
                    status.state = "saving".into();
                    status.message = "正在保存到系统凭据库。".into();
                    profile::save(platform.as_ref(), &input, &auth).map_err(LoginError::Failed)
                });
                status.authorize_url = None;
                match saved {
                    Ok(record) => {
                        status.state = "completed".into();
                        status.message = "Codex 账号已保存；尚未改变当前客户端路由。".into();
                        status.profile = Some(record);
                    }
                    Err(LoginError::Cancelled) => {
                        status.state = "cancelled".into();
                        status.message = "登录已取消，现有账号、API 与会话未改变。".into();
                    }
                    Err(LoginError::TimedOut) => {
                        status.state = "error".into();
                        status.message =
                            "浏览器授权等待超时，现有账号未改变。请重新开始登录。".into();
                    }
                    Err(LoginError::Failed(message)) => {
                        status.state = "error".into();
                        status.message = message;
                    }
                }
            }
        })
        .map_err(|_| "无法启动 Codex 登录任务")?;
    Ok((session, status))
}
fn find(id: &str) -> Result<Arc<Session>, String> {
    sessions()
        .lock()
        .map_err(|_| "登录状态不可用")?
        .get(id)
        .cloned()
        .ok_or_else(|| "此登录已结束或过期，请重新开始。".into())
}
pub fn poll(session_id: String) -> Result<LoginStatus, String> {
    let session = find(&session_id)?;
    let status = session.status.lock().map_err(|_| "登录状态不可用")?.clone();
    Ok(status)
}
fn cancel_session(session: &Session) -> Result<LoginStatus, String> {
    let mut status = session.status.lock().map_err(|_| "登录状态不可用")?;
    if status.pending() {
        session.cancel.store(true, Ordering::SeqCst);
        status.state = "cancelling".into();
        status.authorize_url = None;
        status.message = "正在取消登录并释放回调端口；不会切换账号。".into();
    }
    Ok(status.clone())
}
pub fn cancel(session_id: String) -> Result<LoginStatus, String> {
    cancel_session(find(&session_id)?.as_ref())
}
pub fn cancel_all() -> bool {
    let values = sessions()
        .lock()
        .map(|rows| rows.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut cancelled = false;
    for session in values {
        if let Ok(status) = cancel_session(&session) {
            cancelled |= status.state == "cancelling";
        }
    }
    cancelled
}
