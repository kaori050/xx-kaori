//! REST client for a Discord *user account*. Every URL is built from API_BASE_URL;
//! requests to any other host are refused here (no proxies, no redirects).
//! Honest User-Agent, no X-Super-Properties, no tracking calls.

use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use url::Url;

use super::models::{Message, User};
use crate::captcha::{Challenge, Solution};

pub const USER_AGENT: &str = concat!("xx-kaori/", env!("CARGO_PKG_VERSION"), " (+https://github.com/kaori050/xx-kaori)");
pub const MEDIA_LIMIT: usize = 25 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("HTTP {status}: {message}")]
    Http { status: u16, message: String, code: i64, data: Value },
    #[error("cannot reach the server: {0}")]
    Network(String),
    #[error("blocked: {0}")]
    Blocked(String),
    #[error("CAPTCHA {reason} for: {action}")]
    Captcha { challenge: Challenge, action: String, cancelled: bool, reason: &'static str },
    #[error("{0}")]
    Other(String),
}

impl ApiError {
    pub fn status(&self) -> u16 {
        match self {
            ApiError::Http { status, .. } => *status,
            _ => 0,
        }
    }
}

pub struct CaptchaRequest {
    pub challenge: Challenge,
    pub action: String,
    pub reply: oneshot::Sender<Option<Solution>>,
}
pub type CaptchaTx = mpsc::UnboundedSender<CaptchaRequest>;

pub enum Body {
    None,
    Json(Value),
    Multipart { payload: Value, files: Vec<(String, Vec<u8>, String)> },
}

pub fn describe_action(method: &Method, path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        (_, ["auth", "login"]) => "log in".into(),
        (_, ["auth", "mfa", ..]) => "verify 2FA".into(),
        ("POST", ["channels", _, "messages"]) => "send a message".into(),
        ("PATCH", ["channels", _, "messages", _]) => "edit a message".into(),
        ("DELETE", ["channels", _, "messages", _]) => "delete a message".into(),
        (_, ["channels", _, "messages", _, "reactions", ..]) => "react to a message".into(),
        _ => format!("{method} {path}"),
    }
}

#[derive(Clone)]
pub struct Rest {
    http: reqwest::Client,
    pub base: String,
    host: String,
    token: Option<String>,
    captcha: Option<CaptchaTx>,
}

impl Rest {
    pub fn new(base: &str, token: Option<String>, timeout_secs: u64, captcha: Option<CaptchaTx>) -> Result<Self, ApiError> {
        let host = Url::parse(base).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).unwrap_or_default();
        if host.is_empty() {
            return Err(ApiError::Other(format!("API_BASE_URL {base:?} has no host")));
        }
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(timeout_secs.max(1)))
            .build()
            .map_err(|e| ApiError::Other(e.to_string()))?;
        Ok(Self { http, base: base.trim_end_matches('/').to_string(), host, token, captcha })
    }

    pub fn with_token(&self, token: Option<String>) -> Self {
        Self { token, ..self.clone() }
    }

    fn url(&self, path: &str) -> Result<Url, ApiError> {
        if path.contains("://") || path.starts_with('/') {
            return Err(ApiError::Blocked("absolute URLs are not allowed; paths are relative to API_BASE_URL".into()));
        }
        let url = Url::parse(&format!("{}/{}", self.base, path)).map_err(|e| ApiError::Other(e.to_string()))?;
        if url.host_str().map(str::to_ascii_lowercase).as_deref() != Some(self.host.as_str()) {
            return Err(ApiError::Blocked(format!("{} is not the API_BASE_URL host", url.host_str().unwrap_or("?"))));
        }
        Ok(url)
    }

    /// Send a request; on a CAPTCHA challenge ask the human (via the UI) and retry the same request.
    pub async fn request(&self, method: Method, path: &str, query: &[(&str, String)], body: Body) -> Result<Value, ApiError> {
        let action = describe_action(&method, path);
        let mut solution: Option<Solution> = None;
        for _ in 0..4 {
            match self.once(method.clone(), path, query, &body, solution.as_ref()).await {
                Err(ApiError::Http { data, status, message, code }) => {
                    let Some(challenge) = Challenge::from_json(&data) else {
                        return Err(ApiError::Http { data, status, message, code });
                    };
                    let Some(tx) = &self.captcha else {
                        return Err(ApiError::Captcha { challenge, action, cancelled: false, reason: "required" });
                    };
                    let (rtx, rrx) = oneshot::channel();
                    if tx.send(CaptchaRequest { challenge: challenge.clone(), action: action.clone(), reply: rtx }).is_err() {
                        return Err(ApiError::Captcha { challenge, action, cancelled: true, reason: "cancelled" });
                    }
                    match rrx.await {
                        Ok(Some(sol)) => solution = Some(sol),
                        _ => return Err(ApiError::Captcha { challenge, action, cancelled: true, reason: "cancelled" }),
                    }
                }
                other => return other,
            }
        }
        Err(ApiError::Other(format!("CAPTCHA rejected too many times for: {action}")))
    }

    async fn once(&self, method: Method, path: &str, query: &[(&str, String)], body: &Body, sol: Option<&Solution>) -> Result<Value, ApiError> {
        let url = self.url(path)?;
        for attempt in 0..4 {
            let mut req = self.http.request(method.clone(), url.clone()).header("Accept", "application/json");
            if !query.is_empty() {
                req = req.query(query);
            }
            if let Some(t) = &self.token {
                req = req.header("Authorization", t);
            }
            if let Some(s) = sol {
                for (k, v) in s.headers() {
                    req = req.header(k, v);
                }
            }
            req = match body {
                Body::None => req,
                Body::Json(v) => {
                    let mut v = v.clone();
                    if let Some(s) = sol.filter(|_| path.starts_with("auth/")) {
                        s.add_to_body(&mut v);
                    }
                    req.json(&v)
                }
                Body::Multipart { payload, files } => {
                    let mut form = reqwest::multipart::Form::new().text("payload_json", payload.to_string());
                    for (i, (name, bytes, ctype)) in files.iter().enumerate() {
                        let part = reqwest::multipart::Part::bytes(bytes.clone())
                            .file_name(name.clone())
                            .mime_str(ctype)
                            .map_err(|e| ApiError::Other(e.to_string()))?;
                        form = form.part(format!("files[{i}]"), part);
                    }
                    req.multipart(form)
                }
            };
            let resp = req.send().await.map_err(|e| ApiError::Network(format!("{}: {e}", self.host)))?;
            let status = resp.status();
            let bytes = resp.bytes().await.map_err(|e| ApiError::Network(e.to_string()))?;
            let data: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            if status == StatusCode::TOO_MANY_REQUESTS && attempt < 3 {
                let wait = data.get("retry_after").and_then(|v| v.as_f64()).unwrap_or(1.0).clamp(0.1, 30.0);
                tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                continue;
            }
            if status.is_client_error() || status.is_server_error() {
                let message = data
                    .get("message")
                    .and_then(|m| m.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| String::from_utf8_lossy(&bytes).chars().take(200).collect());
                let code = data.get("code").and_then(|c| c.as_i64()).unwrap_or(0);
                return Err(ApiError::Http { status: status.as_u16(), message, code, data });
            }
            return Ok(data);
        }
        Err(ApiError::Http { status: 429, message: "rate limited".into(), code: 0, data: Value::Null })
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, ApiError> {
        self.request(Method::GET, path, query, Body::None).await
    }

    // ------------------------------------------------------------------ account
    pub async fn me(&self) -> Result<User, ApiError> {
        Ok(serde_json::from_value(self.get("users/@me", &[]).await?).unwrap_or_default())
    }

    /// Ask API_BASE_URL which gateway to use.
    pub async fn gateway_url(&self) -> Result<String, ApiError> {
        let v = self.get("gateway", &[]).await?;
        let url = v.get("url").and_then(|u| u.as_str()).filter(|u| !u.is_empty())
            .ok_or_else(|| ApiError::Other("API did not announce a gateway URL".into()))?;
        Ok(if url.contains("encoding=") {
            url.to_string()
        } else if url.contains('?') {
            format!("{url}&{}", crate::config::GATEWAY_QUERY)
        } else {
            format!("{}/?{}", url.trim_end_matches('/'), crate::config::GATEWAY_QUERY)
        })
    }

    pub async fn login(&self, login: &str, password: &str) -> Result<Value, ApiError> {
        self.request(Method::POST, "auth/login", &[], Body::Json(json!({"login": login, "password": password, "undelete": false}))).await
    }
    pub async fn mfa_totp(&self, ticket: &str, code: &str) -> Result<Value, ApiError> {
        self.request(Method::POST, "auth/mfa/totp", &[], Body::Json(json!({"code": code, "ticket": ticket}))).await
    }
    pub async fn logout(&self) -> Result<(), ApiError> {
        self.request(Method::POST, "auth/logout", &[], Body::Json(json!({"provider": null, "voip_provider": null}))).await.map(|_| ())
    }

    // ------------------------------------------------------------------ channels & messages
    pub async fn messages(&self, channel: &str, limit: u16, before: Option<&str>) -> Result<Vec<Message>, ApiError> {
        let mut q = vec![("limit", limit.clamp(1, 100).to_string())];
        if let Some(b) = before {
            q.push(("before", b.to_string()));
        }
        let mut v: Vec<Message> = lossy_vec(self.get(&format!("channels/{channel}/messages"), &q).await?);
        v.sort_by_key(|m| super::models::snowflake(&m.id));
        Ok(v)
    }
    pub async fn send(&self, channel: &str, content: &str, reply_to: Option<&str>, files: Vec<(String, Vec<u8>, String)>) -> Result<Message, ApiError> {
        let mut payload = json!({"content": content});
        if let Some(r) = reply_to {
            payload["message_reference"] = json!({"message_id": r, "channel_id": channel, "fail_if_not_exists": false});
        }
        let body = if files.is_empty() {
            Body::Json(payload)
        } else {
            payload["attachments"] = Value::Array(
                files.iter().enumerate().map(|(i, (n, _, _))| json!({"id": i, "filename": n})).collect(),
            );
            Body::Multipart { payload, files }
        };
        let v = self.request(Method::POST, &format!("channels/{channel}/messages"), &[], body).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }
    pub async fn edit(&self, channel: &str, id: &str, content: &str) -> Result<Message, ApiError> {
        let v = self.request(Method::PATCH, &format!("channels/{channel}/messages/{id}"), &[], Body::Json(json!({"content": content}))).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }
    pub async fn delete(&self, channel: &str, id: &str) -> Result<(), ApiError> {
        self.request(Method::DELETE, &format!("channels/{channel}/messages/{id}"), &[], Body::None).await.map(|_| ())
    }
    pub async fn typing(&self, channel: &str) -> Result<(), ApiError> {
        self.request(Method::POST, &format!("channels/{channel}/typing"), &[], Body::None).await.map(|_| ())
    }
    pub async fn react(&self, channel: &str, id: &str, emoji: &str, add: bool) -> Result<(), ApiError> {
        let enc: String = url::form_urlencoded::byte_serialize(emoji.as_bytes()).collect();
        let m = if add { Method::PUT } else { Method::DELETE };
        self.request(m, &format!("channels/{channel}/messages/{id}/reactions/{enc}/@me"), &[], Body::None).await.map(|_| ())
    }
    pub async fn ack(&self, channel: &str, id: &str) -> Result<(), ApiError> {
        self.request(Method::POST, &format!("channels/{channel}/messages/{id}/ack"), &[], Body::Json(json!({"token": null}))).await.map(|_| ())
    }
    /// PATCH /users/@me with a data-URI avatar (what the official settings page sends).
    pub async fn set_avatar(&self, data_uri: &str) -> Result<User, ApiError> {
        let v = self.request(Method::PATCH, "users/@me", &[], Body::Json(json!({"avatar": data_uri}))).await?;
        Ok(serde_json::from_value(v).unwrap_or_default())
    }
    /// Open (or fetch the existing) DM channel with a user.
    pub async fn open_dm(&self, user_id: &str) -> Result<Value, ApiError> {
        self.request(Method::POST, "users/@me/channels", &[], Body::Json(json!({"recipients": [user_id]}))).await
    }
    pub async fn search_gifs(&self, q: &str) -> Result<Vec<(String, String, String)>, ApiError> {
        let mut query = vec![("media_format", "gif".to_string()), ("provider", "tenor".into()), ("locale", "en-US".into())];
        let path = if q.trim().is_empty() {
            "gifs/trending-gifs"
        } else {
            query.push(("q", q.to_string()));
            "gifs/search"
        };
        let v = self.get(path, &query).await?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|g| {
                        let url = g.get("url").or_else(|| g.get("src"))?.as_str()?.to_string();
                        let title = g.get("title").and_then(|t| t.as_str()).unwrap_or("gif").chars().take(80).collect();
                        let preview = g.get("gif_src").or_else(|| g.get("src")).and_then(|s| s.as_str()).unwrap_or_default().to_string();
                        Some((title, url, preview))
                    })
                    .take(20)
                    .collect()
            })
            .unwrap_or_default())
    }
}

pub fn lossy_vec<T: serde::de::DeserializeOwned>(v: Value) -> Vec<T> {
    match v {
        Value::Array(a) => a.into_iter().filter_map(|x| serde_json::from_value(x).ok()).collect(),
        _ => vec![],
    }
}

/// Downloads images. Never sends the token; only hosts allowed by `allowed`; size-capped; no redirects.
#[derive(Clone)]
pub struct MediaClient {
    http: reqwest::Client,
}

impl MediaClient {
    pub fn new(timeout_secs: u64) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(timeout_secs.max(5)))
            .build()
            .map_err(|e| ApiError::Other(e.to_string()))?;
        Ok(Self { http })
    }

    pub async fn get(&self, url: &str, allowed: impl Fn(&str) -> bool) -> Result<Vec<u8>, ApiError> {
        let parsed = Url::parse(url).map_err(|e| ApiError::Other(e.to_string()))?;
        let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
        if parsed.scheme() != "https" && !allowed(&host) {
            return Err(ApiError::Blocked(format!("media URL must be https: {url}")));
        }
        if !allowed(&host) {
            return Err(ApiError::Blocked(format!("media host {host} not allowed (Settings → Load images)")));
        }
        let mut resp = self.http.get(parsed).header("Accept", "image/*").send().await.map_err(|e| ApiError::Network(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(ApiError::Http { status: resp.status().as_u16(), message: "image download failed".into(), code: 0, data: Value::Null });
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| ApiError::Network(e.to_string()))? {
            out.extend_from_slice(&chunk);
            if out.len() > MEDIA_LIMIT {
                return Err(ApiError::Other("image too large".into()));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Tiny scripted HTTP server: `handler(method, path, headers, body) -> (status, json)`.
    pub async fn serve<F>(handler: F) -> (String, Arc<Mutex<Vec<(String, String, String, String)>>>)
    where
        F: Fn(&str, &str, &str, &str) -> (u16, Value) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (seen2, handler) = (seen.clone(), Arc::new(handler));
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { break };
                let (seen, handler) = (seen2.clone(), handler.clone());
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 8192];
                    let end = loop {
                        let n = s.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 { return; }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") { break i + 4; }
                    };
                    let head = String::from_utf8_lossy(&buf[..end]).to_string();
                    let len: usize = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0);
                    while buf.len() < end + len {
                        let n = s.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 { break; }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let body = String::from_utf8_lossy(&buf[end..]).to_string();
                    let mut first = head.lines().next().unwrap_or_default().split(' ');
                    let (m, p) = (first.next().unwrap_or_default().to_string(), first.next().unwrap_or_default().to_string());
                    seen.lock().unwrap().push((m.clone(), p.clone(), head.clone(), body.clone()));
                    let (status, json) = handler(&m, &p, &head, &body);
                    let out = json.to_string();
                    let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{port}/api/v10"), seen)
    }

    fn captcha_body() -> Value {
        json!({"captcha_key": ["captcha-required"], "captcha_sitekey": "site", "captcha_service": "hcaptcha", "captcha_rqtoken": "rqt"})
    }

    #[tokio::test]
    async fn captcha_retry_and_cancel() {
        let (base, seen) = serve(|m, p, head, body| {
            if p.ends_with("/auth/login") {
                if body.contains("\"captcha_key\":\"P1_good-solution-123\"") { return (200, json!({"token": "tok"})); }
                return (400, captcha_body());
            }
            if m == "POST" && p.ends_with("/channels/1/messages") {
                if head.contains("x-captcha-key: P1_good-solution-123") && !body.contains("captcha_key") {
                    return (200, json!({"id": "9", "channel_id": "1", "content": "hi"}));
                }
                return (400, json!({"captcha_key": ["invalid-response"], "captcha_sitekey": "site", "captcha_rqtoken": "rqt"}));
            }
            (404, json!({"message": "no"}))
        }).await;
        let (tx, mut rx) = mpsc::unbounded_channel::<CaptchaRequest>();
        let answers = Arc::new(Mutex::new(vec!["P1_good-solution-123", "P1_wrong-solution-000"]));
        let a2 = answers.clone();
        tokio::spawn(async move {
            while let Some(req) = rx.recv().await {
                let ans = a2.lock().unwrap().pop();
                let _ = req.reply.send(ans.map(|a| Solution::new(&req.challenge, a).unwrap()));
            }
        });
        let rest = Rest::new(&base, Some("tok".into()), 5, Some(tx)).unwrap();
        // wrong answer first (rejected), then the right one
        let msg = rest.send("1", "hi", None, vec![]).await.unwrap();
        assert_eq!(msg.content, "hi");
        let v = rest.login("me", "pw").await;
        assert!(matches!(v, Err(ApiError::Captcha { cancelled: true, .. })), "no answers left -> cancelled");
        {
            let log = seen.lock().unwrap(); // released before the next request (the server needs it)
            assert!(log.iter().all(|(_, _, head, _)| head.to_ascii_lowercase().contains("user-agent: xx-kaori/")));
        }
        let no_handler = Rest::new(&base, None, 5, None).unwrap();
        assert!(matches!(no_handler.login("a", "b").await, Err(ApiError::Captcha { cancelled: false, .. })));
    }

    #[tokio::test]
    async fn refuses_foreign_hosts_and_reports_network_errors() {
        let rest = Rest::new("http://127.0.0.1:9/api/v10", None, 2, None).unwrap();
        assert!(matches!(rest.get("https://evil.example/x", &[]).await, Err(ApiError::Blocked(_))));
        assert!(matches!(rest.me().await, Err(ApiError::Network(_))));
        let media = MediaClient::new(5).unwrap();
        let r = media.get("https://evil.example/cat.png", |h| h == "cdn.discordapp.com").await;
        assert!(matches!(r, Err(ApiError::Blocked(_))));
    }

    #[test]
    fn action_names() {
        assert_eq!(describe_action(&Method::POST, "channels/1/messages"), "send a message");
        assert_eq!(describe_action(&Method::PUT, "channels/1/messages/2/reactions/x/@me"), "react to a message");
        assert_eq!(describe_action(&Method::POST, "auth/login"), "log in");
    }
}
