//! Native Antigravity browser authorization, completed state, and owned-process validation.
mod api;
pub(crate) mod activation;
#[cfg(test)]
mod network_tests;
pub(crate) mod discovery;
mod headless;
mod profile;
pub(crate) mod state;
#[cfg(test)]
mod tests;
use crate::{
    codex_accounts::protocol::{self, LoginError},
    core::ProfileRecord,
    platform::{current_platform, PlatformAdapter},
};
pub use profile::LoginInput;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread::JoinHandle,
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
        !matches!(self.state.as_str(), "completed" | "cancelled" | "error")
    }
}
struct Session {
    status: Mutex<LoginStatus>,
    cancel: AtomicBool,
    handle: Mutex<Option<JoinHandle<()>>>,
}
static SESSIONS: OnceLock<Mutex<BTreeMap<String, Arc<Session>>>> = OnceLock::new();
fn sessions() -> &'static Mutex<BTreeMap<String, Arc<Session>>> {
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}
struct Options {
    server: PathBuf,
    app_root: PathBuf,
    clients: discovery::Clients,
    endpoints: api::Endpoints,
    timeout: Duration,
    open_browser: bool,
    #[cfg(test)]
    validation: Option<Result<(), String>>,
}

pub fn begin(input: LoginInput) -> Result<LoginStatus, String> {
    let platform: Arc<dyn PlatformAdapter> = Arc::from(current_platform());
    let mut rows = sessions().lock().map_err(|_| "登录状态不可用")?;
    if rows
        .values()
        .any(|s| s.status.lock().map(|v| v.pending()).unwrap_or(true))
    {
        return Err("已有 Antigravity 授权正在进行，请完成或取消后再新建。".into());
    }
    if rows.len() >= 16 {
        rows.clear();
    }
    profile::validate(platform.as_ref(), &input)?;
    let server = discovery::discover(platform.as_ref())?;
    let clients = discovery::clients(&server)?;
    let app_root = crate::providers::antigravity_state::discover_app_root()
        .ok_or("请先启动一次 Antigravity 初始化数据目录，再添加账号。")?;
    let (session, status) = launch(
        platform,
        input,
        Options {
            server,
            app_root,
            clients,
            endpoints: api::Endpoints::default(),
            timeout: Duration::from_secs(600),
            open_browser: true,
            #[cfg(test)]
            validation: None,
        },
    )?;
    rows.insert(status.session_id.clone(), session);
    Ok(status)
}
fn progress(session: &Session, phase: &str, message: &str) -> Result<(), LoginError> {
    let mut status = session
        .status
        .lock()
        .map_err(|_| LoginError::Failed("登录状态不可用".into()))?;
    if session.cancel.load(Ordering::SeqCst) {
        return Err(LoginError::Cancelled);
    }
    status.state = phase.into();
    status.message = message.into();
    status.authorize_url = None;
    Ok(())
}
fn launch(
    platform: Arc<dyn PlatformAdapter>,
    input: LoginInput,
    options: Options,
) -> Result<(Arc<Session>, LoginStatus), String> {
    profile::validate(platform.as_ref(), &input)?;
    let client = crate::network::oauth_client(&platform.config_root())?;
    let listener = protocol::bind(&[0]).map_err(|_| "无法启动本机 Google 授权回调服务")?;
    let port = listener
        .local_addr()
        .map_err(|_| "无法读取授权回调端口")?
        .port();
    let redirect = format!("http://localhost:{port}/oauth-callback");
    let verifier = protocol::random_secret();
    let state = protocol::random_secret();
    let url = api::authorize_url(options.clients.primary()?, &redirect, &verifier, &state)?;
    let status = LoginStatus {
        session_id: uuid::Uuid::new_v4().to_string(),
        state: "waiting".into(),
        authorize_url: Some(url.clone()),
        message: "请在 Google 浏览器页面授权；当前 Antigravity 登录与会话保持不变。".into(),
        profile: None,
    };
    let session = Arc::new(Session {
        status: Mutex::new(status.clone()),
        cancel: AtomicBool::new(false),
        handle: Mutex::new(None),
    });
    let worker = session.clone();
    let handle=std::thread::Builder::new().name("cca-antigravity-oauth".into()).spawn(move||{
        let deadline=Instant::now()+options.timeout;
        if options.open_browser&&!worker.cancel.load(Ordering::SeqCst){if let Err(message)=protocol::open_browser(&url){if let Ok(mut s)=worker.status.lock(){s.message=message;}}}
        let result=(||->Result<(Value,crate::providers::antigravity_state::AntigravityCredentialBundle,BTreeMap<String,String>),LoginError>{
            let code=protocol::wait_callback_at(&listener,&state,&worker.cancel,deadline,"/oauth-callback")?;
            progress(&worker,"exchanging","已收到 Google 回调，正在交换并验证长期授权凭据。")?;
            let stage=headless::Staging::new(&platform.config_root()).map_err(LoginError::Failed)?;
            let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_|LoginError::Failed("无法启动原生授权网络任务".into()))?;
            let result=runtime.block_on(async{
                let operation=Box::pin(async{
                    let mut token=api::exchange_and_refresh(&client,&options.endpoints,&options.clients,&redirect,&verifier,&code).await.map_err(LoginError::Failed)?;
                    progress(&worker,"account_state","正在读取 Google 账号与 Code Assist 状态。")?;
                    let(user,assist)=api::account_state(&client,&options.endpoints,&token).await.map_err(LoginError::Failed)?;
                    let path=options.app_root.join("User/settings.json");
                    let native=crate::native_files::json(crate::native_files::read(&path).map_err(LoginError::Failed)?.as_deref()).map_err(LoginError::Failed)?;
                    let(gcp,projects)=state::projects(&native,&assist).map_err(LoginError::Failed)?;
                    token["is_gcp_tos"]=Value::Bool(gcp);token["isGcpTos"]=Value::Bool(gcp);
                    let cascade=state::reference_cascade(&options.app_root);
                    let bundle=state::bundle(&user,&assist,&token,cascade.as_deref()).map_err(LoginError::Failed)?;
                    progress(&worker,"validating","正在独立后台进程验证认证可用性和账号身份；不会切换当前客户端。")?;
                    #[cfg(test)]
                    let validation=if let Some(result)=&options.validation{result.clone()}else{headless::validate(platform.clone(),&options.server,&stage,&token,state::email(&user).map_err(LoginError::Failed)?,&projects).await};
                    #[cfg(not(test))]
                    let validation=headless::validate(platform.clone(),&options.server,&stage,&token,state::email(&user).map_err(LoginError::Failed)?,&projects).await;
                    validation.map_err(LoginError::Failed)?;
                    Ok((user,bundle,projects))
                });
                let interrupted=Box::pin(async{loop{if worker.cancel.load(Ordering::SeqCst){return LoginError::Cancelled;}if Instant::now()>=deadline{return LoginError::TimedOut;}tokio::time::sleep(Duration::from_millis(50)).await;}});
                match futures_util::future::select(operation,interrupted).await{futures_util::future::Either::Left((result,_))=>result,futures_util::future::Either::Right((error,_))=>Err(error)}
            });
            stage.cleanup().map_err(LoginError::Failed)?;result
        })();
        drop(listener);
        if let Ok(mut status)=worker.status.lock(){
            let result=if worker.cancel.load(Ordering::SeqCst){Err(LoginError::Cancelled)}else if Instant::now()>=deadline{Err(LoginError::TimedOut)}else{result};
            let saved=result.and_then(|(user,bundle,projects)|{status.state="saving".into();profile::save(platform.as_ref(),&input,&user,&bundle,&projects).map_err(LoginError::Failed)});
            status.authorize_url=None;
            match saved{
                Ok(record)=>{status.state="completed".into();status.message="Antigravity 账号已完成后台认证并保存；双击列表可切换，当前客户端未改变。".into();status.profile=Some(record);},
                Err(LoginError::Cancelled)=>{status.state="cancelled".into();status.message="授权已取消，回调和后台验证已停止，现有账号未改变。".into();},
                Err(LoginError::TimedOut)=>{status.state="error".into();status.message="授权或后台验证超时，未保存不完整账号。".into();},
                Err(LoginError::Failed(error))=>{status.state="error".into();status.message=error;},
            }
        }
    }).map_err(|_|"无法启动 Antigravity 原生授权任务")?;
    *session.handle.lock().map_err(|_| "授权任务状态不可用")? = Some(handle);
    Ok((session, status))
}
fn find(id: &str) -> Result<Arc<Session>, String> {
    sessions()
        .lock()
        .map_err(|_| "登录状态不可用")?
        .get(id)
        .cloned()
        .ok_or_else(|| "此授权任务已过期，请重新开始".into())
}
pub fn poll(session_id: String) -> Result<LoginStatus, String> {
    let session = find(&session_id)?;
    let result = session.status.lock().map_err(|_| "登录状态不可用")?.clone();
    Ok(result)
}
fn cancel_session(session: &Session) -> Result<LoginStatus, String> {
    let mut status = session.status.lock().map_err(|_| "登录状态不可用")?;
    if status.pending() {
        session.cancel.store(true, Ordering::SeqCst);
        status.state = "cancelling".into();
        status.authorize_url = None;
        status.message = "正在取消授权并清理独立验证进程。".into();
    }
    Ok(status.clone())
}
pub fn cancel(session_id: String) -> Result<LoginStatus, String> {
    cancel_session(find(&session_id)?.as_ref())
}
pub fn shutdown() {
    let values = sessions()
        .lock()
        .map(|s| s.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    for s in &values {
        let _ = cancel_session(s);
    }
    for s in values {
        if let Ok(mut slot) = s.handle.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
    }
}
