//! Antigravity popup retry task. Native thread/HTTP/CDP; no Python process or V1 root.
mod cdp;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
const SCRIPT: &str = include_str!("retry.js");
const STOP_SCRIPT: &str = r#"(() => { const task=window.__ccaAntigravityRetryV21; if(task?.stop) return task.stop(); if(window.__aiToolManagerAntigravityDomRetryClickerV20 || window.__aiToolManagerAntigravityTrafficRetryShieldV18) return 'legacy-reload-required'; return 'not-installed'; })()"#;
#[derive(Clone, Serialize)]
pub struct Status {
    pub enabled: bool,
    pub installed_targets: usize,
    pub cleanup_pending: bool,
    pub detail: String,
}
impl Default for Status {
    fn default() -> Self {
        Self {
            enabled: false,
            installed_targets: 0,
            cleanup_pending: false,
            detail: "Antigravity 重试处理已关闭。".into(),
        }
    }
}
struct Worker {
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<()>, Condvar)>,
    status: Arc<Mutex<Status>>,
    handle: Option<JoinHandle<()>>,
}
static WORKER: OnceLock<Mutex<Option<Worker>>> = OnceLock::new();
static LAST: OnceLock<Mutex<Status>> = OnceLock::new();
fn slot() -> &'static Mutex<Option<Worker>> {
    WORKER.get_or_init(|| Mutex::new(None))
}
fn last() -> &'static Mutex<Status> {
    LAST.get_or_init(|| Mutex::new(Status::default()))
}
fn set(status: &Arc<Mutex<Status>>, enabled: bool, count: usize, pending: bool, detail: &str) {
    if let Ok(mut s) = status.lock() {
        *s = Status {
            enabled,
            installed_targets: count,
            cleanup_pending: pending,
            detail: detail.into(),
        };
    }
}
fn port(root: &Path) -> Option<u16> {
    let bytes = std::fs::read(root.join("DevToolsActivePort")).ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    text.lines().next()?.trim().parse().ok().filter(|p| *p > 0)
}
async fn targets(client: &reqwest::Client, port: u16) -> Result<Vec<(String, String)>, String> {
    let mut response = client
        .get(format!("http://127.0.0.1:{port}/json/list"))
        .send()
        .await
        .map_err(|_| "无法连接 Antigravity 本机调试端口")?;
    if !response.status().is_success() {
        return Err("本机调试端口未返回页面列表。".into());
    }
    let mut body = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| "本机页面列表读取失败")? {
        if body.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err("本机页面列表超过大小限制。".into());
        }
        body.extend_from_slice(&chunk);
    }
    let rows: Value = serde_json::from_slice(&body).map_err(|_| "本机页面列表无效")?;
    let rows = rows.as_array().ok_or("本机页面列表不是数组")?;
    let mut out = vec![];
    for row in rows.iter().take(64) {
        if row["type"] != "page" {
            continue;
        }
        if let (Some(id), Some(url)) = (row["id"].as_str(), row["webSocketDebuggerUrl"].as_str()) {
            if cdp::checked_url(url, port).is_ok() {
                out.push((id.into(), url.into()));
            }
        }
    }
    Ok(out)
}
fn run(
    root: PathBuf,
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<()>, Condvar)>,
    status: Arc<Mutex<Status>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(_) => {
            set(&status, false, 0, false, "重试任务运行时初始化失败。");
            return;
        }
    };
    let client = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
    {
        Ok(c) => c,
        Err(_) => {
            set(&status, false, 0, false, "本机调试客户端初始化失败。");
            return;
        }
    };
    let mut known: BTreeMap<String, (u16, String)> = BTreeMap::new();
    let mut saw_legacy = false;
    while !stop.load(Ordering::SeqCst) {
        let observed = port(&root);
        if let Some(port) = observed {
            match runtime.block_on(targets(&client, port)) {
                Ok(rows) => {
                    let mut installed = 0;
                    let mut legacy = false;
                    let mut failed = false;
                    for (id, url) in rows {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        match cdp::evaluate(&url, port, SCRIPT) {
                            Ok(result)
                                if result == "installed" || result == "already-installed" =>
                            {
                                known.insert(id, (port, url));
                                installed += 1;
                            }
                            Ok(result) if result == "legacy-reload-required" => {
                                legacy = true;
                                saw_legacy = true;
                            }
                            _ => failed = true,
                        }
                    }
                    // Prune unreachable historic page IDs; each injected script also self-expires without heartbeats.
                    if known.len() > 64 {
                        known.clear();
                    }
                    set(
                        &status,
                        true,
                        installed,
                        false,
                        if legacy {
                            "检测到旧版无法卸载的重试脚本；请重启 Antigravity 后再启用。"
                        } else if installed > 0 {
                            "原生重试处理已在客户端页面生效。"
                        } else if failed {
                            "任务已开启，但页面脚本尚未确认生效；正在重试。"
                        } else {
                            "任务已开启，等待 Antigravity 页面。"
                        },
                    );
                }
                Err(_) => set(
                    &status,
                    true,
                    0,
                    false,
                    "任务已开启，等待 Antigravity 本机调试接口。",
                ),
            }
        } else {
            set(
                &status,
                true,
                0,
                false,
                "任务已开启，但未发现 DevToolsActivePort；尚未对客户端生效。",
            );
        }
        let (lock, condition) = &*wake;
        if let Ok(guard) = lock.lock() {
            let _ = condition.wait_timeout_while(guard, Duration::from_millis(500), |_| {
                !stop.load(Ordering::SeqCst)
            });
        }
    }
    let mut pending = saw_legacy;
    let deadline = Instant::now() + Duration::from_secs(6);
    for (_, (port, url)) in known {
        if Instant::now() >= deadline {
            pending = true;
            break;
        }
        match cdp::evaluate(&url, port, STOP_SCRIPT) {
            Ok(s) if s == "stopped" || s == "not-installed" => {}
            _ => pending = true,
        }
    }
    set(
        &status,
        false,
        0,
        pending,
        if saw_legacy {
            "原生任务已关闭；旧 V18/V20 脚本没有卸载接口，仍须重启 Antigravity 清除，未宣称其已停止。"
        } else if pending {
            "原生任务已关闭；部分页面未确认卸载，新脚本会在心跳失效后自动停止。"
        } else {
            "Antigravity 原生重试处理已关闭，页面观察器和定时器已清理。"
        },
    );
}
pub fn status() -> Status {
    if let Ok(guard) = slot().lock() {
        if let Some(worker) = guard.as_ref() {
            return worker.status.lock().map(|s| s.clone()).unwrap_or_default();
        }
    }
    last().lock().map(|s| s.clone()).unwrap_or_default()
}
pub fn toggle() -> Result<Status, String> {
    let mut guard = slot().lock().map_err(|_| "弹窗任务状态不可用")?;
    if let Some(mut worker) = guard.take() {
        worker.stop.store(true, Ordering::SeqCst);
        worker.wake.1.notify_all();
        if let Some(handle) = worker.handle.take() {
            let _ = handle.join();
        }
        let result = worker
            .status
            .lock()
            .map_err(|_| "弹窗任务状态不可用")?
            .clone();
        *last().lock().map_err(|_| "弹窗状态不可用")? = result.clone();
        return Ok(result);
    }
    let root = crate::providers::antigravity_state::discover_app_root()
        .ok_or("未找到 Antigravity 数据目录。")?;
    let status = Arc::new(Mutex::new(Status {
        enabled: true,
        installed_targets: 0,
        cleanup_pending: false,
        detail: "原生任务已开启，正在确认客户端页面。".into(),
    }));
    let stop = Arc::new(AtomicBool::new(false));
    let wake = Arc::new((Mutex::new(()), Condvar::new()));
    let task_stop = stop.clone();
    let task_wake = wake.clone();
    let task_status = status.clone();
    let handle = std::thread::Builder::new()
        .name("cca-ag-retry".into())
        .spawn(move || run(root, task_stop, task_wake, task_status))
        .map_err(|_| "无法创建原生重试任务")?;
    let initial = status.lock().map_err(|_| "弹窗任务状态不可用")?.clone();
    *guard = Some(Worker {
        stop,
        wake,
        status,
        handle: Some(handle),
    });
    Ok(initial)
}
pub fn stop_all() {
    if let Ok(mut guard) = slot().lock() {
        if let Some(mut worker) = guard.take() {
            worker.stop.store(true, Ordering::SeqCst);
            worker.wake.1.notify_all();
            if let Some(handle) = worker.handle.take() {
                let _ = handle.join();
            }
            if let (Ok(result), Ok(mut last)) = (worker.status.lock(), last().lock()) {
                *last = result.clone();
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_invalid_or_out_of_range_devtools_port_is_ignored() {
        let p = crate::native_test_support::TestPlatform::new();
        assert_eq!(port(&p.root), None);
        for text in ["0\n", "65536\n", "-1", "bad"] {
            p.write("DevToolsActivePort", text.as_bytes());
            assert_eq!(port(&p.root), None);
        }
        p.write("DevToolsActivePort", b"12345\n/devtools/browser/a");
        assert_eq!(port(&p.root), Some(12345));
    }
    #[test]
    fn script_has_stop_cleanup_heartbeat_and_no_request_rewriting() {
        assert!(SCRIPT.contains("observer.disconnect()"));
        assert!(SCRIPT.contains("clearInterval(interval)"));
        assert!(SCRIPT.contains("lastHeartbeat"));
        assert!(!SCRIPT.contains("fetch("));
        assert!(!SCRIPT.contains("XMLHttpRequest"));
        assert!(STOP_SCRIPT.contains("task.stop()"));
    }
    #[test]
    fn waiting_worker_cancels_and_joins_without_python_or_a_client() {
        let p = crate::native_test_support::TestPlatform::new();
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new((Mutex::new(()), Condvar::new()));
        let status = Arc::new(Mutex::new(Status::default()));
        let root = p.root.clone();
        let a = stop.clone();
        let b = wake.clone();
        let c = status.clone();
        let handle = std::thread::spawn(move || run(root, a, b, c));
        stop.store(true, Ordering::SeqCst);
        wake.1.notify_all();
        handle.join().unwrap();
        assert!(!status.lock().unwrap().enabled);
        assert!(!status.lock().unwrap().cleanup_pending);
    }
}
