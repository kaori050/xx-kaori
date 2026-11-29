//! Voice channels.
//!
//! Works: join / leave / switch (gateway op 4), your self-mute / self-deafen flags, a live
//! roster of every voice channel with mute / deafen / live / camera flags.
//! Not implemented: the audio transport itself (voice WebSocket + encrypted UDP RTP + Opus +
//! Discord's mandatory DAVE end-to-end encryption). XX Kaori therefore joins in **monitoring
//! mode** — visible in the channel, muted + deafened by default, never crashing on machines
//! without a sound card. Speaking indicators only arrive over the voice connection, so they
//! stay off in monitoring mode.

use std::collections::HashMap;

use crate::api::models::VoiceState;

#[derive(Debug, Clone, PartialEq)]
pub struct VoiceSession {
    pub guild_id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub ptt: bool,
}

impl VoiceSession {
    pub fn new(guild_id: &str, channel_id: &str, name: &str, ptt: bool) -> Self {
        Self { guild_id: guild_id.into(), channel_id: channel_id.into(), channel_name: name.into(), self_mute: true, self_deaf: true, ptt }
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

/// Why there is no sound on this machine (shown in the voice panel).
pub fn audio_status() -> &'static str {
    "monitoring mode — voice audio (Opus/UDP + DAVE E2EE) isn't implemented yet"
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
        let mut s = VoiceSession::new("g", "c", "lounge", false);
        assert!(s.self_mute && s.self_deaf);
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
