//! Network side of the app. Every operation runs in a background task and reports back
//! with an `AppEvent`, so the UI thread never waits on the network.
//!
//! Two backends share one interface: `Discord` (REST + gateway under API_BASE_URL) and
//! `Demo` (fully offline; it even emits a READY payload so the same state code runs).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use crate::api::models::{Message, User};
use crate::api::rest::{ApiError, CaptchaRequest, CaptchaTx, MediaClient, Rest};
use crate::config::Config;
use crate::demo::Demo;
use crate::gateway::{self, GwCommand, GwEvent};
use crate::media::{self, Decoded, cache};

/// Pick the TLS crypto backend once, before any HTTPS / WSS connection.
/// Our dependency tree enables both rustls backends (`ring` via songbird's reqwest,
/// `aws-lc-rs` via ours), and rustls refuses to guess - it panics on the first handshake.
pub fn init_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub enum AppEvent {
    Gw(GwEvent),
    Captcha(CaptchaRequest),
    Started(Result<(User, Option<String>), String>),
    History { channel: String, before: bool, result: Result<Vec<Message>, String> },
    Sent(Result<Message, String>),
    Edited(Result<Message, String>),
    Deleted { channel: String, id: String, result: Result<(), String> },
    Media(String, Result<Arc<Decoded>, String>),
    Gifs(Result<Vec<(String, String, String)>, String>),
    Auth(AuthEvent),
    Notice(String),
    Voice(crate::voice::VoiceEvent),
    Devices(Vec<String>, Vec<String>),
    Avatar(Result<User, String>),
    DmOpened(Result<Value, String>),
}

#[derive(Debug, Clone)]
pub enum AuthEvent {
    Ok { user: User, token: String },
    Mfa { ticket: String },
    Failed(String),
}

pub enum Kind {
    Discord { rest: Rest, token: String, gw: Option<UnboundedSender<GwCommand>> },
    Demo(Arc<Mutex<Demo>>),
}

pub struct Net {
    pub kind: Kind,
    tx: UnboundedSender<AppEvent>,
    media: Option<MediaClient>,
    pub policy: Arc<RwLock<Config>>,
    cache_dir: Option<PathBuf>,
}

pub fn err_text(e: &ApiError) -> String {
    match e {
        ApiError::Captcha { cancelled: true, action, .. } => format!("CAPTCHA cancelled - {action} was not done"),
        other => other.to_string(),
    }
}

fn captcha_forwarder(tx: &UnboundedSender<AppEvent>) -> CaptchaTx {
    let (ctx, mut crx) = tokio::sync::mpsc::unbounded_channel::<CaptchaRequest>();
    let tx = tx.clone();
    tokio::spawn(async move {
        while let Some(req) = crx.recv().await {
            if tx.send(AppEvent::Captcha(req)).is_err() {
                break;
            }
        }
    });
    ctx
}

impl Net {
    pub fn discord(cfg: &Config, token: String, tx: UnboundedSender<AppEvent>, policy: Arc<RwLock<Config>>, cache_dir: Option<PathBuf>) -> Result<Self, String> {
        let rest = Rest::new(&cfg.api_base_url, Some(token.clone()), cfg.request_timeout_secs, Some(captcha_forwarder(&tx))).map_err(|e| e.to_string())?;
        let media = MediaClient::new(cfg.request_timeout_secs).ok();
        Ok(Self { kind: Kind::Discord { rest, token, gw: None }, tx, media, policy, cache_dir })
    }

    pub fn demo(tx: UnboundedSender<AppEvent>, policy: Arc<RwLock<Config>>) -> Self {
        Self { kind: Kind::Demo(Arc::new(Mutex::new(Demo::new()))), tx, media: None, policy, cache_dir: None }
    }

    /// Verify the token, ask API_BASE_URL for the gateway, start the gateway.
    pub fn start(&mut self) {
        let tx = self.tx.clone();
        match &mut self.kind {
            Kind::Demo(demo) => {
                let ready = demo.lock().map(|d| d.ready()).unwrap_or(Value::Null);
                let me = demo.lock().map(|d| d.me.clone()).unwrap_or_default();
                let _ = tx.send(AppEvent::Started(Ok((me, None))));
                let _ = tx.send(AppEvent::Gw(GwEvent::Status("demo (offline)".into())));
                let _ = tx.send(AppEvent::Gw(GwEvent::Dispatch("READY".into(), ready)));
            }
            Kind::Discord { rest, token, gw } => {
                let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
                *gw = Some(cmd_tx);
                let (rest, token) = (rest.clone(), token.clone());
                let policy = self.policy.clone();
                tokio::spawn(async move {
                    let me = match rest.me().await {
                        Ok(u) => u,
                        Err(e) => {
                            let msg = if e.status() == 401 { "AUTH: token rejected (logged out, password changed or revoked)".to_string() } else { err_text(&e) };
                            let _ = tx.send(AppEvent::Started(Err(msg)));
                            return;
                        }
                    };
                    let (auto, explicit) = policy.read().map(|c| (c.gateway_auto(), c.gateway_url.clone())).unwrap_or((true, String::new()));
                    let url = if auto {
                        match rest.gateway_url().await {
                            Ok(u) => u,
                            Err(e) => {
                                let _ = tx.send(AppEvent::Started(Err(format!("no gateway: {}", err_text(&e)))));
                                return;
                            }
                        }
                    } else {
                        explicit
                    };
                    let _ = tx.send(AppEvent::Started(Ok((me, Some(url.clone())))));
                    let (gtx, mut grx) = tokio::sync::mpsc::unbounded_channel();
                    let fwd = tx.clone();
                    tokio::spawn(async move {
                        while let Some(ev) = grx.recv().await {
                            if fwd.send(AppEvent::Gw(ev)).is_err() {
                                break;
                            }
                        }
                    });
                    gateway::run(url, token, gtx, cmd_rx).await;
                });
            }
        }
    }

    pub fn stop(&mut self) {
        if let Kind::Discord { gw: Some(g), .. } = &self.kind {
            let _ = g.send(GwCommand::Close);
        }
    }

    pub fn gateway(&self, cmd: GwCommand) {
        match &self.kind {
            Kind::Discord { gw: Some(g), .. } => {
                let _ = g.send(cmd);
            }
            Kind::Demo(d) => {
                if let Ok(mut d) = d.lock() {
                    for (name, data) in d.command(&cmd) {
                        let _ = self.tx.send(AppEvent::Gw(GwEvent::Dispatch(name, data)));
                    }
                }
            }
            _ => {}
        }
    }

    pub fn load_history(&self, channel: String, limit: u16, before: Option<String>) {
        let tx = self.tx.clone();
        match &self.kind {
            Kind::Demo(d) => {
                let msgs = d.lock().map(|d| d.history(&channel, limit as usize, before.as_deref())).unwrap_or_default();
                let _ = tx.send(AppEvent::History { channel, before: before.is_some(), result: Ok(msgs) });
            }
            Kind::Discord { rest, .. } => {
                let rest = rest.clone();
                tokio::spawn(async move {
                    let r = rest.messages(&channel, limit, before.as_deref()).await.map_err(|e| err_text(&e));
                    let _ = tx.send(AppEvent::History { channel, before: before.is_some(), result: r });
                });
            }
        }
    }

    pub fn send(&self, channel: String, content: String, reply: Option<String>, files: Vec<PathBuf>) {
        let tx = self.tx.clone();
        let mut parts = vec![];
        for p in &files {
            match media::check_upload(p).and_then(|ct| std::fs::read(p).map(|b| (b, ct)).map_err(|e| media::MediaError(e.to_string()))) {
                Ok((bytes, ct)) => parts.push((p.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string(), bytes, ct.to_string())),
                Err(e) => {
                    let _ = tx.send(AppEvent::Sent(Err(format!("not sent: {e}"))));
                    return;
                }
            }
        }
        match &self.kind {
            Kind::Demo(d) => {
                let d = d.clone();
                let out = d.lock().map(|mut d| d.send(&channel, &content, reply.as_deref(), &files)).ok();
                if let Some((msg, later)) = out {
                    let _ = tx.send(AppEvent::Sent(Ok(msg)));
                    tokio::spawn(async move {
                        for (delay, name, data) in later {
                            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                            if let Ok(mut d) = d.lock() {
                                d.record(&name, &data);
                            }
                            let _ = tx.send(AppEvent::Gw(GwEvent::Dispatch(name, data)));
                        }
                    });
                }
            }
            Kind::Discord { rest, .. } => {
                let rest = rest.clone();
                tokio::spawn(async move {
                    let r = rest.send(&channel, &content, reply.as_deref(), parts).await.map_err(|e| err_text(&e));
                    let _ = tx.send(AppEvent::Sent(r));
                });
            }
        }
    }

    pub fn edit(&self, channel: String, id: String, content: String) {
        let tx = self.tx.clone();
        match &self.kind {
            Kind::Demo(d) => {
                let r = d.lock().map_err(|_| "demo".to_string()).and_then(|mut d| d.edit(&channel, &id, &content));
                let _ = tx.send(AppEvent::Edited(r));
            }
            Kind::Discord { rest, .. } => {
                let rest = rest.clone();
                tokio::spawn(async move {
                    let r = rest.edit(&channel, &id, &content).await.map_err(|e| err_text(&e));
                    let _ = tx.send(AppEvent::Edited(r));
                });
            }
        }
    }

    pub fn delete(&self, channel: String, id: String) {
        let tx = self.tx.clone();
        match &self.kind {
            Kind::Demo(d) => {
                let r = d.lock().map_err(|_| "demo".to_string()).and_then(|mut d| d.delete(&channel, &id));
                let _ = tx.send(AppEvent::Deleted { channel, id, result: r });
            }
            Kind::Discord { rest, .. } => {
                let rest = rest.clone();
                tokio::spawn(async move {
                    let r = rest.delete(&channel, &id).await.map_err(|e| err_text(&e));
                    let _ = tx.send(AppEvent::Deleted { channel, id, result: r });
                });
            }
        }
    }

    /// Fire-and-forget calls whose result only matters if it fails.
    pub fn background(&self, what: Background) {
        let tx = self.tx.clone();
        let Kind::Discord { rest, .. } = &self.kind else {
            if let (Kind::Demo(d), Background::React { channel, id, emoji, add }) = (&self.kind, &what)
                && let Ok(mut d) = d.lock() {
                    let data = d.react(channel, id, emoji, *add);
                    let name = if *add { "MESSAGE_REACTION_ADD" } else { "MESSAGE_REACTION_REMOVE" };
                    let _ = tx.send(AppEvent::Gw(GwEvent::Dispatch(name.into(), data)));
                }
            return;
        };
        let rest = rest.clone();
        tokio::spawn(async move {
            let r = match &what {
                Background::Typing(c) => rest.typing(c).await,
                Background::Ack(c, m) => rest.ack(c, m).await,
                Background::React { channel, id, emoji, add } => rest.react(channel, id, emoji, *add).await,
            };
            if let (Err(e), Background::React { .. }) = (r, &what) {
                let _ = tx.send(AppEvent::Notice(format!("reaction failed: {}", err_text(&e))));
            }
        });
    }

    pub fn search_gifs(&self, q: String) {
        let tx = self.tx.clone();
        match &self.kind {
            Kind::Demo(d) => {
                let r = d.lock().map(|d| d.gifs(&q)).unwrap_or_default();
                let _ = tx.send(AppEvent::Gifs(Ok(r)));
            }
            Kind::Discord { rest, .. } => {
                let rest = rest.clone();
                tokio::spawn(async move {
                    let r = rest.search_gifs(&q).await.map_err(|e| err_text(&e));
                    let _ = tx.send(AppEvent::Gifs(r));
                });
            }
        }
    }

    /// Download (or read from the disk cache) and decode in the background.
    pub fn fetch_media(&self, url: String) {
        let tx = self.tx.clone();
        let dir = self.cache_dir.clone();
        let demo = if let Kind::Demo(d) = &self.kind { Some(d.clone()) } else { None };
        let media = self.media.clone();
        let policy = self.policy.clone();
        tokio::spawn(async move {
            let bytes: Result<Vec<u8>, String> = if let Some(path) = url.strip_prefix("file://") {
                let p = PathBuf::from(path);
                if media::is_image_path(&p) { tokio::fs::read(&p).await.map_err(|e| e.to_string()) } else { Err("not a local image".into()) }
            } else if let Some(d) = demo {
                d.lock().map_err(|_| "demo".to_string()).and_then(|d| d.media(&url))
            } else if let Some(cached) = tokio::task::spawn_blocking({
                let (dir, url) = (dir.clone(), url.clone());
                move || cache::read_disk(dir.as_deref(), &url)
            })
            .await
            .ok()
            .flatten()
            {
                Ok(cached)
            } else {
                match media {
                    Some(m) => {
                        let allowed = |h: &str| policy.read().map(|c| c.media_host_allowed(h)).unwrap_or(false);
                        let r = m.get(&url, allowed).await.map_err(|e| e.to_string());
                        if let Ok(b) = &r {
                            let (dir, url, b) = (dir.clone(), url.clone(), b.clone());
                            let _ = tokio::task::spawn_blocking(move || cache::write_disk(dir.as_deref(), &url, &b)).await;
                        }
                        r
                    }
                    None => Err("no media client".into()),
                }
            };
            let decoded = match bytes {
                Ok(b) => tokio::task::spawn_blocking(move || media::decode(&b).map(Arc::new).map_err(|e| e.0)).await.unwrap_or_else(|e| Err(e.to_string())),
                Err(e) => Err(e),
            };
            let _ = tx.send(AppEvent::Media(url, decoded));
        });
    }
}

impl Net {
    /// Upload a new profile avatar from a local image (re-encoded as a ≤512 px PNG).
    pub fn set_avatar(&self, path: PathBuf) {
        let tx = self.tx.clone();
        let rest = match &self.kind {
            Kind::Discord { rest, .. } => Some(rest.clone()),
            Kind::Demo(_) => None,
        };
        let demo_me = match &self.kind {
            Kind::Demo(d) => d.lock().ok().map(|d| d.me.clone()),
            _ => None,
        };
        tokio::spawn(async move {
            let uri = match tokio::task::spawn_blocking(move || media::avatar_data_uri(&path)).await {
                Ok(Ok(u)) => u,
                Ok(Err(e)) => {
                    let _ = tx.send(AppEvent::Avatar(Err(e.0)));
                    return;
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Avatar(Err(e.to_string())));
                    return;
                }
            };
            let r = match rest {
                Some(rest) => rest.set_avatar(&uri).await.map_err(|e| err_text(&e)),
                None => Ok(User { avatar: Some("demoavatar".into()), ..demo_me.unwrap_or_default() }),
            };
            let _ = tx.send(AppEvent::Avatar(r));
        });
    }

    pub fn open_dm(&self, user_id: String) {
        let tx = self.tx.clone();
        match &self.kind {
            Kind::Demo(_) => {
                let _ = tx.send(AppEvent::DmOpened(Err("demo mode can't open new DMs".into())));
            }
            Kind::Discord { rest, .. } => {
                let rest = rest.clone();
                tokio::spawn(async move {
                    let r = rest.open_dm(&user_id).await.map_err(|e| err_text(&e));
                    let _ = tx.send(AppEvent::DmOpened(r));
                });
            }
        }
    }
}

pub enum Background {
    Typing(String),
    Ack(String, String),
    React { channel: String, id: String, emoji: String, add: bool },
}

// ----------------------------------------------------------------------------- login
fn login_error(e: &ApiError) -> String {
    if let ApiError::Http { data, .. } = e {
        for field in ["login", "password", "code"] {
            if let Some(msg) = data.pointer(&format!("/errors/{field}/_errors/0/message")).and_then(|m| m.as_str()) {
                return format!("{field}: {msg}");
            }
        }
    }
    match e {
        ApiError::Captcha { cancelled: true, .. } => "CAPTCHA cancelled - press Log in to try again, or use token login".into(),
        ApiError::Captcha { .. } => "Discord wants a CAPTCHA and it wasn't solved - try again or use token login".into(),
        other => format!("login failed: {other}"),
    }
}

pub fn clean_token(raw: &str) -> Result<String, String> {
    let t = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if t.starts_with("Bot ") || t.starts_with("Bearer ") {
        return Err("that looks like a bot/OAuth token - XX Kaori logs into a user account".into());
    }
    if !(20..=200).contains(&t.len()) || !t.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)) {
        return Err("that doesn't look like an account token".into());
    }
    Ok(t.to_string())
}

pub struct Auth {
    rest: Rest,
    tx: UnboundedSender<AppEvent>,
}

impl Auth {
    pub fn new(cfg: &Config, tx: UnboundedSender<AppEvent>) -> Result<Self, String> {
        let rest = Rest::new(&cfg.api_base_url, None, cfg.request_timeout_secs, Some(captcha_forwarder(&tx))).map_err(|e| e.to_string())?;
        Ok(Self { rest, tx })
    }
    pub fn token(&self, raw: &str) {
        let tx = self.tx.clone();
        let token = match clean_token(raw) {
            Ok(t) => t,
            Err(e) => {
                let _ = tx.send(AppEvent::Auth(AuthEvent::Failed(e)));
                return;
            }
        };
        let rest = self.rest.with_token(Some(token.clone()));
        tokio::spawn(async move {
            let ev = match rest.me().await {
                Ok(user) => AuthEvent::Ok { user, token },
                Err(e) if e.status() == 401 => AuthEvent::Failed("token rejected (expired, revoked or mistyped)".into()),
                Err(e) => AuthEvent::Failed(format!("profile check failed: {}", err_text(&e))),
            };
            let _ = tx.send(AppEvent::Auth(ev));
        });
    }
    pub fn password(&self, login: String, password: String) {
        let (tx, rest) = (self.tx.clone(), self.rest.clone());
        tokio::spawn(async move {
            let ev = match rest.login(&login, &password).await {
                Ok(v) => match (v.get("token").and_then(|t| t.as_str()), v.get("ticket").and_then(|t| t.as_str())) {
                    (Some(token), _) => Self::finish(&rest, token).await,
                    (None, Some(ticket)) if v.get("totp").and_then(|t| t.as_bool()).unwrap_or(false) => AuthEvent::Mfa { ticket: ticket.into() },
                    (None, Some(_)) => AuthEvent::Failed("this account uses SMS/WebAuthn 2FA, which XX Kaori can't do - use token login".into()),
                    _ => AuthEvent::Failed("Discord wants extra verification - finish it in a browser, then use token login".into()),
                },
                Err(e) => AuthEvent::Failed(login_error(&e)),
            };
            let _ = tx.send(AppEvent::Auth(ev));
        });
    }
    pub fn mfa(&self, ticket: String, code: String) {
        let (tx, rest) = (self.tx.clone(), self.rest.clone());
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        tokio::spawn(async move {
            let ev = match rest.mfa_totp(&ticket, &code).await {
                Ok(v) => match v.get("token").and_then(|t| t.as_str()) {
                    Some(token) => Self::finish(&rest, token).await,
                    None => AuthEvent::Failed("2FA failed - try again or use token login".into()),
                },
                Err(e) => AuthEvent::Failed(login_error(&e)),
            };
            let _ = tx.send(AppEvent::Auth(ev));
        });
    }
    async fn finish(rest: &Rest, token: &str) -> AuthEvent {
        match rest.with_token(Some(token.into())).me().await {
            Ok(user) => AuthEvent::Ok { user, token: token.into() },
            Err(e) => AuthEvent::Failed(format!("logged in, but the profile check failed: {}", err_text(&e))),
        }
    }
    pub fn remote_logout(cfg: &Config, token: String) {
        if let Ok(rest) = Rest::new(&cfg.api_base_url, Some(token), cfg.request_timeout_secs, None) {
            tokio::spawn(async move {
                let _ = rest.logout().await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_cleaning() {
        assert!(clean_token("Bot abcdefghijklmnopqrstuvwxyz").is_err());
        assert!(clean_token("short").is_err());
        assert!(clean_token("has spaces in the token value here").is_err());
        assert_eq!(clean_token(" \"user.token-123456789_abcdefghij\" ").unwrap(), "user.token-123456789_abcdefghij");
    }
}

#[cfg(test)]
mod tls_tests {
    #[tokio::test]
    async fn tls_backend_is_chosen_and_https_fails_cleanly() {
        super::init_tls();
        super::init_tls(); // idempotent
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
        let rest = crate::api::rest::Rest::new("https://127.0.0.1:9/api/v10", Some("t".into()), 2, None).unwrap();
        assert!(rest.me().await.is_err(), "refused connection → error, not a panic");
        let ws = tokio_tungstenite::connect_async("wss://127.0.0.1:9/").await;
        assert!(ws.is_err());
    }
}
