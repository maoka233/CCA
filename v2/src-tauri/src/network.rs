//! App-local networking for quota and model discovery. Never changes OS proxy settings.
use reqwest::{Client, Proxy, Url};
use std::{
    error::Error as _,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

type CachedClient = (PathBuf, NetworkSettings, Instant, Client);
static CLIENT_CACHE: OnceLock<Mutex<Option<CachedClient>>> = OnceLock::new();
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    #[default]
    System,
    Direct,
    Custom,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkSettings {
    #[serde(default)]
    pub mode: ProxyMode,
    #[serde(default)]
    pub proxy_url: String,
}

impl NetworkSettings {
    fn validated(mut self) -> Result<Self, String> {
        self.proxy_url = self.proxy_url.trim().to_string();
        if self.mode != ProxyMode::Custom {
            self.proxy_url.clear();
            return Ok(self);
        }
        let url = Url::parse(&self.proxy_url)
            .map_err(|_| "代理地址须为 http://主机:端口 或 https://主机:端口。".to_string())?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err("当前支持 HTTP / HTTPS 代理；本地代理请填写 HTTP 监听地址。".into());
        }
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
        {
            return Err("代理地址不能包含用户名、密码、路径或查询参数。".into());
        }
        self.proxy_url = url.as_str().trim_end_matches('/').into();
        Ok(self)
    }
}

pub fn load(root: &Path) -> Result<NetworkSettings, String> {
    let path = root.join("network.json");
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<NetworkSettings>(&bytes)
            .map_err(|e| format!("网络配置无法读取：{e}"))?
            .validated(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(NetworkSettings::default())
        }
        Err(error) => Err(format!("网络配置无法读取：{error}")),
    }
}

pub fn save(root: &Path, input: NetworkSettings) -> Result<NetworkSettings, String> {
    let settings = input.validated()?;
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let tmp = root.join(format!("network.{}.tmp", uuid::Uuid::new_v4()));
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if let Err(error) = fs::rename(&tmp, root.join("network.json")) {
        let _ = fs::remove_file(tmp);
        return Err(error.to_string());
    }
    Ok(settings)
}

pub fn client(root: &Path) -> Result<Client, String> {
    let settings = load(root)?;
    let mut cache = CLIENT_CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "网络客户端状态不可用。".to_string())?;
    if let Some((saved_root, saved_settings, created, client)) = cache.as_ref() {
        if saved_root == root
            && saved_settings == &settings
            && created.elapsed() < Duration::from_secs(60)
        {
            return Ok(client.clone());
        }
    }
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(25));
    match &settings.mode {
        ProxyMode::System => {} // reqwest's standard environment/system detection.
        ProxyMode::Direct => {
            builder = builder.no_proxy();
        }
        ProxyMode::Custom => {
            // Retain TLS validation, and do not proxy CCA's own loopback endpoints.
            let proxy_url = settings.proxy_url.clone();
            builder = builder.no_proxy().proxy(Proxy::custom(move |url| {
                let local = url
                    .host_str()
                    .map(|h| {
                        h == "localhost" || h == "::1" || h == "[::1]" || h.starts_with("127.")
                    })
                    .unwrap_or(false);
                if local {
                    None
                } else {
                    Some(proxy_url.clone())
                }
            }));
        }
    }
    let client = builder
        .build()
        .map_err(|error| format!("网络客户端初始化失败：{}", error.without_url()))?;
    *cache = Some((root.to_path_buf(), settings, Instant::now(), client.clone()));
    Ok(client)
}

/// OAuth uses the same app-local proxy policy but never follows token-endpoint redirects.
pub fn oauth_client(root: &Path) -> Result<Client, String> {
    let settings = load(root)?;
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(25));
    match settings.mode {
        ProxyMode::System => {}
        ProxyMode::Direct => {
            builder = builder.no_proxy();
        }
        ProxyMode::Custom => {
            let proxy_url = settings.proxy_url;
            builder = builder.no_proxy().proxy(Proxy::custom(move |url| {
                let local = url.host_str().is_some_and(|h| {
                    h == "localhost" || h == "::1" || h == "[::1]" || h.starts_with("127.")
                });
                if local {
                    None
                } else {
                    Some(proxy_url.clone())
                }
            }));
        }
    }
    builder.build().map_err(|error| {
        format!(
            "OAuth network initialization failed: {}",
            error.without_url()
        )
    })
}

/// Retry only pre-request connection failures once. Never retry HTTP rejection or a token response timeout.
pub async fn send(
    request: reqwest::RequestBuilder,
    stage: &str,
) -> Result<reqwest::Response, String> {
    let retry = request.try_clone();
    match request.send().await {
        Ok(response) => Ok(response),
        Err(error)
            if error.is_connect()
                && !format!("{error:?}")
                    .to_ascii_lowercase()
                    .contains("certificate") =>
        {
            let Some(retry) = retry else {
                return Err(request_error(stage, error));
            };
            tokio::time::sleep(Duration::from_millis(350)).await;
            retry
                .send()
                .await
                .map_err(|error| request_error(stage, error))
        }
        Err(error) => Err(request_error(stage, error)),
    }
}

/// Surface connection causes without returning request URLs, headers, or token payloads.
pub fn request_error(stage: &str, error: reqwest::Error) -> String {
    let timeout = error.is_timeout();
    let connect = error.is_connect();
    let error = error.without_url();
    let mut cause = error.source();
    let mut details = Vec::new();
    while let Some(item) = cause {
        details.push(item.to_string());
        cause = item.source();
    }
    let detail = details.join(" · ");
    let lower = detail.to_ascii_lowercase();
    let reason = if timeout {
        "连接超时"
    } else if lower.contains("dns") || lower.contains("resolve") {
        "域名解析失败"
    } else if lower.contains("unknownissuer") || lower.contains("unknown issuer") {
        "证书签发机构不受信任"
    } else if lower.contains("notvalidforname") {
        "服务证书与域名不匹配"
    } else if lower.contains("eof") || lower.contains("reset") || lower.contains("closed") {
        "代理或上游提前断开连接"
    } else if lower.contains("tls") || lower.contains("certificate") || lower.contains("handshake")
    {
        "TLS 握手或证书校验失败"
    } else if connect {
        "无法建立网络连接"
    } else {
        "网络传输失败"
    };
    format!("{stage}：{reason}。请检查 CCA 设置中的网络代理与网络连接；不会自动切换账号。")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_roundtrip_without_touching_system_proxy() {
        let root = std::env::temp_dir().join(format!("cca-network-test-{}", uuid::Uuid::new_v4()));
        assert_eq!(load(&root).unwrap().mode, ProxyMode::System);
        let saved = save(
            &root,
            NetworkSettings {
                mode: ProxyMode::Custom,
                proxy_url: " http://127.0.0.1:8765/ ".into(),
            },
        )
        .unwrap();
        assert_eq!(saved.proxy_url, "http://127.0.0.1:8765");
        assert_eq!(load(&root).unwrap(), saved);
        assert!(client(&root).is_ok());
        save(
            &root,
            NetworkSettings {
                mode: ProxyMode::Direct,
                proxy_url: saved.proxy_url,
            },
        )
        .unwrap();
        assert_eq!(
            load(&root).unwrap(),
            NetworkSettings {
                mode: ProxyMode::Direct,
                proxy_url: String::new()
            }
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn does_not_persist_proxy_passwords_or_invalid_schemes() {
        for value in [
            "http://user:secret@localhost:8000",
            "socks5://localhost:8000",
            "file:///tmp/a",
            "https://host/path",
            "http://host/?token=a",
        ] {
            assert!(NetworkSettings {
                mode: ProxyMode::Custom,
                proxy_url: value.into()
            }
            .validated()
            .is_err());
        }
    }
}
