use super::*;
use crate::{
    core::{secret, ProfileRepository},
    native_test_support::TestPlatform,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};

fn auth(user: &str, workspace: &str) -> Value {
    let claims = json!({"sub":user,"email":format!("{user}@example.invalid"),"https://api.openai.com/auth":{"chatgpt_account_id":workspace}});
    json!({"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"id_token":format!("e30.{}.sig",URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap())),"access_token":"synthetic-access-only","refresh_token":"synthetic-refresh-only","account_id":workspace}})
}
fn input(id: &str, replace: bool) -> LoginInput {
    LoginInput {
        id: id.into(),
        name: String::new(),
        replace,
    }
}
fn request(path: &str, port: u16) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n")
}
fn terminal(session: &Session) -> LoginStatus {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let status = session.status.lock().unwrap().clone();
        if !status.pending() {
            return status;
        }
        assert!(Instant::now() < end, "login task did not finish");
        thread::sleep(Duration::from_millis(10));
    }
}
fn send_callback(status: &LoginStatus, valid_state: bool) -> String {
    let url = reqwest::Url::parse(status.authorize_url.as_ref().unwrap()).unwrap();
    let pairs: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    let redirect = reqwest::Url::parse(&pairs["redirect_uri"]).unwrap();
    let port = redirect.port().unwrap();
    let state = if valid_state {
        pairs["state"].as_str()
    } else {
        "not-this-login"
    };
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .write_all(
            request(
                &format!("/auth/callback?state={state}&code=synthetic-code"),
                port,
            )
            .as_bytes(),
        )
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}
struct Reply {
    code: u16,
    body: String,
    delay: Duration,
    headers: String,
}
impl Reply {
    fn json(code: u16, value: Value) -> Self {
        Self {
            code,
            body: value.to_string(),
            delay: Duration::ZERO,
            headers: String::new(),
        }
    }
}
struct Endpoint {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}
impl Endpoint {
    fn new(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let handle = thread::spawn(move || {
            for reply in replies {
                let mut stream = loop {
                    if stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5))
                        }
                        Err(_) => return,
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_millis(100)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buf = [0u8; 4096];
                let mut needed = None;
                loop {
                    if stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    match stream.read(&mut buf) {
                        Ok(0) => return,
                        Ok(n) => bytes.extend_from_slice(&buf[..n]),
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) =>
                        {
                            continue
                        }
                        Err(_) => return,
                    }
                    if needed.is_none() {
                        if let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&bytes[..end]);
                            let len = head
                                .lines()
                                .filter_map(|l| l.split_once(':'))
                                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            needed = Some(end + 4 + len);
                        }
                    }
                    if needed.is_some_and(|n| bytes.len() >= n) {
                        break;
                    }
                }
                captured
                    .lock()
                    .unwrap()
                    .push(String::from_utf8(bytes).unwrap());
                let deadline = Instant::now() + reply.delay;
                while Instant::now() < deadline {
                    if stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                let response=format!("HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n{}",reply.code,reply.body.len(),reply.headers,reply.body);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self {
            url,
            requests,
            stop,
            handle: Some(handle),
        }
    }
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            handle.join().unwrap();
        }
    }
}
fn options(issuer: &str) -> Options {
    Options {
        ports: vec![0],
        issuer: issuer.into(),
        timeout: Duration::from_secs(4),
        open_browser: false,
    }
}
fn platform() -> Arc<TestPlatform> {
    let platform = Arc::new(TestPlatform::new());
    crate::network::save(
        &platform.config_root(),
        crate::network::NetworkSettings {
            mode: crate::network::ProxyMode::Direct,
            proxy_url: String::new(),
        },
    )
    .unwrap();
    platform
}

#[test]
fn pkce_matches_rfc7636_and_random_values_are_independent() {
    assert_eq!(
        protocol::challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    let a = protocol::random_secret();
    let b = protocol::random_secret();
    assert_ne!(a, b);
    assert!((43..=128).contains(&a.len()));
    assert!(a
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)));
}
#[test]
fn authorize_url_preserves_official_and_v1_parameters_without_the_verifier() {
    let url = protocol::authorize_url(
        protocol::ISSUER,
        "http://localhost:1455/auth/callback",
        "verifier-secret",
        "state-fixture",
    )
    .unwrap();
    let parsed = reqwest::Url::parse(&url).unwrap();
    let p: BTreeMap<_, _> = parsed.query_pairs().into_owned().collect();
    assert_eq!(parsed.host_str(), Some("auth.openai.com"));
    assert_eq!(p["scope"], protocol::SCOPES);
    assert_eq!(p["originator"], "codex_desktop");
    assert_eq!(p["client_id"], protocol::CLIENT_ID);
    assert_eq!(p["code_challenge_method"], "S256");
    assert_eq!(p["state"], "state-fixture");
    assert!(!url.contains("verifier-secret"));
}
#[test]
fn unrelated_or_malformed_callbacks_do_not_finish_a_login() {
    for path in [
        "/favicon.ico",
        "/cancel",
        "/auth/callback?state=wrong&code=secret",
        "/auth/callback?state=ok&state=ok&code=secret",
        "/auth/callback?state=ok&code=one&code=two",
        "/auth/callback?state=ok",
        "//example.invalid/auth/callback?state=ok&code=secret",
    ] {
        assert!(
            matches!(
                protocol::callback(&request(path, 1455), "ok", 1455),
                protocol::Callback::Ignore(_)
            ),
            "{path}"
        );
    }
    let bad = request("/auth/callback?state=ok&code=secret", 1455)
        .replace("Host: localhost:1455", "Host: example.invalid");
    assert!(matches!(
        protocol::callback(&bad, "ok", 1455),
        protocol::Callback::Ignore(_)
    ));
    assert!(matches!(
        protocol::callback(
            &request("/auth/callback?state=ok&error=access_denied", 1455),
            "ok",
            1455
        ),
        protocol::Callback::Denied
    ));
    match protocol::callback(
        &request("/auth/callback?state=ok&code=valid%2Bcode", 1455),
        "ok",
        1455,
    ) {
        protocol::Callback::Code(code) => assert_eq!(code, "valid+code"),
        _ => panic!("valid callback rejected"),
    }
}
#[test]
fn busy_callback_port_falls_back_without_stopping_another_listener() {
    let occupied = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = occupied.local_addr().unwrap().port();
    let fallback = protocol::bind(&[port, 0]).unwrap();
    assert_ne!(fallback.local_addr().unwrap().port(), port);
    assert!(protocol::bind(&[port]).is_err());
}
#[test]
fn browser_launcher_rejects_non_official_urls_before_starting_a_process() {
    for url in [
        "http://auth.openai.com/oauth/authorize",
        "https://example.invalid/oauth/authorize",
        "https://auth.openai.com/not-authorize",
        "javascript:alert(1)",
    ] {
        assert!(protocol::open_browser(url).is_err());
    }
}
#[test]
fn account_save_keeps_credentials_out_of_metadata_and_does_not_touch_live_files() {
    let p = TestPlatform::new();
    let live = p.write("live/auth.json", b"existing-live-auth");
    let saved = profile::save(&p, &input("account", false), &auth("user-a", "team-a")).unwrap();
    assert_eq!(saved.kind, crate::core::ProfileKind::Account);
    assert_eq!(
        saved.account.unwrap().workspace_id.as_deref(),
        Some("team-a")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&p.secret("codex", "account").unwrap()).unwrap(),
        auth("user-a", "team-a")
    );
    let metadata =
        std::fs::read_to_string(p.config_root().join("profiles/codex/account.json")).unwrap();
    assert!(!metadata.contains("synthetic-access-only"));
    assert_eq!(std::fs::read(live).unwrap(), b"existing-live-auth");
}
#[test]
fn repeated_new_login_uses_a_new_id_instead_of_overwriting_an_account() {
    let p = TestPlatform::new();
    let first = profile::save(&p, &LoginInput::default(), &auth("user-a", "team-a")).unwrap();
    let second = profile::save(&p, &LoginInput::default(), &auth("user-a", "team-b")).unwrap();
    assert_eq!(first.id, "user-a");
    assert_eq!(second.id, "user-a-2");
    assert_eq!(
        ProfileRepository::new(p.config_root())
            .list("codex")
            .unwrap()
            .len(),
        2
    );
    assert!(profile::save(&p, &input("USER-A", false), &auth("user-b", "team-b")).is_err());
}
#[test]
fn reauthorization_preserves_edits_and_rejects_a_different_user_or_workspace() {
    let p = TestPlatform::new();
    let mut first = profile::save(&p, &input("account", false), &auth("user-a", "team-a")).unwrap();
    first.name = "Edited display name".into();
    first.connection.insert("custom".into(), "keep".into());
    let repo = ProfileRepository::new(p.config_root());
    repo.save(&first).unwrap();
    for value in [auth("user-b", "team-a"), auth("user-a", "team-b")] {
        assert!(profile::save(&p, &input("account", true), &value).is_err());
    }
    let mut updated = auth("user-a", "team-a");
    updated["tokens"]["access_token"] = json!("synthetic-updated");
    let saved = profile::save(&p, &input("account", true), &updated).unwrap();
    assert_eq!(saved.name, "Edited display name");
    assert_eq!(saved.connection["custom"], "keep");
    assert_eq!(
        serde_json::from_slice::<Value>(&p.secret("codex", "account").unwrap()).unwrap(),
        updated
    );
}
#[test]
fn incomplete_authorization_and_invalid_replacement_are_rejected() {
    let p = TestPlatform::new();
    for id in ["../escape", "bad/id", &"x".repeat(97)] {
        assert!(profile::save(&p, &input(id, false), &auth("a", "b")).is_err());
    }
    assert!(profile::validate_input(&p, &input("missing", true)).is_err());
    assert!(profile::validate_input(&p, &input("", true)).is_err());
    for key in ["id_token", "access_token", "refresh_token"] {
        let mut broken = auth("a", "b");
        broken["tokens"].as_object_mut().unwrap().remove(key);
        assert!(profile::save(&p, &input("account", false), &broken).is_err());
    }
    assert!(p.vault.lock().unwrap().is_empty());
}
#[test]
fn failed_profile_write_restores_an_orphaned_vault_value() {
    let p = TestPlatform::new();
    p.write("cca/profiles/codex", b"not-a-directory");
    p.store_secret(&secret::namespace("codex"), "account", b"old-orphan")
        .unwrap();
    assert!(profile::save(&p, &input("account", false), &auth("a", "b"))
        .unwrap_err()
        .contains("回滚"));
    assert_eq!(p.secret("codex", "account").unwrap(), b"old-orphan");
}
#[test]
fn credential_store_failure_does_not_publish_a_profile() {
    let p = TestPlatform::new();
    p.fail_store.store(true, Ordering::SeqCst);
    assert!(profile::save(&p, &input("account", false), &auth("a", "b")).is_err());
    assert!(ProfileRepository::new(p.config_root())
        .list("codex")
        .unwrap()
        .is_empty());
}
#[test]
fn complete_native_browser_flow_with_optional_api_exchange_failure_still_saves_account() {
    let endpoint = Endpoint::new(vec![
        Reply::json(200, auth("native-user", "native-team")["tokens"].clone()),
        Reply::json(403, json!({"error":"synthetic-optional-failure"})),
    ]);
    let p = platform();
    let live = p.write("live/config.toml", b"keep_this = true\n");
    let (session, status) =
        launch(p.clone(), LoginInput::default(), options(&endpoint.url)).unwrap();
    assert!(send_callback(&status, false).starts_with("HTTP/1.1 400"));
    assert!(session.status.lock().unwrap().pending());
    let response = send_callback(&status, true);
    assert!(response.contains("正在验证并保存"));
    assert!(!response.contains("synthetic-code"));
    let final_status = terminal(&session);
    assert_eq!(final_status.state, "completed", "{}", final_status.message);
    let record = final_status.profile.as_ref().unwrap();
    let saved: Value = serde_json::from_slice(&p.secret("codex", &record.id).unwrap()).unwrap();
    assert!(saved["OPENAI_API_KEY"].is_null());
    assert!(saved["last_refresh"].as_str().unwrap().ends_with('Z'));
    let requests = endpoint.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("code_verifier="));
    assert!(requests[0].contains("grant_type=authorization_code"));
    assert!(requests[1].contains("requested_token=openai-api-key"));
    let public = serde_json::to_string(&final_status).unwrap();
    assert!(!public.contains("synthetic-access-only"));
    assert!(!public.contains("synthetic-code"));
    assert!(final_status.authorize_url.is_none());
    assert_eq!(std::fs::read(live).unwrap(), b"keep_this = true\n");
}
#[test]
fn cancellation_releases_listener_and_never_saves_later() {
    let p = platform();
    let (session, status) = launch(
        p.clone(),
        LoginInput::default(),
        options("http://127.0.0.1:9"),
    )
    .unwrap();
    let url = reqwest::Url::parse(status.authorize_url.as_ref().unwrap()).unwrap();
    let redirect = url
        .query_pairs()
        .find(|(k, _)| k == "redirect_uri")
        .unwrap()
        .1
        .into_owned();
    let port = reqwest::Url::parse(&redirect).unwrap().port().unwrap();
    assert_eq!(cancel_session(&session).unwrap().state, "cancelling");
    assert_eq!(terminal(&session).state, "cancelled");
    assert!(p.vault.lock().unwrap().is_empty());
    assert!(protocol::bind(&[port]).is_ok());
}
#[test]
fn cancellation_during_token_exchange_aborts_before_credential_commit() {
    let mut reply = Reply::json(200, auth("a", "b")["tokens"].clone());
    reply.delay = Duration::from_secs(2);
    let endpoint = Endpoint::new(vec![reply]);
    let p = platform();
    let (session, status) =
        launch(p.clone(), LoginInput::default(), options(&endpoint.url)).unwrap();
    send_callback(&status, true);
    let until = Instant::now() + Duration::from_secs(2);
    while endpoint.requests.lock().unwrap().is_empty() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    }
    cancel_session(&session).unwrap();
    assert_eq!(terminal(&session).state, "cancelled");
    assert!(p.vault.lock().unwrap().is_empty());
}
#[test]
fn login_timeout_and_http_errors_preserve_existing_credentials() {
    let p = platform();
    let mut config = options("http://127.0.0.1:9");
    config.timeout = Duration::from_millis(80);
    let (session, _) = launch(p.clone(), LoginInput::default(), config).unwrap();
    let result = terminal(&session);
    assert_eq!(result.state, "error");
    assert!(result.message.contains("超时"));
    let endpoint = Endpoint::new(vec![Reply::json(
        401,
        json!({"access_token":"must-not-echo-response"}),
    )]);
    let (session, status) =
        launch(p.clone(), LoginInput::default(), options(&endpoint.url)).unwrap();
    send_callback(&status, true);
    let result = terminal(&session);
    assert_eq!(result.state, "error");
    assert!(result.message.contains("HTTP 401"));
    assert!(!result.message.contains("must-not-echo-response"));
    assert!(p.vault.lock().unwrap().is_empty());
}
#[test]
fn token_endpoint_redirect_is_not_followed() {
    let destination = Endpoint::new(vec![Reply::json(200, json!({}))]);
    let mut reply = Reply::json(307, json!({}));
    reply.headers = format!("Location: {}/redirected\r\n", destination.url);
    let endpoint = Endpoint::new(vec![reply]);
    let p = platform();
    let (session, status) =
        launch(p.clone(), LoginInput::default(), options(&endpoint.url)).unwrap();
    send_callback(&status, true);
    let result = terminal(&session);
    assert_eq!(result.state, "error");
    assert!(result.message.contains("307"));
    assert!(destination.requests.lock().unwrap().is_empty());
}
#[test]
fn oversized_and_incomplete_token_responses_never_create_profiles() {
    for payload in [
        json!({"padding":"x".repeat(129*1024)}),
        json!({"id_token":"synthetic-only"}),
    ] {
        let endpoint = Endpoint::new(vec![Reply::json(200, payload)]);
        let p = platform();
        let (session, status) =
            launch(p.clone(), LoginInput::default(), options(&endpoint.url)).unwrap();
        send_callback(&status, true);
        assert_eq!(terminal(&session).state, "error");
        assert!(p.vault.lock().unwrap().is_empty());
    }
}
