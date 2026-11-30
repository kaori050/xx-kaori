//! User-account gateway: identify (no intents, honest properties), heartbeat, resume,
//! dispatch, presence (op 3), voice state (op 4) and lazy member list (op 14).
//! Connects only to the gateway announced by API_BASE_URL (or an explicit one);
//! `resume_gateway_url` is ignored on purpose.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

#[derive(Debug, Clone)]
pub enum GwEvent {
    Status(String),
    Dispatch(String, Value),
    /// The token was rejected (close code 4004) - back to the login screen.
    AuthFailed,
}

#[derive(Debug, Clone)]
pub enum GwCommand {
    Presence(String),
    VoiceState { guild: Option<String>, channel: Option<String>, mute: bool, deaf: bool },
    LazyMembers { guild: String, channel: String },
    Close,
}

const FATAL: [u16; 6] = [4004, 4010, 4011, 4012, 4013, 4014];

pub fn identify_payload(token: &str, status: &str) -> Value {
    json!({"op": 2, "d": {
        "token": token,
        "properties": {"os": std::env::consts::OS, "browser": "xx-kaori", "device": "xx-kaori"},
        "presence": {"status": status, "since": 0, "activities": [], "afk": false},
        "compress": false,
    }})
}

pub fn command_payload(cmd: &GwCommand, status: &str) -> Option<Value> {
    Some(match cmd {
        GwCommand::Presence(s) => json!({"op": 3, "d": {"status": s, "since": 0, "activities": [], "afk": false}}),
        GwCommand::VoiceState { guild, channel, mute, deaf } => json!({"op": 4, "d": {
            "guild_id": guild, "channel_id": channel, "self_mute": mute, "self_deaf": deaf, "self_video": false}}),
        GwCommand::LazyMembers { guild, channel } => json!({"op": 14, "d": {
            "guild_id": guild, "typing": true, "activities": true, "threads": false,
            "channels": {channel.as_str(): [[0, 99]]}}}),
        GwCommand::Close => {
            let _ = status;
            return None;
        }
    })
}

/// Run the gateway until closed or a fatal error. Events go to `events`, commands come from `cmds`.
pub async fn run(url: String, token: String, events: mpsc::UnboundedSender<GwEvent>, mut cmds: mpsc::UnboundedReceiver<GwCommand>) {
    let mut status = "online".to_string();
    let mut session: Option<String> = None;
    let mut seq: Option<i64> = None;
    let mut backoff = 1u64;
    loop {
        let _ = events.send(GwEvent::Status("connecting".into()));
        let conn = tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async(url.as_str())).await;
        let (ws, _) = match conn {
            Ok(Ok(ok)) => ok,
            Ok(Err(e)) => {
                let _ = events.send(GwEvent::Status(format!("gateway error: {e}")));
                if !wait_or_quit(&mut cmds, backoff).await { return; }
                backoff = (backoff * 2).min(60);
                continue;
            }
            Err(_) => {
                let _ = events.send(GwEvent::Status("gateway timeout".into()));
                if !wait_or_quit(&mut cmds, backoff).await { return; }
                backoff = (backoff * 2).min(60);
                continue;
            }
        };
        let (mut tx, mut rx) = ws.split();
        let mut heartbeat = tokio::time::interval(Duration::from_secs(3600));
        heartbeat.reset();
        let mut acked = true;
        let mut close_code: Option<u16> = None;
        let mut quit = false;
        loop {
            tokio::select! {
                frame = rx.next() => {
                    let Some(Ok(frame)) = frame else { break };
                    let text = match frame {
                        WsMessage::Text(t) => t.to_string(),
                        WsMessage::Close(Some(CloseFrame { code, .. })) => { close_code = Some(code.into()); break }
                        WsMessage::Close(None) => break,
                        _ => continue,
                    };
                    let Ok(p) = serde_json::from_str::<Value>(&text) else { continue };
                    if let Some(s) = p.get("s").and_then(|s| s.as_i64()) { seq = Some(s); }
                    match p.get("op").and_then(|o| o.as_i64()).unwrap_or(-1) {
                        10 => {
                            let ms = p["d"]["heartbeat_interval"].as_f64().unwrap_or(41250.0).max(1000.0);
                            heartbeat = tokio::time::interval(Duration::from_millis(ms as u64));
                            heartbeat.reset();
                            let hello = match &session {
                                Some(sid) => json!({"op": 6, "d": {"token": token, "session_id": sid, "seq": seq}}),
                                None => identify_payload(&token, &status),
                            };
                            if tx.send(WsMessage::Text(hello.to_string().into())).await.is_err() { break }
                        }
                        11 => acked = true,
                        1 => { let _ = tx.send(WsMessage::Text(json!({"op": 1, "d": seq}).to_string().into())).await; }
                        7 => break,
                        9 => {
                            if !p["d"].as_bool().unwrap_or(false) { session = None; seq = None; }
                            tokio::time::sleep(Duration::from_millis(1500)).await;
                            let again = identify_payload(&token, &status);
                            if tx.send(WsMessage::Text(again.to_string().into())).await.is_err() { break }
                        }
                        0 => {
                            let name = p.get("t").and_then(|t| t.as_str()).unwrap_or_default().to_string();
                            if name == "READY" {
                                session = p["d"]["session_id"].as_str().map(String::from);
                                backoff = 1;
                                let _ = events.send(GwEvent::Status("online".into()));
                            } else if name == "RESUMED" {
                                let _ = events.send(GwEvent::Status("online".into()));
                            }
                            let d = p.get("d").cloned().unwrap_or(Value::Null);
                            if events.send(GwEvent::Dispatch(name, d)).is_err() { return; }
                        }
                        _ => {}
                    }
                }
                _ = heartbeat.tick() => {
                    if !acked { break }  // zombie connection -> reconnect
                    acked = false;
                    if tx.send(WsMessage::Text(json!({"op": 1, "d": seq}).to_string().into())).await.is_err() { break }
                }
                cmd = cmds.recv() => {
                    match cmd {
                        None | Some(GwCommand::Close) => { let _ = tx.send(WsMessage::Close(None)).await; quit = true; break }
                        Some(c) => {
                            if let GwCommand::Presence(s) = &c { status = s.clone(); }
                            if let Some(v) = command_payload(&c, &status) {
                                let _ = tx.send(WsMessage::Text(v.to_string().into())).await;
                            }
                        }
                    }
                }
            }
        }
        if quit {
            return;
        }
        if let Some(code) = close_code.filter(|c| FATAL.contains(c)) {
            let _ = events.send(if code == 4004 { GwEvent::AuthFailed } else { GwEvent::Status(format!("gateway closed ({code})")) });
            return;
        }
        let _ = events.send(GwEvent::Status(format!("reconnecting in {backoff}s")));
        if !wait_or_quit(&mut cmds, backoff).await {
            return;
        }
        backoff = (backoff * 2).min(60);
    }
}

async fn wait_or_quit(cmds: &mut mpsc::UnboundedReceiver<GwCommand>, secs: u64) -> bool {
    let sleep = tokio::time::sleep(Duration::from_secs(secs));
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return true,
            c = cmds.recv() => if matches!(c, None | Some(GwCommand::Close)) { return false },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads() {
        let id = identify_payload("tok", "online");
        assert_eq!(id["op"], 2);
        assert_eq!(id["d"]["token"], "tok");
        assert!(id["d"].get("intents").is_none());
        assert_eq!(id["d"]["properties"]["browser"], "xx-kaori");
        let v = command_payload(&GwCommand::VoiceState { guild: Some("g".into()), channel: None, mute: true, deaf: true }, "online").unwrap();
        assert_eq!(v["op"], 4);
        assert!(v["d"]["channel_id"].is_null());
        let l = command_payload(&GwCommand::LazyMembers { guild: "g".into(), channel: "c".into() }, "online").unwrap();
        assert_eq!(l["d"]["channels"]["c"][0][1], 99);
    }
}
