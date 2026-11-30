//! Voice channels.
//!
//! With the `voice` feature (default) XX Kaori really talks: the songbird driver handles
//! Discord's voice protocol - voice WebSocket, UDP/RTP, Opus, transport encryption and the
//! mandatory DAVE end-to-end encryption - and cpal captures the microphone and plays
//! everyone else (see `engine.rs`). Without the feature, or when the connection or the
//! audio devices fail, the client stays in **monitoring mode**: joined, visible, with the
//! live roster, but no audio - and it says so instead of crashing.

// without the `voice` feature the audio pipeline is compiled (and tested) but unused
#[cfg_attr(not(feature = "voice"), allow(dead_code))]
pub mod shared;
#[cfg(feature = "voice")]
pub mod engine;

use std::collections::HashMap;

use crate::api::models::VoiceState;

/// What the gateway told us about the voice server (VOICE_STATE_UPDATE + VOICE_SERVER_UPDATE).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VoiceInfo {
    pub guild_id: String,
    pub channel_id: String,
    pub user_id: String,
    pub session_id: String,
    pub token: String,
    pub endpoint: String,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(feature = "voice"), allow(dead_code))]
pub enum VoiceEvent {
    Connected,
    Disconnected(String),
    Failed(String),
    Info(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    /// waiting for the gateway to hand us a voice server
    Joining,
    Connecting,
    Connected,
    /// joined without audio, with the reason
    Monitoring(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct VoiceSession {
    pub guild_id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub ptt: bool,
    pub link: Link,
    pub session_id: Option<String>,
    pub server: Option<(String, String)>,
}

impl VoiceSession {
    /// `audio` = this build can really talk; otherwise join muted + deafened (monitoring).
    pub fn new(guild_id: &str, channel_id: &str, name: &str, ptt: bool, audio: bool) -> Self {
        Self {
            guild_id: guild_id.into(),
            channel_id: channel_id.into(),
            channel_name: name.into(),
            self_mute: !audio,
            self_deaf: !audio,
            ptt,
            link: if audio { Link::Joining } else { Link::Monitoring(no_audio_reason().into()) },
            session_id: None,
            server: None,
        }
    }
    pub fn status(&self) -> String {
        match &self.link {
            Link::Joining => "joining...".into(),
            Link::Connecting => "connecting to the voice server...".into(),
            Link::Connected => "connected · end-to-end encrypted (DAVE)".into(),
            Link::Monitoring(why) => format!("monitoring mode - {why}"),
        }
    }
    /// Everything needed to open the voice connection, once both gateway events arrived.
    pub fn ready_info(&self, user_id: &str) -> Option<VoiceInfo> {
        let (token, endpoint) = self.server.clone()?;
        Some(VoiceInfo {
            guild_id: self.guild_id.clone(),
            channel_id: self.channel_id.clone(),
            user_id: user_id.into(),
            session_id: self.session_id.clone()?,
            token,
            endpoint,
        })
    }
    /// Discord semantics: unmuting also undeafens.
    pub fn toggle_mute(&mut self) {
        self.self_mute = !self.self_mute;
        if !self.self_mute {
            self.self_deaf = false;
        }
    }
    /// Discord semantics: deafening also mutes.
    pub fn toggle_deaf(&mut self) {
        self.self_deaf = !self.self_deaf;
        if self.self_deaf {
            self.self_mute = true;
        }
    }
}

/// Can this build send and receive audio?
pub fn audio_built() -> bool {
    cfg!(feature = "voice")
}

pub fn no_audio_reason() -> &'static str {
    if audio_built() { "no audio" } else { "this build has no voice support (cargo build --features voice)" }
}

/// Short line for Settings → Voice.
pub fn audio_status() -> String {
    if audio_built() {
        "real voice: Opus over UDP/RTP, DAVE end-to-end encryption · cpal audio".into()
    } else {
        no_audio_reason().into()
    }
}

/// (microphones, outputs) available on this machine.
pub fn list_devices() -> (Vec<String>, Vec<String>) {
    #[cfg(feature = "voice")]
    {
        engine::list_devices()
    }
    #[cfg(not(feature = "voice"))]
    {
        (vec![], vec![])
    }
}

/// The app's handle on audio: the live voice link and the microphone test.
/// Compiles without the `voice` feature too (then everything reports "unavailable").
pub struct Engine {
    pub shared: std::sync::Arc<shared::Shared>,
    #[cfg(feature = "voice")]
    link: Option<engine::VoiceLink>,
    #[cfg(feature = "voice")]
    test: Option<engine::AudioHandle>,
}

impl Engine {
    pub fn new(volume: u16, sensitivity: &str) -> Self {
        Self {
            shared: std::sync::Arc::new(shared::Shared::new(volume, sensitivity)),
            #[cfg(feature = "voice")]
            link: None,
            #[cfg(feature = "voice")]
            test: None,
        }
    }

    /// Open the voice connection (needs a tokio runtime). Errors mean "stay in monitoring mode".
    #[allow(unused_variables)]
    pub fn connect(&mut self, info: VoiceInfo, input: &str, output: &str, events: tokio::sync::mpsc::UnboundedSender<VoiceEvent>) -> Result<(), String> {
        self.hang_up();
        #[cfg(feature = "voice")]
        {
            self.test = None;
            self.shared.take_notes();
            self.link = Some(engine::VoiceLink::start(info, self.shared.clone(), input, output, events)?);
            Ok(())
        }
        #[cfg(not(feature = "voice"))]
        {
            Err(no_audio_reason().into())
        }
    }

    pub fn hang_up(&mut self) {
        #[cfg(feature = "voice")]
        if let Some(l) = self.link.take() {
            l.leave();
        }
    }

    pub fn live(&self) -> bool {
        #[cfg(feature = "voice")]
        {
            self.link.is_some()
        }
        #[cfg(not(feature = "voice"))]
        {
            false
        }
    }

    /// Microphone test outside a call: capture only, drives the level meter.
    #[allow(unused_variables)]
    pub fn mic_test(&mut self, on: bool, input: &str) -> Result<(), String> {
        #[cfg(feature = "voice")]
        {
            self.test = None;
            if on {
                if self.live() {
                    return Err("you're in a call - the meter already shows your microphone".into());
                }
                self.shared.take_notes();
                self.test = Some(engine::AudioHandle::start(self.shared.clone(), input, "default", false));
            }
            Ok(())
        }
        #[cfg(not(feature = "voice"))]
        {
            if on { Err(no_audio_reason().into()) } else { Ok(()) }
        }
    }

    pub fn testing(&self) -> bool {
        #[cfg(feature = "voice")]
        {
            self.test.is_some()
        }
        #[cfg(not(feature = "voice"))]
        {
            false
        }
    }
}

#[derive(Debug, Default)]
pub struct Roster {
    states: HashMap<String, VoiceState>,
}

impl Roster {
    pub fn update(&mut self, mut s: VoiceState) {
        if s.channel_id.is_none() {
            self.states.remove(&s.user_id);
            return;
        }
        if s.name.is_empty()
            && let Some(old) = self.states.get(&s.user_id) {
                s.name = old.name.clone();
            }
        self.states.insert(s.user_id.clone(), s);
    }
    pub fn in_channel(&self, channel: &str) -> Vec<&VoiceState> {
        let mut v: Vec<&VoiceState> = self.states.values().filter(|s| s.channel_id.as_deref() == Some(channel)).collect();
        v.sort_by_key(|s| if s.name.is_empty() { s.user_id.clone() } else { s.name.to_lowercase() });
        v
    }
    pub fn channel_of(&self, user: &str) -> Option<&str> {
        self.states.get(user).and_then(|s| s.channel_id.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vs(u: &str, c: Option<&str>, name: &str) -> VoiceState {
        VoiceState { user_id: u.into(), channel_id: c.map(String::from), name: name.into(), ..Default::default() }
    }

    #[test]
    fn session_semantics() {
        let mut s = VoiceSession::new("g", "c", "lounge", false, false);
        assert!(s.self_mute && s.self_deaf);
        assert!(matches!(s.link, Link::Monitoring(_)) && s.status().starts_with("monitoring"));
        let mut live = VoiceSession::new("g", "c", "lounge", false, true);
        assert!(!live.self_mute && !live.self_deaf && live.link == Link::Joining);
        assert!(live.ready_info("1").is_none());
        live.session_id = Some("sess".into());
        assert!(live.ready_info("1").is_none(), "needs VOICE_SERVER_UPDATE too");
        live.server = Some(("tok".into(), "eu.discord.media:443".into()));
        let info = live.ready_info("1").unwrap();
        assert_eq!((info.session_id.as_str(), info.endpoint.as_str(), info.user_id.as_str()), ("sess", "eu.discord.media:443", "1"));
        s.toggle_mute();
        assert!(!s.self_mute && !s.self_deaf);
        s.toggle_deaf();
        assert!(s.self_deaf && s.self_mute);
    }

    #[test]
    fn roster_updates() {
        let mut r = Roster::default();
        r.update(VoiceState { self_mute: true, ..vs("1", Some("c"), "Bob") });
        r.update(VoiceState { self_deaf: true, self_stream: true, ..vs("2", Some("c"), "Amy") });
        r.update(vs("3", Some("x"), "Zed"));
        assert_eq!(r.in_channel("c").iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Amy", "Bob"]);
        assert_eq!(r.in_channel("c")[0].flags(), "(deafened) (live)");
        r.update(vs("1", None, ""));
        assert_eq!(r.in_channel("c").len(), 1);
        r.update(vs("3", Some("c"), ""));
        assert_eq!(r.channel_of("3"), Some("c"));
        assert_eq!(r.in_channel("c").iter().find(|s| s.user_id == "3").unwrap().name, "Zed");
    }
}
