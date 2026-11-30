//! Offline demo account: fake servers, threads, DMs, group DM, voice channels, images and
//! GIFs. Zero network access. It speaks the same READY / dispatch JSON as Discord.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::api::models::{Message, User, snowflake};
use crate::gateway::GwCommand;
use crate::media::demo_image;

pub struct Demo {
    pub me: User,
    next: u64,
    messages: HashMap<String, Vec<Message>>,
    voice: HashMap<String, Value>,
    uploads: HashMap<String, PathBuf>,
}

fn user(id: &str, name: &str, display: &str, bot: bool) -> Value {
    json!({"id": id, "username": name, "global_name": display, "bot": bot})
}

impl Demo {
    pub fn new() -> Self {
        let me: User = serde_json::from_value(user("1", "you", "You", false)).unwrap_or_default();
        let mut d = Self { me, next: 1_000_000, messages: HashMap::new(), voice: HashMap::new(), uploads: HashMap::new() };
        let (alice, bob, carol, bot) = (user("3", "alice", "Alice", false), user("4", "bob", "Bob", false), user("5", "carol", "Carol", false), user("2", "echo", "EchoBot", true));
        for i in 1..=80 {
            let who = if i % 2 == 0 { &alice } else { &bob };
            d.push("110", who.clone(), &format!("older message #{i}"), None);
        }
        let seed: [(&str, &Value, &str); 9] = [
            ("110", &alice, "Welcome to XX Kaori demo mode - nothing here touches the network."),
            ("110", &bot, "Press S for settings, A for accounts, V for voice, ? for help. Try :fire: :skull: :cat:"),
            ("110", &alice, "↑/↓ selects a message, Enter opens its menu: reply, edit, delete, encrypt, open image, bookmark."),
            ("111", &bot, "Themes: black, blue, green - switch them in Settings (S) or with F2."),
            ("113", &alice, "v1.0: rewritten in Rust - instant start, smooth scrolling"),
            ("210", &alice, "Green-on-black forever."),
            ("900", &alice, "Hey! This is a direct message."),
            ("901", &bob, "brb, compiling the kernel"),
            ("902", &carol, "group DM: three terminals, one chat"),
        ];
        for (c, who, text) in seed {
            d.push(c, who.clone(), text, None);
        }
        let mut pic = d.push("110", bob.clone(), "screenshot of my rice", None);
        pic["attachments"] = json!([{"filename": "rice.png", "url": "demo://image/1", "content_type": "image/png", "size": 4096}]);
        d.store("110", pic);
        let mut gif = d.push("110", carol.clone(), "https://tenor.com/view/demo", None);
        gif["embeds"] = json!([{"type": "gifv", "url": "https://tenor.com/view/demo", "thumbnail": {"url": "demo://gif/2"}}]);
        gif["reactions"] = json!([{"emoji": {"name": "🔥"}, "count": 2, "me": false}, {"emoji": {"name": "👀"}, "count": 1}]);
        d.store("110", gif);
        for (uid, ch, extra) in [("4", "112", json!({"self_mute": true, "member": {"nick": "Bob"}})),
                                 ("5", "112", json!({"self_deaf": true, "member": {"nick": "Carol"}})),
                                 ("3", "114", json!({"self_stream": true, "member": {"nick": "Alice"}}))] {
            let mut v = json!({"user_id": uid, "channel_id": ch, "guild_id": "100"});
            if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            d.voice.insert(uid.into(), v);
        }
        d
    }

    fn id(&mut self) -> String {
        self.next += 1;
        self.next.to_string()
    }

    fn push(&mut self, channel: &str, author: Value, content: &str, reply: Option<&Message>) -> Value {
        let id = self.id();
        let mut v = json!({"id": id, "channel_id": channel, "author": author, "content": content,
                           "timestamp": chrono::Utc::now().to_rfc3339()});
        if let Some(r) = reply {
            v["type"] = json!(19);
            v["referenced_message"] = json!({"id": r.id, "author": {"username": r.author.username, "global_name": r.author.global_name}, "content": r.content});
        }
        self.store(channel, v.clone());
        v
    }

    fn store(&mut self, channel: &str, v: Value) {
        let m: Message = serde_json::from_value(v).unwrap_or_default();
        let list = self.messages.entry(channel.to_string()).or_default();
        list.retain(|x| x.id != m.id);
        list.push(m);
    }

    pub fn ready(&self) -> Value {
        let last = |c: &str| self.messages.get(c).and_then(|l| l.last()).map(|m| m.id.clone());
        json!({
            "session_id": "demo",
            "user": user("1", "you", "You", false),
            "guilds": [{
                "id": "100", "name": "Kaori lab", "owner_id": "1",
                "roles": [{"id": "100", "name": "@everyone", "permissions": "1024"}],
                "members": [{"user": {"id": "1"}, "roles": []}],
                "channels": [
                    {"id": "110", "name": "general", "type": 0, "position": 0, "last_message_id": last("110")},
                    {"id": "111", "name": "themes", "type": 0, "position": 1, "last_message_id": last("111")},
                    {"id": "119", "name": "Voice", "type": 4, "position": 2},
                    {"id": "112", "name": "lounge", "type": 2, "position": 0, "parent_id": "119"},
                    {"id": "114", "name": "gaming", "type": 2, "position": 1, "parent_id": "119"}
                ],
                "threads": [{"id": "113", "name": "release-notes", "type": 11, "parent_id": "110", "last_message_id": last("113")}],
                "voice_states": self.voice.values().collect::<Vec<_>>(),
                "presences": [{"user": {"id": "3"}, "status": "idle"}, {"user": {"id": "4"}, "status": "dnd"},
                              {"user": {"id": "5"}, "status": "online"}, {"user": {"id": "2"}, "status": "online"}]
            }, {
                "id": "200", "name": "Retro Terminals", "owner_id": "9",
                "channels": [{"id": "210", "name": "vt100", "type": 0, "last_message_id": last("210")},
                             {"id": "211", "name": "ansi-art", "type": 0}]
            }],
            "private_channels": [
                {"id": "900", "type": 1, "recipients": [user("3", "alice", "Alice", false)], "last_message_id": last("900")},
                {"id": "901", "type": 1, "recipients": [user("4", "bob", "Bob", false)], "last_message_id": last("901")},
                {"id": "902", "type": 3, "name": "terminal gang", "recipients": [user("3", "alice", "Alice", false),
                    user("4", "bob", "Bob", false), user("5", "carol", "Carol", false)], "last_message_id": last("902")}
            ],
            "read_state": {"entries": [{"id": "110", "last_message_id": last("110")}, {"id": "900", "last_message_id": last("900")}]}
        })
    }

    pub fn history(&self, channel: &str, limit: usize, before: Option<&str>) -> Vec<Message> {
        let list = self.messages.get(channel).cloned().unwrap_or_default();
        let filtered: Vec<Message> = match before {
            Some(b) => list.into_iter().filter(|m| snowflake(&m.id) < snowflake(b)).collect(),
            None => list,
        };
        let start = filtered.len().saturating_sub(limit);
        filtered[start..].to_vec()
    }

    /// Returns the sent message + delayed follow-up dispatches (typing, echo, ping-mention).
    pub fn send(&mut self, channel: &str, content: &str, reply: Option<&str>, files: &[PathBuf]) -> (Message, Vec<(u64, String, Value)>) {
        let reply_msg = reply.and_then(|r| self.messages.get(channel)?.iter().find(|m| m.id == r).cloned());
        let mut v = self.push(channel, user("1", "you", "You", false), content, reply_msg.as_ref());
        if !files.is_empty() {
            let atts: Vec<Value> = files
                .iter()
                .map(|p| {
                    let abs = p.canonicalize().unwrap_or_else(|_| p.clone());
                    let url = format!("file://{}", abs.display());
                    self.uploads.insert(url.clone(), abs);
                    json!({"filename": p.file_name().and_then(|n| n.to_str()).unwrap_or("file"), "url": url, "content_type": "image/png"})
                })
                .collect();
            v["attachments"] = Value::Array(atts);
            self.store(channel, v.clone());
        }
        if content.starts_with("https://tenor.com") {
            v["embeds"] = json!([{"type": "gifv", "url": content, "thumbnail": {"url": "demo://gif/3"}}]);
            self.store(channel, v.clone());
        }
        let msg: Message = serde_json::from_value(v).unwrap_or_default();
        let mut later = vec![(200, "TYPING_START".to_string(), json!({"channel_id": channel, "user_id": "2", "member": {"nick": "EchoBot"}}))];
        let echo_id = self.id();
        later.push((450, "MESSAGE_CREATE".into(), json!({"id": echo_id, "channel_id": channel, "author": user("2", "echo", "EchoBot", true),
            "content": format!("echo: {content}"), "timestamp": chrono::Utc::now().to_rfc3339()})));
        if content.to_lowercase().contains("ping") {
            let target = if channel == "111" { "110" } else { "111" };
            let id = self.id();
            later.push((700, "MESSAGE_CREATE".into(), json!({"id": id, "channel_id": target, "guild_id": "100",
                "author": user("3", "alice", "Alice", false), "content": "<@1> pong! you got pinged :tada:",
                "mentions": [{"id": "1"}], "timestamp": chrono::Utc::now().to_rfc3339()})));
        }
        (msg, later)
    }

    /// Keep delayed demo messages in history once they "arrive".
    pub fn record(&mut self, name: &str, data: &Value) {
        if name == "MESSAGE_CREATE"
            && let Some(ch) = data.get("channel_id").and_then(|c| c.as_str()).map(String::from) {
                self.store(&ch, data.clone());
            }
    }

    pub fn edit(&mut self, channel: &str, id: &str, content: &str) -> Result<Message, String> {
        let m = self.messages.get_mut(channel).and_then(|l| l.iter_mut().find(|m| m.id == id)).ok_or("Unknown Message")?;
        if m.author.id != "1" {
            return Err("HTTP 403: Cannot edit a message authored by another user".into());
        }
        m.content = content.into();
        m.edited_timestamp = Some(chrono::Utc::now().to_rfc3339());
        Ok(m.clone())
    }

    pub fn delete(&mut self, channel: &str, id: &str) -> Result<(), String> {
        let list = self.messages.get_mut(channel).ok_or("Unknown Channel")?;
        match list.iter().position(|m| m.id == id) {
            Some(i) if list[i].author.id == "1" => {
                list.remove(i);
                Ok(())
            }
            Some(_) => Err("HTTP 403: Missing Permissions".into()),
            None => Err("Unknown Message".into()),
        }
    }

    pub fn react(&mut self, channel: &str, id: &str, emoji: &str, _add: bool) -> Value {
        json!({"channel_id": channel, "message_id": id, "user_id": "1", "emoji": {"name": emoji}})
    }

    pub fn command(&mut self, cmd: &GwCommand) -> Vec<(String, Value)> {
        match cmd {
            GwCommand::VoiceState { guild, channel, mute, deaf } => {
                let v = json!({"user_id": "1", "channel_id": channel, "guild_id": guild, "self_mute": mute, "self_deaf": deaf,
                               "member": {"nick": "You"}});
                if channel.is_some() { self.voice.insert("1".into(), v.clone()); } else { self.voice.remove("1"); }
                vec![("VOICE_STATE_UPDATE".into(), v)]
            }
            GwCommand::LazyMembers { guild, .. } if guild == "100" => {
                let m = |u: Value, s: &str| json!({"member": {"user": u, "presence": {"status": s}}});
                vec![("GUILD_MEMBER_LIST_UPDATE".into(), json!({"guild_id": guild, "id": "everyone", "ops": [{"op": "SYNC", "range": [0, 99], "items": [
                    {"group": {"id": "online"}}, m(user("1", "you", "You", false), "online"), m(user("3", "alice", "Alice", false), "idle"),
                    m(user("4", "bob", "Bob", false), "dnd"), m(user("5", "carol", "Carol", false), "online"), m(user("2", "echo", "EchoBot", true), "online"),
                    {"group": {"id": "offline"}}, m(user("8", "zed", "Zed", false), "offline")]}]}))]
            }
            GwCommand::Presence(s) => vec![("PRESENCE_UPDATE".into(), json!({"user": {"id": "1"}, "status": s}))],
            _ => vec![],
        }
    }

    pub fn gifs(&self, q: &str) -> Vec<(String, String, String)> {
        let names = ["cat typing", "terminal hacker", "ship it", "this is fine", "party parrot", "keyboard smash"];
        let q = q.to_lowercase();
        names
            .iter()
            .enumerate()
            .filter(|(_, n)| q.trim().is_empty() || n.contains(q.trim()))
            .map(|(i, n)| (n.to_string(), format!("https://tenor.com/view/{}-gif-{i}", n.replace(' ', "-")), format!("demo://gif/{i}")))
            .collect()
    }

    pub fn media(&self, url: &str) -> Result<Vec<u8>, String> {
        if let Some(n) = url.strip_prefix("demo://image/") {
            return Ok(demo_image(n.parse().unwrap_or(1), 96, 64, 1));
        }
        if let Some(n) = url.strip_prefix("demo://gif/") {
            return Ok(demo_image(n.parse().unwrap_or(1), 48, 32, 6));
        }
        if let Some(p) = self.uploads.get(url) {
            return std::fs::read(p).map_err(|e| e.to_string());
        }
        Err("demo mode has no network".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::State;

    #[test]
    fn demo_feeds_the_real_state_code() {
        let d = Demo::new();
        let mut s = State::default();
        s.apply("READY", &d.ready());
        assert_eq!(s.guilds.len(), 2);
        let names: Vec<String> = s.visible_channels("100").iter().map(|c| c.label()).collect();
        assert_eq!(names, ["general", "release-notes", "themes", "Voice", "lounge", "gaming"]);
        assert_eq!(s.roster.in_channel("112").len(), 2);
        let h = d.history("110", 50, None);
        assert_eq!(h.len(), 50);
        assert!(h.last().unwrap().media()[0].animated, "newest is Carol's GIF");
        let older = d.history("110", 50, Some(&h[0].id));
        assert!(older.len() == 35 && snowflake(&older.last().unwrap().id) < snowflake(&h[0].id));
        assert!(d.media("demo://gif/2").is_ok() && d.media("https://x").is_err());
        assert_eq!(d.gifs("parrot").len(), 1);
    }

    #[test]
    fn send_edit_delete_voice() {
        let mut d = Demo::new();
        let (m, later) = d.send("110", "ping", None, &[]);
        assert_eq!(later.len(), 3);
        assert!(d.edit("110", &m.id, "pong").unwrap().edited());
        let foreign = d.history("110", 1, Some(&m.id))[0].id.clone();
        assert!(d.edit("110", &foreign, "x").is_err());
        assert!(d.delete("110", &m.id).is_ok());
        let ev = d.command(&GwCommand::VoiceState { guild: Some("100".into()), channel: Some("112".into()), mute: true, deaf: true });
        assert_eq!(ev[0].0, "VOICE_STATE_UPDATE");
    }
}
