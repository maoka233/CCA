//! UI-only desktop activation. Headless configuration commands retain their old semantics.
use crate::{
    core::{
        operation::{OperationPhase, OperationState},
        OperationEvent,
    },
    platform::PlatformAdapter,
};
use std::time::{Duration, Instant};

pub(crate) fn stop_exact_client(
    platform: &dyn PlatformAdapter,
    client: &crate::platform::ClientInstall,
    settle_timeout: Duration,
) -> Result<bool, String> {
    let initial = platform
        .client_process_ids(client)
        .map_err(|e| e.to_string())?;
    let was_running = !initial.is_empty();
    let mut last_stop_error = None;
    // Electron children can disappear as their parent exits. Re-check each PID,
    // then use observed process termination, not taskkill's exit code alone.
    for pid in initial {
        if !platform
            .client_process_ids(client)
            .map_err(|e| e.to_string())?
            .contains(&pid)
        {
            continue;
        }
        if let Err(error) = platform.stop_process_tree(pid) {
            last_stop_error = Some(error.to_string());
        }
    }
    let until = Instant::now() + settle_timeout;
    loop {
        if platform
            .client_process_ids(client)
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            return Ok(was_running);
        }
        if Instant::now() >= until {
            return Err(match last_stop_error {
                Some(error) => format!("Codex 退出请求后仍在运行，原路由未修改：{error}"),
                None => "等待 Codex 退出超时，原路由未修改。".into(),
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn switch_codex(
    platform: &dyn PlatformAdapter,
    apply: impl FnOnce() -> Result<Vec<OperationEvent>, String>,
) -> Result<Vec<OperationEvent>, String> {
    let client = platform
        .discover_client(&["Codex", "ChatGPT"])
        .map_err(|e| e.to_string())?
        .filter(|client| client.launchable)
        .ok_or(
            "未找到可启动的 Codex 桌面客户端。只检测到 CLI 时不会误启动命令行程序；原路由未修改。",
        )?;
    let was_running = stop_exact_client(platform, &client, Duration::from_secs(10))?;
    let mut events = match apply() {
        Ok(events) => events,
        Err(error) => {
            if was_running {
                let _ = platform.launch(&client.executable, &[]);
            }
            return Err(error);
        }
    };
    platform
        .launch(&client.executable, &[])
        .map_err(|e| format!("路由已写入，但 Codex 客户端启动失败：{e}"))?;
    let until = Instant::now() + Duration::from_secs(15);
    while platform
        .client_process_ids(&client)
        .map_err(|e| e.to_string())?
        .is_empty()
    {
        if Instant::now() >= until {
            return Err(
                "路由已写入并发出启动请求，但未检测到 Codex 桌面进程。请检查客户端安装。".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let id = events
        .last()
        .map(|e| e.operation_id.clone())
        .unwrap_or_else(uuid::Uuid::new_v4);
    let count = events.len() as u32 + 1;
    // A started desktop process is not proof that every runtime route has been adopted.
    events.push(OperationEvent {
        operation_id: id,
        service: "codex".into(),
        phase: OperationPhase::Complete,
        state: OperationState::Succeeded,
        message: if was_running {
            "Codex 路由已应用，桌面客户端已重新启动；运行态由状态检测单独确认。"
        } else {
            "Codex 路由已应用，桌面客户端已启动；运行态由状态检测单独确认。"
        }
        .into(),
        cancellable: false,
        completed_steps: Some(count),
        total_steps: Some(count),
    });
    Ok(events)
}
