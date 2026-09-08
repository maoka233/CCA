use super::*;
// Legacy family indexes: GCP/secondary = 0, current primary = 1.
const FIXTURE_CLIENT_IDS: [&str; 2] = ["fixture-secondary", "fixture-primary"];
fn fixture_clients() -> Clients {
    Clients {
        ids: vec![FIXTURE_CLIENT_IDS[1].into(), FIXTURE_CLIENT_IDS[0].into()],
        secrets: vec!["synthetic-not-a-vendor-secret".into()],
    }
}

use std::sync::{Arc, Mutex};

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../testdata/antigravity-v1-parity.json")).unwrap()
}

#[test]
fn token_decisions_match_the_actual_v1_reference() {
    let data = fixture();
    let now = data["now"].as_f64().unwrap();
    for case in data["tokens"].as_array().unwrap() {
        let result = match select_token(&case["credential"], now) {
            Ok(TokenAction::UseAccess(_)) => json!({"action":"access"}),
            Ok(TokenAction::Refresh { prefer_gcp, .. }) => {
                json!({"action":"refresh", "prefer_gcp":prefer_gcp})
            }
            Err(_) => json!({"action":"error"}),
        };
        assert_eq!(result, case["expected"], "V1 token case: {}", case["name"]);
        // Real Windows credentials wrap the SAME token record in a `token` object.
        let wrapped = json!({"token":case["credential"], "unrelated":{"access_token":"never-use-this","expiry":9999999999u64}});
        let wrapped_result = match select_token(&wrapped, now) {
            Ok(TokenAction::UseAccess(_)) => json!({"action":"access"}),
            Ok(TokenAction::Refresh { prefer_gcp, .. }) => {
                json!({"action":"refresh", "prefer_gcp":prefer_gcp})
            }
            Err(_) => json!({"action":"error"}),
        };
        assert_eq!(wrapped_result, result, "nested record: {}", case["name"]);
    }
}

#[test]
fn quota_results_match_the_actual_v1_reference() {
    for case in fixture()["parsing"].as_array().unwrap() {
        let mut tiers = summary_tiers(&case["payload"]);
        if tiers.is_empty() {
            tiers = model_tiers(&case["payload"]);
        }
        let snapshot = antigravity_snapshot("fixture", &json!({}), tiers);
        let expected = &case["expected"];
        assert_eq!(snapshot.state, expected["state"], "{}", case["name"]);
        let expected_tiers = expected["tiers"].as_array().unwrap();
        assert_eq!(
            snapshot.tiers.len(),
            expected_tiers.len(),
            "{}",
            case["name"]
        );
        for (actual, expected) in snapshot.tiers.iter().zip(expected_tiers) {
            assert_eq!(actual.name, expected["name"], "{}", case["name"]);
            assert!(
                (actual.remaining - expected["remaining"].as_f64().unwrap()).abs() < 1e-7,
                "percentage: {}",
                case["name"]
            );
        }
    }
}

#[test]
fn camel_case_credentials_remain_supported_without_cross_record_search() {
    let credential = json!({"token":{"accessToken":"fixture-access", "refreshToken":"fixture-refresh", "expiry":2000}, "other":{"refreshToken":"wrong"}});
    assert!(matches!(
        select_token(&credential, 1000.0),
        Ok(TokenAction::UseAccess("fixture-access"))
    ));
    assert!(matches!(
        select_token(&credential, 3000.0),
        Ok(TokenAction::Refresh {
            token: "fixture-refresh",
            ..
        })
    ));
    assert!(select_token(&json!({"token":null,"refresh_token":"wrong"}), 1000.0).is_err());
}

// Local HTTP fixtures exercise the production async path, not just the pure helper.
// No real credentials, external network, account switching or system proxy changes.
async fn server(
    mode: &'static str,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    use axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
        response::{IntoResponse, Response},
        routing::any,
        Json, Router,
    };
    let trace = Arc::new(Mutex::new(Vec::<String>::new()));
    let calls = trace.clone();
    let app = Router::new().fallback(any(move |request: Request<Body>| {
        let calls = calls.clone();
        async move {
            let path = request.uri().path().to_owned();
            let body = to_bytes(request.into_body(), 8192).await.unwrap();
            let mut calls = calls.lock().unwrap();
            let reply = |status, value| -> Response { (status, Json(value)).into_response() };
            if path == "/token" {
                let text = String::from_utf8_lossy(&body);
                let index = if text.contains(FIXTURE_CLIENT_IDS[0]) { 0 } else { 1 };
                calls.push(format!("token:{index}"));
                if mode == "refresh-rejected" || calls.iter().filter(|call| call.starts_with("token:")).count() == 1 {
                    return reply(StatusCode::BAD_REQUEST, json!({"error":"invalid_client"}));
                }
                return reply(StatusCode::OK, json!({"access_token":"fixture-refreshed", "expires_in":3600}));
            }
            calls.push(path.clone());
            if path.ends_with(":loadCodeAssist") { return reply(StatusCode::OK, json!({"cloudaicompanionProject":"fixture-project"})); }
            if path.ends_with(":retrieveUserQuotaSummary") {
                if mode == "fallback-error" { return reply(StatusCode::NOT_FOUND, json!({})); }
                if mode == "fallback-empty" { return reply(StatusCode::OK, json!({"groups":[]})); }
                return reply(StatusCode::OK, json!({"buckets":[{"displayName":"Weekly", "remainingFraction":0.72}]}));
            }
            if path.ends_with(":fetchAvailableModels") { return reply(StatusCode::OK, json!({"models":{"model":{"displayName":"Gemini Test", "quotaInfo":{"remainingFraction":0.72}}}})); }
            reply(StatusCode::NOT_FOUND, json!({}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (address, trace, task)
}

#[test]
fn fresh_access_works_when_refresh_endpoint_is_unavailable() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (base, trace, task) = server("normal").await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result = fetch_antigravity_remote(&client, "fixture", &json!({"access_token":"fixture-access", "refresh_token":"fixture-refresh", "expiry":2000}), 1000.0, "http://127.0.0.1:9/unavailable", &[&base], &fixture_clients()).await.unwrap();
        assert_eq!(result.tiers.len(), 1);
        assert!(trace.lock().unwrap().iter().all(|call| !call.starts_with("token:")));
        task.abort();
    });
}

#[test]
fn expired_token_uses_v1_client_order_and_tries_second_client() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for prefer_gcp in [true, false] {
            let (base, trace, task) = server("normal").await;
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let result = fetch_antigravity_remote(&client, "fixture", &json!({"access_token":"fixture-expired", "refresh_token":"fixture-refresh", "expiry":500, "is_gcp_tos":prefer_gcp}), 1000.0, &format!("{base}/token"), &[&base], &fixture_clients()).await.unwrap();
            assert_eq!(result.tiers.len(), 1);
            let expected: Vec<_> = client_order(prefer_gcp).into_iter().map(|index| format!("token:{index}")).collect();
            assert_eq!(&trace.lock().unwrap()[..2], expected);
            task.abort();
        }
    });
}

#[test]
fn unavailable_or_empty_summary_falls_back_to_models() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for mode in ["fallback-error", "fallback-empty"] {
            let (base, trace, task) = server(mode).await;
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let result = fetch_antigravity_remote(
                &client,
                "fixture",
                &json!({"access_token":"fixture-access", "expiry":2000}),
                1000.0,
                &format!("{base}/token"),
                &[&base],
                &fixture_clients(),
            )
            .await
            .unwrap();
            assert_eq!(result.tiers[0].name, "Gemini Test");
            assert_eq!(
                trace.lock().unwrap().as_slice(),
                [
                    "/v1internal:loadCodeAssist",
                    "/v1internal:retrieveUserQuotaSummary",
                    "/v1internal:fetchAvailableModels"
                ]
            );
            task.abort();
        }
    });
}

#[test]
fn rejected_refresh_is_not_reported_as_success_or_empty_quota() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (base, trace, task) = server("refresh-rejected").await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result = fetch_antigravity_remote(
            &client,
            "fixture",
            &json!({"refresh_token":"fixture-refresh"}),
            1000.0,
            &format!("{base}/token"),
            &[&base],
            &fixture_clients(),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(trace.lock().unwrap().len(), 2);
        task.abort();
    });
}

#[test]
fn discovered_client_pairs_keep_family_preference_and_try_all_local_secrets() {
    let clients = Clients {
        ids: vec!["primary".into(), "secondary".into()],
        secrets: vec!["a".into(), "b".into()],
    };
    assert_eq!(
        quota_client_pairs(&clients, false).unwrap(),
        vec![
            ("primary", "a"),
            ("primary", "b"),
            ("secondary", "a"),
            ("secondary", "b")
        ]
    );
    assert_eq!(
        quota_client_pairs(&clients, true).unwrap(),
        vec![
            ("secondary", "a"),
            ("secondary", "b"),
            ("primary", "a"),
            ("primary", "b")
        ]
    );
}
#[test]
fn missing_local_client_configuration_fails_without_embedded_fallback() {
    assert!(quota_client_pairs(
        &Clients {
            ids: vec![],
            secrets: vec![]
        },
        false
    )
    .is_err());
    assert!(quota_client_pairs(
        &Clients {
            ids: vec!["synthetic".into()],
            secrets: vec![]
        },
        false
    )
    .is_err());
}
