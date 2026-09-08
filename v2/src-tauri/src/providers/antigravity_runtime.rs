use std::{env, fs, path::Path, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AntigravityRuntimeProbe {
    pub endpoint_found: bool,
    pub reachable: bool,
    pub has_token: bool,
    pub has_valid_auth: bool,
    pub email: Option<String>,
    pub models_available: bool,
    pub verified: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageServerEndpoint {
    pub port: u16,
    pub csrf_token: String,
}

pub fn latest_language_server_endpoint(app_root: &Path) -> Option<LanguageServerEndpoint> {
    let main = fs::read_to_string(app_root.join("logs/main.log")).ok()?;
    let language = fs::read_to_string(app_root.join("logs/language_server.log")).ok()?;
    let token = last_csrf_token(&main)?;
    let port = last_language_server_port(&language)?;
    Some(LanguageServerEndpoint {
        port,
        csrf_token: token,
    })
}

pub fn probe_runtime(app_root: &Path, expected_email: Option<&str>) -> AntigravityRuntimeProbe {
    // Discover the live process first: recent clients can disable logs and choose a random port.
    // Logs remain a compatibility fallback, not a prerequisite or proof of a live endpoint.
    let mut endpoints = super::antigravity_process::live_endpoints(app_root);
    if let Some(endpoint) = latest_language_server_endpoint(app_root) {
        if !endpoints.contains(&endpoint) {
            endpoints.push(endpoint);
        }
    }
    if endpoints.is_empty() {
        return AntigravityRuntimeProbe {
            detail: "Antigravity is running but its language-server endpoint could not be discovered from processes or logs".into(),
            ..Default::default()
        };
    }
    let mut state = AntigravityRuntimeProbe {
        endpoint_found: true,
        ..Default::default()
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            state.detail = format!("Could not create runtime probe executor: {error}");
            return state;
        }
    };
    runtime.block_on(async {
        let client = match reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .no_proxy()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(4))
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                state.detail = format!("Could not create Antigravity runtime client: {error}");
                return;
            }
        };

        let mut selected = None;
        let mut last_error = String::new();
        for endpoint in &endpoints {
            match rpc(&client, endpoint, "HasAuthToken").await {
                Ok(status) => {
                    selected = Some((endpoint, status));
                    break;
                }
                Err(error) => last_error = error,
            }
        }
        let Some((endpoint, token_status)) = selected else {
            state.detail =
                format!("Antigravity runtime endpoints were not reachable: {last_error}");
            return;
        };
        state.reachable = true;
        state.has_token = token_status
            .get("hasToken")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if let Ok(auth) = rpc(&client, &endpoint, "GetAuthStatus").await {
            state.has_valid_auth = auth
                .get("authResult")
                .and_then(Value::as_object)
                .and_then(|result| result.get("hasValidAuth"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
        if let Ok(user) = rpc(&client, &endpoint, "GetUserStatus").await {
            state.email = user
                .get("userStatus")
                .and_then(Value::as_object)
                .and_then(|status| status.get("email"))
                .and_then(Value::as_str)
                .filter(|email| email.contains('@'))
                .map(str::to_owned);
        }
        if state.email.is_none() {
            if let Ok(models) = rpc(&client, &endpoint, "GetAvailableModels").await {
                state.models_available = models
                    .get("response")
                    .and_then(Value::as_object)
                    .and_then(|response| response.get("models"))
                    .is_some_and(|models| match models {
                        Value::Array(values) => !values.is_empty(),
                        Value::Object(values) => !values.is_empty(),
                        _ => false,
                    });
            }
        }
        let identity_matches = match (expected_email, state.email.as_deref()) {
            (Some(expected), Some(actual)) => expected.eq_ignore_ascii_case(actual),
            (Some(_), None) => false,
            (None, _) => true,
        };
        let backend_usable =
            state.has_valid_auth || state.email.is_some() || state.models_available;
        state.verified = state.reachable && state.has_token && backend_usable && identity_matches;
        state.detail = match (&state.email, expected_email, state.verified) {
            (Some(actual), Some(expected), true) => {
                format!("Runtime identity confirmed as {actual}; expected {expected}")
            }
            (Some(actual), Some(expected), false) if !actual.eq_ignore_ascii_case(expected) => {
                format!("Runtime identity is {actual}, expected {expected}")
            }
            (Some(actual), _, false) => format!(
                "Runtime user {actual} is visible but auth/backend verification is incomplete"
            ),
            (_, _, true) => "Antigravity runtime backend is usable and verified".into(),
            _ => {
                "Antigravity runtime backend is reachable but identity could not be verified".into()
            }
        };
    });
    state
}

async fn rpc(
    client: &reqwest::Client,
    endpoint: &LanguageServerEndpoint,
    method: &str,
) -> Result<Value, String> {
    let scheme = env::var("CCA_V2_ANTIGRAVITY_RPC_SCHEME")
        .ok()
        .filter(|value| value == "http" || value == "https")
        .unwrap_or_else(|| "https".into());
    let url = format!(
        "{scheme}://127.0.0.1:{}/exa.language_server_pb.LanguageServerService/{method}",
        endpoint.port
    );
    let response = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("Connect-Protocol-Version", "1")
        .header("x-codeium-csrf-token", &endpoint.csrf_token)
        .body("{}")
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    let body = response.text().await.map_err(|error| error.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {body}"));
    }
    if body.trim().is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    serde_json::from_str(&body).map_err(|error| format!("invalid runtime JSON: {error}"))
}

fn last_csrf_token(text: &str) -> Option<String> {
    text.lines().rev().find_map(|line| {
        let marker = "--csrf_token";
        let index = line.find(marker)?;
        let rest = line[index + marker.len()..].trim_start();
        let token = rest.split_whitespace().next()?.trim_matches(['\"', '\'']);
        (!token.is_empty() && token.chars().all(|ch| ch.is_ascii_hexdigit() || ch == '-'))
            .then(|| token.to_string())
    })
}

fn last_language_server_port(text: &str) -> Option<u16> {
    let marker = "listening on random port at ";
    text.lines().rev().find_map(|line| {
        let index = line.find(marker)?;
        let rest = &line[index + marker.len()..];
        let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        let port = digits.parse::<u16>().ok()?;
        line.contains("for HTTPS (gRPC)").then_some(port)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_latest_endpoint_from_real_log_shapes() {
        let main = "old --csrf_token 11111111-1111-1111-1111-111111111111\nnew --csrf_token abcdef12-3456-7890-abcd-ef1234567890 --other x\n";
        let language = "listening on random port at 4010 for HTTPS (gRPC)\nlistening on random port at 57891 for HTTPS (gRPC)\n";
        assert_eq!(
            last_csrf_token(main).as_deref(),
            Some("abcdef12-3456-7890-abcd-ef1234567890")
        );
        assert_eq!(last_language_server_port(language), Some(57891));
    }
}
