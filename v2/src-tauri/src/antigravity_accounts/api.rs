//! Google desktop OAuth and Code Assist requests. Endpoint overrides are private test inputs only.
//! Protocol reference: https://developers.google.com/identity/protocols/oauth2/native-app
use super::{discovery::Clients, state};
use serde_json::{json, Value};
pub const SCOPES:&str="openid https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile https://www.googleapis.com/auth/cclog https://www.googleapis.com/auth/experimentsandconfigs https://www.googleapis.com/auth/aicode";
pub const AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
#[derive(Clone)]
pub struct Endpoints {
    pub token: String,
    pub user: String,
    pub assist: Vec<String>,
}
impl Default for Endpoints {
    fn default() -> Self {
        Self {
            token: "https://oauth2.googleapis.com/token".into(),
            user: "https://www.googleapis.com/oauth2/v2/userinfo".into(),
            assist: vec![
                "https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist".into(),
                "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist".into(),
            ],
        }
    }
}
pub fn authorize_url(
    client_id: &str,
    redirect: &str,
    verifier: &str,
    state: &str,
) -> Result<String, String> {
    let mut url = reqwest::Url::parse(AUTHORIZE).map_err(|_| "Google 授权地址无效")?;
    url.query_pairs_mut().extend_pairs([
        ("access_type", "offline"),
        ("client_id", client_id),
        (
            "code_challenge",
            crate::codex_accounts::protocol::challenge(verifier).as_str(),
        ),
        ("code_challenge_method", "S256"),
        ("prompt", "consent select_account"),
        ("redirect_uri", redirect),
        ("response_type", "code"),
        ("scope", SCOPES),
        ("state", state),
    ]);
    Ok(url.into())
}
// Never return response bodies: they may contain credentials, account details or reflected codes.
struct RequestError {
    status: Option<u16>,
    reason: Option<String>,
    stage: &'static str,
}
impl RequestError {
    fn message(&self) -> String {
        match self.status {
            Some(n) => format!("{}返回 HTTP {n}；请重试授权或检查账号资格。", self.stage),
            None => format!(
                "{}请求未完成或响应格式无效，请检查 CCA 网络设置后重试。",
                self.stage
            ),
        }
    }
    fn client_mismatch(&self) -> bool {
        matches!(
            self.reason.as_deref(),
            Some("invalid_client" | "unauthorized_client")
        )
    }
}
async fn request(
    builder: reqwest::RequestBuilder,
    stage: &'static str,
) -> Result<Value, RequestError> {
    let mut response = builder.send().await.map_err(|_| RequestError {
        status: None,
        reason: None,
        stage,
    })?;
    let status = response.status();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| RequestError {
        status: Some(status.as_u16()),
        reason: None,
        stage,
    })? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err(RequestError {
                status: Some(status.as_u16()),
                reason: None,
                stage,
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| RequestError {
        status: Some(status.as_u16()),
        reason: None,
        stage,
    })?;
    if !status.is_success() || !value.is_object() || value.get("error").is_some() {
        return Err(RequestError {
            status: Some(status.as_u16()),
            reason: value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_owned),
            stage,
        });
    }
    Ok(value)
}
pub async fn exchange_and_refresh(
    client: &reqwest::Client,
    ep: &Endpoints,
    clients: &Clients,
    redirect: &str,
    verifier: &str,
    code: &str,
) -> Result<Value, String> {
    let client_id = clients.primary()?;
    let candidates: Vec<Option<&str>> = if clients.secrets.is_empty() {
        vec![None]
    } else {
        clients.secrets.iter().map(|s| Some(s.as_str())).collect()
    };
    for (index, secret) in candidates.iter().enumerate() {
        let mut fields = vec![
            ("client_id", client_id),
            ("code", code),
            ("code_verifier", verifier),
            ("grant_type", "authorization_code"),
            ("redirect_uri", redirect),
        ];
        if let Some(secret) = secret {
            fields.push(("client_secret", secret));
        }
        let payload = match request(client.post(&ep.token).form(&fields), "Google 授权交换").await
        {
            Ok(value) => value,
            Err(error) if error.client_mismatch() && index + 1 < candidates.len() => continue,
            Err(error) => return Err(error.message()),
        };
        let mut token = state::normalized_token(&payload, None, state::now())?;
        if state::text(&token, "scope").is_none() {
            token["scope"] = json!(SCOPES);
        }
        let refresh = state::text(&token, "refresh_token")
            .ok_or("Google 未返回长期授权凭据；请重新同意授权后再添加账号，未保存不完整账号。")?;
        let mut fields = vec![
            ("client_id", client_id),
            ("refresh_token", refresh),
            ("grant_type", "refresh_token"),
        ];
        if let Some(secret) = secret {
            fields.push(("client_secret", secret));
        }
        let refreshed = request(client.post(&ep.token).form(&fields), "Google 凭据刷新验证")
            .await
            .map_err(|e| e.message())?;
        return state::normalized_token(&refreshed, Some(&token), state::now());
    }
    Err("没有可用的 Antigravity OAuth 客户端配置".into())
}
pub async fn account_state(
    client: &reqwest::Client,
    ep: &Endpoints,
    token: &Value,
) -> Result<(Value, Value), String> {
    let access = state::text(token, "access_token").ok_or("Google 凭据不完整")?;
    let user = request(client.get(&ep.user).bearer_auth(access), "Google 账号查询")
        .await
        .map_err(|e| e.message())?;
    state::email(&user)?;
    let mut last = "Code Assist 未配置有效端点".to_owned();
    for endpoint in &ep.assist {
        match request(
            client
                .post(endpoint)
                .bearer_auth(access)
                .header("Content-Type", "application/json")
                .body("{}"),
            "Code Assist 账号状态",
        )
        .await
        {
            Ok(value) => return Ok((user, value)),
            Err(error) => last = error.message(),
        }
    }
    Err(last)
}
