use std::{
    env, fs,
    net::TcpListener as StdTcpListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use axum::{
    body::{to_bytes, Body, Bytes},
    extract::State,
    http::{HeaderMap, Request, Response, StatusCode},
    routing::any,
    Router,
};
use futures_util::StreamExt;
use reqwest::Client;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

use crate::core::proxy::{CredentialProxy, ProxyError, ProxyLease, ProxyRequest};

const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 19170;
const HEALTH_PATH: &str = "/__codex_tool_speed_proxy__/health";
const REVISION: &str = "cca-rust-proxy-v1";
const KEY_ENV: &str = "CCA_NATIVE_PROXY_API_KEY";

const STRIP_HEADERS: &[&str] = &[
    "authorization",
    "cookie",
    "chatgpt-account-id",
    "openai-organization",
    "openai-project",
    "x-openai-actor-authorization",
    "x-openai-internal-codex-residency",
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
    "content-length",
];

#[derive(Clone)]
struct ProxyState {
    owner_id: String,
    upstream: String,
    fingerprint: String,
    api_key: String,
    codex_home: PathBuf,
    client: Client,
}

pub struct NativeCredentialProxy {
    codex_home: PathBuf,
}

impl NativeCredentialProxy {
    pub fn new(codex_home: PathBuf) -> Self {
        Self { codex_home }
    }

    fn runtime_root(&self) -> PathBuf {
        self.codex_home.join("codex_tool_speed_proxy")
    }

    fn assignment_path(&self, owner: &str) -> PathBuf {
        self.runtime_root().join(format!("owner-{owner}.json"))
    }

    fn select_port(&self, owner: &str) -> Result<u16, ProxyError> {
        if let Ok(bytes) = fs::read(self.assignment_path(owner)) {
            if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(port) = value.get("listen_port").and_then(Value::as_u64) {
                    if port <= u16::MAX as u64 {
                        let port = port as u16;
                        if let Some(observed) = health(port, Duration::from_millis(250)) {
                            if observed.get("implementation").and_then(Value::as_str)
                                == Some("rust-native")
                            {
                                return Ok(port);
                            }
                        } else if port_available(port) {
                            return Ok(port);
                        }
                    }
                }
            }
        }
        (0..50u16)
            .map(|offset| DEFAULT_PORT + offset)
            .find(|port| port_available(*port))
            .ok_or_else(|| {
                ProxyError::Failed(
                    "no free loopback port available for native credential proxy".into(),
                )
            })
    }

    fn write_assignment(
        &self,
        request: &ProxyRequest<'_>,
        owner: &str,
        port: u16,
        proxy: &str,
        pid: Option<u32>,
    ) -> Result<(), ProxyError> {
        fs::create_dir_all(self.runtime_root()).map_err(io_error)?;
        let payload = serde_json::json!({
            "schema_version": 3,
            "implementation": "rust-native",
            "owner_id": owner,
            "profile": request.profile_id,
            "provider_id": request.provider_id,
            "listen_host": DEFAULT_HOST,
            "listen_port": port,
            "proxy_base_url": proxy,
            "upstream_base_url": normalize_base_url(request.upstream_base_url)?,
            "pid": pid,
        });
        fs::write(
            self.assignment_path(owner),
            serde_json::to_vec_pretty(&payload)
                .map_err(|error| ProxyError::Failed(error.to_string()))?,
        )
        .map_err(io_error)
    }
}

impl CredentialProxy for NativeCredentialProxy {
    fn ensure(&self, request: ProxyRequest<'_>) -> Result<ProxyLease, ProxyError> {
        let upstream = normalize_base_url(request.upstream_base_url)?;
        if upstream_is_cca_proxy(&upstream) {
            return Err(ProxyError::Failed("hybrid upstream already exposes a CCA credential-proxy health endpoint; refusing a proxy loop".into()));
        }
        let owner = owner_id(request.profile_id, request.provider_id);
        let fingerprint = auth_fingerprint(&owner, request.api_key);
        let port = self.select_port(&owner)?;
        let proxy_base_url = proxy_url(&upstream, port)?;

        if let Some(value) = health(port, Duration::from_millis(400)) {
            if health_matches(&value, &owner, &upstream, &fingerprint) {
                let pid = value.get("pid").and_then(Value::as_u64).map(|v| v as u32);
                self.write_assignment(&request, &owner, port, &proxy_base_url, pid)?;
                return Ok(ProxyLease {
                    owner_id: owner,
                    proxy_base_url,
                    upstream_base_url: upstream,
                    pid,
                    reused: true,
                });
            }
            return Err(ProxyError::Failed(format!(
                "loopback port {port} is occupied by a different CCA proxy owner/credential"
            )));
        }
        if !port_available(port) {
            return Err(ProxyError::Failed(format!(
                "loopback port {port} is occupied and has no verifiable CCA proxy health endpoint"
            )));
        }

        let exe = env::current_exe().map_err(io_error)?;
        let mut command = Command::new(exe);
        command
            .arg("credential-proxy-server")
            .arg("--owner")
            .arg(&owner)
            .arg("--upstream")
            .arg(&upstream)
            .arg("--port")
            .arg(port.to_string())
            .arg("--codex-home")
            .arg(&self.codex_home)
            .env(KEY_ENV, request.api_key)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command.spawn().map_err(|error| {
            ProxyError::Failed(format!("failed to start native credential proxy: {error}"))
        })?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = child.try_wait().map_err(io_error)? {
                return Err(ProxyError::Failed(format!(
                    "native credential proxy exited before ready ({status})"
                )));
            }
            if let Some(value) = health(port, Duration::from_millis(300)) {
                if health_matches(&value, &owner, &upstream, &fingerprint) {
                    let pid = value
                        .get("pid")
                        .and_then(Value::as_u64)
                        .map(|v| v as u32)
                        .or(Some(child.id()));
                    self.write_assignment(&request, &owner, port, &proxy_base_url, pid)?;
                    return Ok(ProxyLease {
                        owner_id: owner,
                        proxy_base_url,
                        upstream_base_url: upstream,
                        pid,
                        reused: false,
                    });
                }
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                return Err(ProxyError::Failed(
                    "native credential proxy did not become ready".into(),
                ));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn probe(&self, request: ProxyRequest<'_>) -> Result<Option<ProxyLease>, ProxyError> {
        let upstream = normalize_base_url(request.upstream_base_url)?;
        let owner = owner_id(request.profile_id, request.provider_id);
        let bytes = match fs::read(self.assignment_path(&owner)) {
            Ok(bytes) => bytes,
            Err(_) => return Ok(None),
        };
        let assignment: Value =
            serde_json::from_slice(&bytes).map_err(|e| ProxyError::Failed(e.to_string()))?;
        let port = assignment
            .get("listen_port")
            .and_then(Value::as_u64)
            .and_then(|v| u16::try_from(v).ok());
        let Some(port) = port else {
            return Ok(None);
        };
        let fingerprint = auth_fingerprint(&owner, request.api_key);
        let Some(value) = health(port, Duration::from_millis(350)) else {
            return Ok(None);
        };
        if !health_matches(&value, &owner, &upstream, &fingerprint) {
            return Ok(None);
        }
        Ok(Some(ProxyLease {
            owner_id: owner,
            proxy_base_url: proxy_url(&upstream, port)?,
            upstream_base_url: upstream,
            pid: value.get("pid").and_then(Value::as_u64).map(|v| v as u32),
            reused: true,
        }))
    }
}

pub fn run_server_from_args(args: &[String]) -> Option<i32> {
    if args.get(1).map(String::as_str) != Some("credential-proxy-server") {
        return None;
    }
    let mut owner = None;
    let mut upstream = None;
    let mut port = None;
    let mut codex_home = None;
    let mut index = 2;
    while index + 1 < args.len() {
        match args[index].as_str() {
            "--owner" => owner = Some(args[index + 1].clone()),
            "--upstream" => upstream = Some(args[index + 1].clone()),
            "--port" => port = args[index + 1].parse::<u16>().ok(),
            "--codex-home" => codex_home = Some(PathBuf::from(&args[index + 1])),
            _ => {}
        }
        index += 2;
    }
    let key = env::var(KEY_ENV).unwrap_or_default();
    let (Some(owner), Some(upstream), Some(port), Some(codex_home)) =
        (owner, upstream, port, codex_home)
    else {
        eprintln!("credential-proxy-server requires --owner --upstream --port --codex-home");
        return Some(2);
    };
    if key.is_empty() {
        eprintln!("credential-proxy-server has no API key");
        return Some(2);
    }
    match run_server(owner, upstream, key, codex_home, port) {
        Ok(()) => Some(0),
        Err(error) => {
            eprintln!("{error}");
            Some(1)
        }
    }
}

fn run_server(
    owner: String,
    upstream: String,
    api_key: String,
    codex_home: PathBuf,
    port: u16,
) -> Result<(), String> {
    let fingerprint = auth_fingerprint(&owner, &api_key);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async move {
        let listener = TcpListener::bind((DEFAULT_HOST, port))
            .await
            .map_err(|e| e.to_string())?;
        let state = ProxyState {
            owner_id: owner,
            upstream,
            fingerprint,
            api_key,
            codex_home,
            client: Client::builder()
                .http2_adaptive_window(true)
                .build()
                .map_err(|e| e.to_string())?,
        };
        let app = Router::new().fallback(any(proxy_handler)).with_state(state);
        axum::serve(listener, app).await.map_err(|e| e.to_string())
    })
}

async fn proxy_handler(State(state): State<ProxyState>, request: Request<Body>) -> Response<Body> {
    if request.uri().path() == HEALTH_PATH {
        let body = serde_json::json!({
            "ok": true,
            "implementation": "rust-native",
            "revision": REVISION,
            "owner_id": state.owner_id,
            "upstream_base_url": state.upstream,
            "upstream_auth_fingerprint": state.fingerprint,
            "pid": std::process::id(),
        });
        return json_response(StatusCode::OK, body);
    }
    let (parts, body) = request.into_parts();
    let target = match target_url(&state.upstream, &parts.uri.to_string()) {
        Ok(value) => value,
        Err(error) => return text_response(StatusCode::BAD_REQUEST, error),
    };
    let mut builder = state.client.request(parts.method.clone(), &target);
    for (name, value) in &parts.headers {
        if !STRIP_HEADERS
            .iter()
            .any(|blocked| name.as_str().eq_ignore_ascii_case(blocked))
        {
            builder = builder.header(name, value);
        }
    }
    builder = builder.header("authorization", format!("Bearer {}", state.api_key));

    let mut compact = false;
    if parts.method == axum::http::Method::POST {
        match to_bytes(body, 32 * 1024 * 1024).await {
            Ok(bytes) => {
                let (rewritten, is_compact) =
                    align_compaction_body(&state.codex_home, &parts.headers, bytes.to_vec());
                compact = is_compact;
                builder = builder.body(rewritten);
            }
            Err(error) => return text_response(StatusCode::BAD_REQUEST, error.to_string()),
        }
    } else {
        let stream = body
            .into_data_stream()
            .map(|item| item.map_err(std::io::Error::other));
        builder = builder.body(reqwest::Body::wrap_stream(stream));
    }

    let response = match builder.send().await {
        Ok(response) => response,
        Err(error) => return text_response(StatusCode::BAD_GATEWAY, error.to_string()),
    };
    let status = response.status();
    let headers = response.headers().clone();

    if is_models_target(&target) {
        let raw = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(error) => return text_response(StatusCode::BAD_GATEWAY, error.to_string()),
        };
        let body = inject_models_payload(&raw).unwrap_or_else(|| raw.to_vec());
        return response_with_headers(status, &headers, Body::from(body));
    }

    let content_type = headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if compact && content_type.contains("text/event-stream") {
        let stream = filtered_compaction_stream(response.bytes_stream());
        return response_with_headers(status, &headers, Body::from_stream(stream));
    }

    let stream = response
        .bytes_stream()
        .map(|item| item.map_err(std::io::Error::other));
    response_with_headers(status, &headers, Body::from_stream(stream))
}

fn response_with_headers(status: StatusCode, headers: &HeaderMap, body: Body) -> Response<Body> {
    let mut outgoing = Response::builder().status(status);
    for (name, value) in headers {
        if !STRIP_HEADERS
            .iter()
            .any(|blocked| name.as_str().eq_ignore_ascii_case(blocked))
        {
            outgoing = outgoing.header(name, value);
        }
    }
    outgoing.body(body).unwrap_or_else(|_| {
        text_response(StatusCode::BAD_GATEWAY, "failed to build proxy response")
    })
}

fn text_response(status: StatusCode, message: impl Into<String>) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Body::from(message.into()))
        .unwrap()
}

fn json_response(status: StatusCode, value: Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}

fn is_models_target(target: &str) -> bool {
    reqwest::Url::parse(target)
        .ok()
        .is_some_and(|url| url.path().trim_end_matches('/').ends_with("/models"))
}

fn inject_models_payload(raw: &[u8]) -> Option<Vec<u8>> {
    let mut payload: Value = serde_json::from_slice(raw).ok()?;
    let items = if let Some(items) = payload.get_mut("data").and_then(Value::as_array_mut) {
        items
    } else if let Some(items) = payload.get_mut("models").and_then(Value::as_array_mut) {
        items
    } else if let Some(items) = payload.as_array_mut() {
        items
    } else {
        return None;
    };
    for item in items {
        let Some(object) = item.as_object_mut() else {
            continue;
        };
        let model = ["id", "model", "name"]
            .into_iter()
            .find_map(|key| object.get(key).and_then(Value::as_str))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !(model.starts_with("gpt-") || model.starts_with("chatgpt-")) {
            continue;
        }
        for key in ["service_tiers", "serviceTiers"] {
            let tiers = object
                .entry(key)
                .or_insert_with(|| Value::Array(Vec::new()));
            if !tiers.is_array() {
                *tiers = Value::Array(Vec::new());
            }
            let array = tiers.as_array_mut().unwrap();
            let has_priority = array.iter().any(|value| {
                value
                    .as_str()
                    .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "priority" | "fast"))
                    || value
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|v| v.eq_ignore_ascii_case("priority"))
            });
            if !has_priority {
                array.push(serde_json::json!({
                    "id": "priority",
                    "name": "Fast",
                    "description": "1.5x speed, increased usage"
                }));
            }
        }
        for key in ["additional_speed_tiers", "additionalSpeedTiers"] {
            let tiers = object
                .entry(key)
                .or_insert_with(|| Value::Array(Vec::new()));
            if !tiers.is_array() {
                *tiers = Value::Array(Vec::new());
            }
            let array = tiers.as_array_mut().unwrap();
            if !array.iter().any(|value| {
                value
                    .as_str()
                    .is_some_and(|v| v.eq_ignore_ascii_case("fast"))
            }) {
                array.push(Value::String("fast".into()));
            }
        }
        for key in ["default_service_tier", "defaultServiceTier"] {
            if !object
                .get(key)
                .is_some_and(|value| value.as_str().is_some_and(|value| !value.trim().is_empty()))
            {
                object.insert(key.into(), Value::String("priority".into()));
            }
        }
    }
    serde_json::to_vec(&payload).ok()
}

fn align_compaction_body(codex_home: &Path, headers: &HeaderMap, body: Vec<u8>) -> (Vec<u8>, bool) {
    let Ok(mut payload) = serde_json::from_slice::<Value>(&body) else {
        return (body, false);
    };
    let Some(object) = payload.as_object_mut() else {
        return (body, false);
    };
    let metadata = turn_metadata(headers, object);
    if !is_compaction_metadata(&metadata, &body) {
        return (body, false);
    }
    let thread_id = metadata
        .get("thread_id")
        .or_else(|| metadata.get("session_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            object
                .get("prompt_cache_key")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    if let Some(thread_id) = thread_id {
        if let Some(selected_model) = latest_applied_thread_model(codex_home, &thread_id) {
            if object.get("model").and_then(Value::as_str) != Some(selected_model.as_str()) {
                object.insert("model".into(), Value::String(selected_model));
            }
        }
    }
    (serde_json::to_vec(&payload).unwrap_or(body), true)
}

fn turn_metadata(
    headers: &HeaderMap,
    payload: &serde_json::Map<String, Value>,
) -> serde_json::Map<String, Value> {
    let mut metadata = serde_json::Map::new();
    if let Some(raw) = headers
        .get("x-codex-turn-metadata")
        .and_then(|v| v.to_str().ok())
    {
        if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(raw) {
            metadata.extend(object);
        }
    }
    if let Some(client) = payload.get("client_metadata").and_then(Value::as_object) {
        if let Some(raw) = client.get("x-codex-turn-metadata").and_then(Value::as_str) {
            if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(raw) {
                metadata.extend(object);
            }
        }
        for key in ["thread_id", "session_id", "turn_id"] {
            if let Some(value) = client
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                metadata.insert(key.into(), Value::String(value.into()));
            }
        }
    }
    metadata
}

fn is_compaction_metadata(metadata: &serde_json::Map<String, Value>, body: &[u8]) -> bool {
    if metadata
        .get("request_kind")
        .and_then(Value::as_str)
        .is_some_and(|value| value.eq_ignore_ascii_case("compaction"))
    {
        return true;
    }
    if metadata
        .get("compaction")
        .and_then(Value::as_object)
        .and_then(|value| value.get("phase"))
        .and_then(Value::as_str)
        .is_some_and(|value| value.replace('-', "_").eq_ignore_ascii_case("pre_turn"))
    {
        return true;
    }
    body.windows(b"CONTEXT CHECKPOINT COMPACTION".len())
        .any(|window| window == b"CONTEXT CHECKPOINT COMPACTION")
}

fn latest_applied_thread_model(codex_home: &Path, thread_id: &str) -> Option<String> {
    let rollout = find_rollout_path(codex_home, thread_id)?;
    let text = fs::read_to_string(rollout).ok()?;
    let mut latest = None;
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("event_msg") {
            continue;
        }
        let Some(payload) = value.get("payload").and_then(Value::as_object) else {
            continue;
        };
        if payload.get("type").and_then(Value::as_str) != Some("thread_settings_applied") {
            continue;
        }
        let Some(settings) = payload.get("thread_settings").and_then(Value::as_object) else {
            continue;
        };
        latest = settings
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                settings
                    .get("collaboration_mode")
                    .and_then(Value::as_object)
                    .and_then(|value| value.get("settings"))
                    .and_then(Value::as_object)
                    .and_then(|value| value.get("model"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
            .or(latest);
    }
    latest
}

fn find_rollout_path(codex_home: &Path, thread_id: &str) -> Option<PathBuf> {
    let mut dbs = Vec::new();
    for root in [codex_home.to_path_buf(), codex_home.join("sqlite")] {
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .is_some_and(|name| name.starts_with("state") && name.ends_with(".sqlite"))
                {
                    dbs.push(path);
                }
            }
        }
    }
    dbs.sort();
    dbs.reverse();
    for db in dbs {
        let Ok(connection) = Connection::open_with_flags(
            &db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            continue;
        };
        let result = connection.query_row(
            "select rollout_path from threads where id=?1 limit 1",
            [thread_id],
            |row| row.get::<_, String>(0),
        );
        if let Ok(path) = result {
            let path = PathBuf::from(path);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    for root in [
        codex_home.join("sessions"),
        codex_home.join("archived_sessions"),
    ] {
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file()
                    && path
                        .file_name()
                        .and_then(|v| v.to_str())
                        .is_some_and(|name| name.contains(thread_id) && name.ends_with(".jsonl"))
                {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn filtered_compaction_stream<S>(
    mut source: S,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>>
where
    S: futures_util::Stream<Item = Result<Bytes, reqwest::Error>> + Unpin + Send + 'static,
{
    async_stream::try_stream! {
        let mut buffer = Vec::new();
        while let Some(chunk) = source.next().await {
            buffer.extend_from_slice(&chunk.map_err(std::io::Error::other)?);
            while let Some((end, delimiter_len)) = next_sse_block(&buffer) {
                let block = buffer.drain(..end + delimiter_len).collect::<Vec<_>>();
                if should_forward_compaction_block(&block) {
                    yield Bytes::from(block);
                }
            }
        }
        if !buffer.is_empty() && should_forward_compaction_block(&buffer) {
            yield Bytes::from(buffer);
        }
    }
}

fn next_sse_block(bytes: &[u8]) -> Option<(usize, usize)> {
    if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
        return Some((index, 4));
    }
    bytes
        .windows(2)
        .position(|window| window == b"\n\n")
        .map(|index| (index, 2))
}

fn should_forward_compaction_block(block: &[u8]) -> bool {
    let mut data = Vec::new();
    for line in block.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(value) = line.strip_prefix(b"data:") {
            if !data.is_empty() {
                data.push(b'\n');
            }
            data.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
        }
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&data) else {
        return true;
    };
    let Some(event_type) = payload.get("type").and_then(Value::as_str) else {
        return true;
    };
    if event_type.ends_with(".delta") {
        return false;
    }
    !matches!(
        event_type,
        "response.output_item.added"
            | "response.content_part.added"
            | "response.content_part.done"
            | "response.output_text.done"
            | "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done"
            | "response.reasoning_summary_text.done"
    )
}

fn normalize_base_url(value: &str) -> Result<String, ProxyError> {
    let value = value.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(value).map_err(|e| ProxyError::Failed(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(ProxyError::Failed(
            "upstream base URL must start with http:// or https://".into(),
        ));
    }
    Ok(value.into())
}

fn target_url(upstream: &str, incoming: &str) -> Result<String, String> {
    let base = reqwest::Url::parse(upstream).map_err(|e| e.to_string())?;
    let incoming =
        reqwest::Url::parse(&format!("http://local{incoming}")).map_err(|e| e.to_string())?;
    let base_path = base.path().trim_end_matches('/');
    let request_path = incoming.path();
    let suffix = if !base_path.is_empty() && request_path == base_path {
        ""
    } else if !base_path.is_empty() && request_path.starts_with(&format!("{base_path}/")) {
        &request_path[base_path.len()..]
    } else {
        request_path
    };
    let path = format!("{base_path}{suffix}");
    let mut target = base.clone();
    target.set_path(if path.is_empty() { "/" } else { &path });
    target.set_query(incoming.query());
    Ok(target.to_string())
}

fn proxy_url(upstream: &str, port: u16) -> Result<String, ProxyError> {
    let url = reqwest::Url::parse(upstream).map_err(|e| ProxyError::Failed(e.to_string()))?;
    let path = url.path().trim_end_matches('/');
    Ok(format!("http://{DEFAULT_HOST}:{port}{path}"))
}

fn owner_id(profile_id: &str, provider_id: &str) -> String {
    digest_prefix(format!("codex-speed-proxy-v2\0{profile_id}\0{provider_id}").as_bytes())
}

fn auth_fingerprint(owner: &str, key: &str) -> String {
    digest_prefix(format!("codex-speed-proxy-auth-v1\0{owner}\0{key}").as_bytes())
}

fn digest_prefix(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn port_available(port: u16) -> bool {
    StdTcpListener::bind((DEFAULT_HOST, port)).is_ok()
}

fn upstream_is_cca_proxy(upstream: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(upstream) else {
        return false;
    };
    if !matches!(url.host_str(), Some("127.0.0.1") | Some("localhost")) {
        return false;
    }
    let Some(port) = url.port_or_known_default() else {
        return false;
    };
    health(port, Duration::from_millis(200)).is_some()
}

fn health(port: u16, timeout: Duration) -> Option<Value> {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    let addr = format!("{DEFAULT_HOST}:{port}").parse().ok()?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    stream.write_all(format!("GET {HEALTH_PATH} HTTP/1.1\r\nHost: {DEFAULT_HOST}:{port}\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).ok()?;
    let response = String::from_utf8(bytes).ok()?;
    let (_, body) = response.split_once("\r\n\r\n")?;
    serde_json::from_str(body.trim()).ok()
}

fn health_matches(value: &Value, owner: &str, upstream: &str, fingerprint: &str) -> bool {
    value.get("ok").and_then(Value::as_bool) == Some(true)
        && value.get("implementation").and_then(Value::as_str) == Some("rust-native")
        && value.get("revision").and_then(Value::as_str) == Some(REVISION)
        && value.get("owner_id").and_then(Value::as_str) == Some(owner)
        && value.get("upstream_base_url").and_then(Value::as_str) == Some(upstream)
        && value
            .get("upstream_auth_fingerprint")
            .and_then(Value::as_str)
            == Some(fingerprint)
}

fn io_error(error: std::io::Error) -> ProxyError {
    ProxyError::Failed(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_and_auth_are_stable_and_scoped() {
        assert_eq!(owner_id("a", "b"), owner_id("a", "b"));
        assert_ne!(owner_id("a", "b"), owner_id("c", "b"));
        let owner = owner_id("a", "b");
        assert_ne!(
            auth_fingerprint(&owner, "k1"),
            auth_fingerprint(&owner, "k2")
        );
    }

    #[test]
    fn target_preserves_upstream_prefix_without_duplication() {
        assert_eq!(
            target_url("https://example.com/v1", "/v1/responses?x=1").unwrap(),
            "https://example.com/v1/responses?x=1"
        );
        assert_eq!(
            target_url("https://example.com/v1", "/responses").unwrap(),
            "https://example.com/v1/responses"
        );
    }

    #[test]
    fn model_list_injects_fast_tier_only_for_supported_models() {
        let raw = br#"{"data":[{"id":"gpt-5"},{"id":"other-model"}]}"#;
        let result = inject_models_payload(raw).unwrap();
        let payload: Value = serde_json::from_slice(&result).unwrap();
        let gpt = &payload["data"][0];
        let other = &payload["data"][1];
        assert_eq!(gpt["default_service_tier"], "priority");
        assert!(gpt["service_tiers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "priority"));
        assert!(gpt["additional_speed_tiers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "fast"));
        assert!(other.get("default_service_tier").is_none());
    }

    #[test]
    fn compaction_rewrites_to_latest_applied_thread_model() {
        let root = std::env::temp_dir().join(format!("cca-native-proxy-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("sessions")).unwrap();
        let thread_id = "11111111-2222-3333-4444-555555555555";
        let rollout = root
            .join("sessions")
            .join(format!("rollout-{thread_id}.jsonl"));
        fs::write(
            &rollout,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"11111111-2222-3333-4444-555555555555\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"thread_settings_applied\",\"thread_settings\":{\"model\":\"gpt-5.9\"}}}\n"
            ),
        )
        .unwrap();
        let db = root.join("state_1.sqlite");
        let connection = Connection::open(&db).unwrap();
        connection
            .execute_batch("create table threads (id text, rollout_path text);")
            .unwrap();
        connection
            .execute(
                "insert into threads values (?1,?2)",
                rusqlite::params![thread_id, rollout.to_string_lossy().to_string()],
            )
            .unwrap();
        drop(connection);

        let headers = HeaderMap::new();
        let body = serde_json::to_vec(&serde_json::json!({
            "model": "gpt-old",
            "client_metadata": {
                "thread_id": thread_id,
                "x-codex-turn-metadata": "{\"request_kind\":\"compaction\"}"
            }
        }))
        .unwrap();
        let (rewritten, compact) = align_compaction_body(&root, &headers, body);
        assert!(compact);
        let payload: Value = serde_json::from_slice(&rewritten).unwrap();
        assert_eq!(payload["model"], "gpt-5.9");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn compaction_sse_filter_drops_deltas_and_keeps_completed() {
        let delta = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"x\"}\n\n";
        let added = b"data: {\"type\":\"response.output_item.added\"}\n\n";
        let completed = b"data: {\"type\":\"response.completed\"}\n\n";
        assert!(!should_forward_compaction_block(delta));
        assert!(!should_forward_compaction_block(added));
        assert!(should_forward_compaction_block(completed));
    }
}
