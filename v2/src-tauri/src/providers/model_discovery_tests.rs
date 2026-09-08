use super::tests::TestPlatform;
use super::*;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::IntoResponse,
    Router,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Clone)]
struct TestServer {
    mode: &'static str,
    calls: Arc<Mutex<Vec<String>>>,
}
async fn reply(State(state): State<TestServer>, uri: Uri, headers: HeaderMap) -> impl IntoResponse {
    let native = uri.query().unwrap_or("").contains("client_version=");
    state.calls.lock().unwrap().push(format!(
        "{}|{}|{}",
        uri.path(),
        native,
        headers.contains_key("x-api-key")
    ));
    assert!(headers.contains_key("user-agent"));
    assert_eq!(headers.get("accept").unwrap(), "application/json");
    if state.mode == "reject" {
        return (
            StatusCode::UNAUTHORIZED,
            "test-key-secret must never be echoed".into(),
        );
    }
    if state.mode == "limited" {
        return (StatusCode::TOO_MANY_REQUESTS, "try later".into());
    }
    if state.mode == "html" {
        return (StatusCode::OK, "<html>gateway login</html>".into());
    }
    if state.mode == "empty" {
        return (StatusCode::OK, "{\"data\":[]}".into());
    }
    if state.mode == "fallback" {
        if native || uri.path() == "/v1/models" {
            return (StatusCode::NOT_FOUND, "not available".into());
        }
        if headers.get("x-api-key").and_then(|v| v.to_str().ok()) != Some("test-key-secret") {
            return (StatusCode::UNAUTHORIZED, "alternate auth required".into());
        }
        return (StatusCode::OK, json!({"models":[{"slug":"a"}]}).to_string());
    }
    (
        StatusCode::OK,
        if native {
            json!({"models":[{"slug":"a","context_window":654321,"supported_reasoning_levels":["high","ultra"]}]}).to_string()
        } else {
            json!({"data":[{"id":"a"},"b",{"name":"b"},null]}).to_string()
        },
    )
}
async fn server(
    mode: &'static str,
) -> (String, tokio::task::JoinHandle<()>, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let state = TestServer {
        mode,
        calls: Arc::new(Mutex::new(Vec::new())),
    };
    let calls = state.calls.clone();
    let router = Router::new().fallback(reply).with_state(state);
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (url, task, calls)
}
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}
fn seed(platform: &TestPlatform, base: &str) -> (ProfileRecord, PathBuf) {
    let repository = ProfileRepository::new(platform.config_root());
    crate::network::save(
        &platform.config_root(),
        crate::network::NetworkSettings {
            mode: crate::network::ProxyMode::Direct,
            proxy_url: String::new(),
        },
    )
    .unwrap();
    let path = platform.config_root().join("catalog.json");
    let record = ProfileRecord {
        id: "fixture-api".into(),
        service: "codex".into(),
        name: "Fixture".into(),
        kind: ProfileKind::Api,
        account: None,
        connection: BTreeMap::from([
            ("base_url".into(), format!("{base}/v1")),
            ("model_catalog_json".into(), path.display().to_string()),
            ("model".into(), "a".into()),
            ("model_reasoning_effort".into(), "ultra".into()),
            (
                "reasoning_levels_by_model_json".into(),
                r#"{"a":["high","ultra"]}"#.into(),
            ),
            ("custom_keep".into(), "untouched".into()),
        ]),
        secret_ref: Some("fixture-key".into()),
    };
    repository.save(&record).unwrap();
    platform
        .store_secret("", "fixture-key", b"test-key-secret")
        .unwrap();
    fs::write(&path,serde_json::to_vec(&json!({"root_custom":true,"models":[{"slug":"a","display_name":"Custom A","supported_reasoning_levels":[{"effort":"ultra"}],"context_window":999999}]})).unwrap()).unwrap();
    (record, path)
}
#[test]
fn discovery_urls_match_v1_shapes_and_preserve_query() {
    for (base, expected) in [
        (
            "https://example.test",
            vec!["/v1/models", "/models", "/v1/models", "/models"],
        ),
        ("https://example.test/v1/", vec!["/v1/models", "/v1/models"]),
        (
            "https://example.test/v1/models",
            vec!["/v1/models", "/v1/models"],
        ),
    ] {
        let urls = model_discovery::request_urls(base).unwrap();
        assert_eq!(urls.iter().map(|u| u.path()).collect::<Vec<_>>(), expected);
        assert!(urls[0].query().unwrap().contains("client_version=0.144.0"));
    }
    let urls = model_discovery::request_urls("https://example.test/v1?region=eu").unwrap();
    assert!(urls
        .iter()
        .all(|u| u.query().unwrap().contains("region=eu")));
    let urls =
        model_discovery::request_urls("https://example.test/v1/models?client_version=1").unwrap();
    assert_eq!(urls.len(), 1);
    assert!(model_discovery::request_urls("file:///tmp/test").is_err());
}
#[test]
fn discovery_accepts_v1_list_formats_and_rejects_error_payloads() {
    for payload in [
        json!({"data":[{"id":"a"},"b"]}),
        json!({"models":[{"slug":"a"},{"model":"b"}]}),
        json!([{"name":"a"}," b ","a",{},false,null]),
    ] {
        let items = model_discovery::extract_items(&payload).unwrap();
        assert_eq!(
            items
                .iter()
                .map(|v| v["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
    }
    for payload in [
        json!({"data":[]}),
        json!({"choices":[]}),
        json!({"error":"secret detail"}),
        json!({"data":"not-array"}),
    ] {
        assert!(model_discovery::extract_items(&payload).is_err());
    }
}
#[test]
fn native_catalog_and_plain_model_lists_are_merged_without_losing_capabilities() {
    runtime().block_on(async {
        let (url, task, calls) = server("ok").await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let items = model_discovery::fetch(&client, &format!("{url}/v1"), "test-key-secret")
            .await
            .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["context_window"], 654321);
        let catalog =
            merged_catalog_items(&items, "Fixture", &json!({"models":[]}), &BTreeMap::new());
        assert_eq!(
            catalog["models"][0]["supported_reasoning_levels"][1]["effort"],
            "ultra"
        );
        assert_eq!(catalog["models"][0]["context_window"], 654321);
        assert_eq!(calls.lock().unwrap().len(), 2);
        task.abort();
    });
}
#[test]
fn unsupported_native_catalog_and_root_path_fall_back_with_v1_auth() {
    runtime().block_on(async {
        let (url, task, calls) = server("fallback").await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let items = model_discovery::fetch(&client, &url, "test-key-secret")
            .await
            .unwrap();
        assert_eq!(items[0]["id"], "a");
        assert!(calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "/models|false|true"));
        task.abort();
    });
}
#[test]
fn missing_connection_is_retried_once_on_the_same_client() {
    runtime().block_on(async {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
            let router = Router::new().fallback(|| async { "{\"data\":[{\"id\":\"a\"}]}" });
            axum::serve(listener, router).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = crate::network::send(client.get(format!("http://{addr}/models")), "fixture")
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        task.abort();
    });
}
#[test]
fn native_sync_roundtrip_preserves_custom_settings_and_secret() {
    runtime().block_on(async {
        let (url, task, _) = server("ok").await;
        let platform = TestPlatform::new();
        let (before, path) = seed(&platform, &url);
        let result = sync_upstream_models(&platform, &before.id).await.unwrap();
        assert_eq!(result.model_count, 2);
        let saved = ProfileRepository::new(platform.config_root())
            .load("codex", &before.id)
            .unwrap()
            .unwrap();
        for (key, value) in before.connection {
            assert_eq!(saved.connection[&key], value);
        }
        assert_eq!(
            platform.load_secret("", "fixture-key").unwrap().unwrap(),
            b"test-key-secret"
        );
        let catalog: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(catalog["models"][0]["display_name"], "Custom A");
        assert_eq!(catalog["models"][0]["context_window"], 999999);
        assert_eq!(
            catalog["models"][0]["supported_reasoning_levels"][1]["effort"],
            "ultra"
        );
        assert_eq!(catalog["root_custom"], true);
        task.abort();
    });
}
#[test]
fn rejected_html_empty_and_rate_limited_responses_never_erase_saved_catalog() {
    runtime().block_on(async {
        for mode in ["reject", "html", "empty", "limited"] {
            let (url, task, calls) = server(mode).await;
            let platform = TestPlatform::new();
            let (before, path) = seed(&platform, &url);
            let bytes = fs::read(&path).unwrap();
            let error = sync_upstream_models(&platform, &before.id)
                .await
                .unwrap_err();
            assert!(!error.contains("test-key-secret"));
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(
                ProfileRepository::new(platform.config_root())
                    .load("codex", &before.id)
                    .unwrap()
                    .unwrap(),
                before
            );
            if mode == "limited" {
                assert_eq!(calls.lock().unwrap().len(), 1);
            }
            task.abort();
        }
    });
}
#[test]
fn damaged_local_catalog_is_reported_without_overwriting_it() {
    runtime().block_on(async {
        let (url, task, _) = server("ok").await;
        let platform = TestPlatform::new();
        let (before, path) = seed(&platform, &url);
        fs::write(&path, b"damaged-json").unwrap();
        assert!(sync_upstream_models(&platform, &before.id)
            .await
            .unwrap_err()
            .contains("JSON"));
        assert_eq!(fs::read(path).unwrap(), b"damaged-json");
        task.abort();
    });
}
