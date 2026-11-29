//! Account state built from READY + gateway dispatches (pure logic, no I/O).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::api::models::{DM_GUILD, Channel, Guild, Member, Message, Reaction, User, VoiceState, snowflake, sort_channels};
use crate::api::permissions;
use crate::api::rest::lossy_vec;
use crate::voice::Roster;

pub const TYPING_TTL: Duration = Duration::from_secs(9);
const MAX_MESSAGES: usize = 500;

#[derive(Debug, Clone)]
pub enum Change {
    Guilds,
    Channels,
    Messages,
    NewMessage(Message),
    Members,
    Typing,
    Voice,
    Presence,
    Read,
}

#[derive(Default)]
pub struct State {
    pub me: Option<User>,
    pub guilds: Vec<Guild>,
    pub channels: HashMap<String, Vec<Channel>>,
    pub dms: Vec<Channel>,
    pub messages: HashMap<String, Vec<Message>>,
    pub pending: HashMap<String, Vec<Message>>,
    pub history_done: HashSet<String>,
    pub read_state: HashMap<String, String>,
    pub unread: HashSet<String>,
    pub mentions: HashSet<String>,
    pub presence: HashMap<String, String>,
    pub users: HashMap<String, User>,
    pub roster: Roster,
    pub typing: HashMap<String, HashMap<String, (String, Instant)>>,
    pub members: HashMap<String, Vec<Member>>,
    member_items: HashMap<(String, String), Vec<Value>>,
    pub subscribed: HashMap<String, String>,
}

fn sv(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

impl State {
    pub fn me_id(&self) -> String {
        self.me.as_ref().map(|u| u.id.clone()).unwrap_or_default()
    }

    pub fn guild(&self, id: &str) -> Option<&Guild> {
        self.guilds.iter().find(|g| g.id == id)
    }

    pub fn channel(&self, id: &str) -> Option<&Channel> {
        self.dms.iter().chain(self.channels.values().flatten()).find(|c| c.id == id)
    }

    fn channel_mut(&mut self, id: &str) -> Option<&mut Channel> {
        if let Some(c) = self.dms.iter_mut().find(|c| c.id == id) {
            return Some(c);
        }
        self.channels.values_mut().flatten().find(|c| c.id == id)
    }

    /// Channels to show for a guild (or DMs): permission-filtered and in Discord order.
    pub fn visible_channels(&self, guild: &str) -> Vec<Channel> {
        if guild == DM_GUILD {
            return sort_channels(self.dms.clone());
        }
        let chans = self.channels.get(guild).cloned().unwrap_or_default();
        permissions::visible(self.guild(guild), &self.me_id(), sort_channels(chans))
    }

    pub fn is_unread(&self, c: &Channel) -> bool {
        if !c.is_text() {
            return false;
        }
        match &c.last_message_id {
            Some(last) => snowflake(last) > self.read_state.get(&c.id).map(|r| snowflake(r)).unwrap_or(0),
            None => false,
        }
    }

    pub fn status_of(&self, user: &str) -> String {
        self.presence.get(user).cloned().unwrap_or_else(|| "offline".into())
    }

    fn store_presence(&mut self, p: &Value) {
        let uid = {
            let u = sv(p, "user_id");
            if u.is_empty() { p.get("user").map(|u| sv(u, "id")).unwrap_or_default() } else { u }
        };
        if !uid.is_empty() {
            let st = p.get("status").and_then(|s| s.as_str()).unwrap_or("offline").to_string();
            self.presence.insert(uid, st);
        }
    }

    fn voice_name(&self, s: &mut VoiceState) {
        if s.name.is_empty()
            && let Some(m) = &s.member {
                s.name = m.nick.clone().or_else(|| m.user.as_ref().map(|u| u.display().to_string())).unwrap_or_default();
            }
        if s.name.is_empty() {
            s.name = self.users.get(&s.user_id).map(|u| u.display().to_string()).unwrap_or_else(|| s.user_id.clone());
        }
    }

    pub fn apply_ready(&mut self, d: &Value) {
        if let Ok(me) = serde_json::from_value::<User>(d.get("user").cloned().unwrap_or(Value::Null))
            && !me.id.is_empty() {
                self.users.insert(me.id.clone(), me.clone());
                self.me = Some(me);
            }
        let me = self.me_id();
        for u in lossy_vec::<User>(d.get("users").cloned().unwrap_or(Value::Null)) {
            self.users.insert(u.id.clone(), u);
        }
        for rel in d.get("relationships").and_then(|r| r.as_array()).into_iter().flatten() {
            if let Ok(u) = serde_json::from_value::<User>(rel.get("user").cloned().unwrap_or(Value::Null)) {
                self.users.insert(u.id.clone(), u);
            }
        }
        let merged = d.get("merged_members").and_then(|m| m.as_array()).cloned().unwrap_or_default();
        for (i, raw) in d.get("guilds").and_then(|g| g.as_array()).into_iter().flatten().enumerate() {
            let Ok(mut g) = serde_json::from_value::<Guild>(raw.clone()) else { continue };
            if g.unavailable || g.id.is_empty() {
                continue;
            }
            let mine = merged
                .get(i)
                .and_then(|l| l.as_array())
                .and_then(|l| l.iter().find(|m| sv(m, "user_id") == me).cloned())
                .or_else(|| {
                    raw.get("members")?.as_array()?.iter().find(|m| m.get("user").map(|u| sv(u, "id")) == Some(me.clone())).cloned()
                });
            g.my_roles = mine.map(|m| lossy_vec::<String>(m.get("roles").cloned().unwrap_or(Value::Null)));
            let mut chans: Vec<Channel> = g.channels.drain(..).chain(g.threads.drain(..)).collect();
            for c in &mut chans {
                c.guild_id = Some(g.id.clone());
            }
            for mut vs in std::mem::take(&mut g.voice_states) {
                vs.guild_id = Some(g.id.clone());
                self.voice_name(&mut vs);
                self.roster.update(vs);
            }
            for p in raw.get("presences").and_then(|p| p.as_array()).into_iter().flatten() {
                self.store_presence(p);
            }
            self.channels.insert(g.id.clone(), chans);
            self.guilds.retain(|x| x.id != g.id);
            self.guilds.push(g);
        }
        self.dms = lossy_vec::<Channel>(d.get("private_channels").cloned().unwrap_or(Value::Null));
        for u in self.dms.iter().flat_map(|c| c.recipients.iter()) {
            self.users.entry(u.id.clone()).or_insert_with(|| u.clone());
        }
        let users = self.users.clone();
        for (raw, c) in d.get("private_channels").and_then(|p| p.as_array()).into_iter().flatten().zip(self.dms.iter_mut()) {
            if c.recipients.is_empty()
                && let Some(ids) = raw.get("recipient_ids").and_then(|r| r.as_array()) {
                    c.recipients = ids
                        .iter()
                        .filter_map(|i| i.as_str())
                        .map(|i| users.get(i).cloned().unwrap_or(User { id: i.into(), username: i.into(), ..Default::default() }))
                        .collect();
                }
            c.guild_id = Some(DM_GUILD.into());
        }
        let mp = d.get("merged_presences").cloned().unwrap_or(Value::Null);
        let friends = mp.get("friends").and_then(|f| f.as_array()).cloned().unwrap_or_default();
        let guild_lists = mp.get("guilds").and_then(|g| g.as_array()).cloned().unwrap_or_default();
        for p in friends.iter().chain(guild_lists.iter().filter_map(|l| l.as_array()).flatten()) {
            self.store_presence(p);
        }
        for p in d.get("presences").and_then(|p| p.as_array()).into_iter().flatten() {
            self.store_presence(p);
        }
        let rs = d.get("read_state").cloned().unwrap_or(Value::Null);
        let entries = rs.get("entries").cloned().unwrap_or(rs);
        for e in entries.as_array().into_iter().flatten() {
            let (id, last) = (sv(e, "id"), sv(e, "last_message_id"));
            if !id.is_empty() && !last.is_empty() {
                self.read_state.insert(id, last);
            }
        }
        let all: Vec<Channel> = self.dms.iter().chain(self.channels.values().flatten()).cloned().collect();
        for c in all {
            if self.is_unread(&c) {
                self.unread.insert(c.id.clone());
            }
        }
    }

    /// Store a message (deduped; buffered if the channel's history isn't loaded yet).
    pub fn add_message(&mut self, m: Message) -> bool {
        if m.id.is_empty() || m.channel_id.is_empty() {
            return false;
        }
        self.users.entry(m.author.id.clone()).or_insert_with(|| m.author.clone());
        if let Some(c) = self.channel_mut(&m.channel_id) {
            c.last_message_id = Some(m.id.clone());
        }
        if let Some(t) = self.typing.get_mut(&m.channel_id) {
            t.remove(&m.author.id);
        }
        let bucket = match self.messages.get_mut(&m.channel_id) {
            Some(b) => b,
            None => self.pending.entry(m.channel_id.clone()).or_default(),
        };
        if bucket.iter().any(|x| x.id == m.id) {
            return false;
        }
        bucket.push(m);
        if bucket.len() > MAX_MESSAGES {
            let extra = bucket.len() - MAX_MESSAGES;
            bucket.drain(..extra);
        }
        true
    }

    /// History page from REST (`before` = older page). Merges buffered live events.
    pub fn set_history(&mut self, channel: &str, msgs: Vec<Message>, before: bool, limit: usize) {
        if msgs.len() < limit {
            self.history_done.insert(channel.to_string());
        }
        for m in &msgs {
            self.users.entry(m.author.id.clone()).or_insert_with(|| m.author.clone());
        }
        let existing = self.messages.remove(channel).unwrap_or_default();
        let mut all: Vec<Message> = if before { msgs.into_iter().chain(existing).collect() } else { msgs };
        if !before {
            all.extend(self.pending.remove(channel).unwrap_or_default());
        }
        all.sort_by_key(|m| snowflake(&m.id));
        all.dedup_by(|a, b| a.id == b.id);
        self.messages.insert(channel.to_string(), all);
    }

    pub fn replace_message(&mut self, m: Message) {
        if let Some(list) = self.messages.get_mut(&m.channel_id) {
            for x in list.iter_mut().filter(|x| x.id == m.id) {
                let reply = x.referenced_message.take();
                *x = Message { referenced_message: m.referenced_message.clone().or(reply), ..m.clone() };
            }
        }
    }

    pub fn remove_message(&mut self, channel: &str, id: &str) {
        if let Some(list) = self.messages.get_mut(channel) {
            list.retain(|m| m.id != id);
        }
    }

    pub fn apply_reaction(&mut self, channel: &str, id: &str, emoji: &str, delta: i32, by_me: bool) {
        let Some(m) = self.messages.get_mut(channel).and_then(|l| l.iter_mut().find(|m| m.id == id)) else { return };
        match m.reactions.iter().position(|r| r.label() == emoji) {
            Some(i) => {
                let r = &mut m.reactions[i];
                if by_me && (delta > 0) == r.me {
                    return; // already applied locally
                }
                r.count = (r.count as i32 + delta).max(0) as u32;
                if by_me {
                    r.me = delta > 0;
                }
                if r.count == 0 {
                    m.reactions.remove(i);
                }
            }
            None if delta > 0 => m.reactions.push(Reaction {
                emoji: crate::api::models::EmojiRef { id: None, name: Some(emoji.to_string()) },
                count: 1,
                me: by_me,
            }),
            None => {}
        }
    }

    pub fn typing_names(&self, channel: &str) -> Vec<String> {
        let now = Instant::now();
        let mut v: Vec<String> =
            self.typing.get(channel).map(|t| t.values().filter(|(_, at)| now.duration_since(*at) < TYPING_TTL).map(|(n, _)| n.clone()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    fn apply_member_list(&mut self, d: &Value) -> Option<Change> {
        let gid = sv(d, "guild_id");
        let key = (gid.clone(), sv(d, "id"));
        let items = self.member_items.entry(key.clone()).or_default();
        for op in d.get("ops").and_then(|o| o.as_array()).into_iter().flatten() {
            let idx = op.get("index").and_then(|i| i.as_u64()).map(|i| i as usize);
            match op.get("op").and_then(|o| o.as_str()).unwrap_or_default() {
                "SYNC" => {
                    let start = op["range"][0].as_u64().unwrap_or(0) as usize;
                    let new = op.get("items").and_then(|i| i.as_array()).cloned().unwrap_or_default();
                    if start == 0 {
                        *items = new;
                    } else {
                        items.truncate(start);
                        items.extend(new);
                    }
                }
                "INSERT" => {
                    if let Some(i) = idx.filter(|i| *i <= items.len()) {
                        items.insert(i, op.get("item").cloned().unwrap_or(Value::Null));
                    }
                }
                "UPDATE" => {
                    if let Some(i) = idx.filter(|i| *i < items.len()) {
                        items[i] = op.get("item").cloned().unwrap_or(Value::Null);
                    }
                }
                "DELETE" => {
                    if let Some(i) = idx.filter(|i| *i < items.len()) {
                        items.remove(i);
                    }
                }
                "INVALIDATE" => {
                    let lo = op["range"][0].as_u64().unwrap_or(0) as usize;
                    let hi = (op["range"][1].as_u64().unwrap_or(0) as usize + 1).min(items.len());
                    if lo < hi {
                        items.drain(lo..hi);
                    }
                }
                _ => {}
            }
        }
        let items = items.clone();
        let roles: HashMap<String, String> =
            self.guild(&gid).map(|g| g.roles.iter().map(|r| (r.id.clone(), r.name.clone())).collect()).unwrap_or_default();
        let mut out = vec![];
        let mut group = String::new();
        for it in &items {
            if let Some(g) = it.get("group") {
                let id = sv(g, "id");
                group = roles.get(&id).cloned().unwrap_or_else(|| {
                    let mut c = id.chars();
                    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
                });
            } else if let Some(m) = it.get("member") {
                let Ok(user) = serde_json::from_value::<User>(m.get("user").cloned().unwrap_or(Value::Null)) else { continue };
                let status = m.get("presence").and_then(|p| p.get("status")).and_then(|s| s.as_str()).map(String::from)
                    .unwrap_or_else(|| self.status_of(&user.id));
                self.presence.insert(user.id.clone(), status.clone());
                self.users.insert(user.id.clone(), user.clone());
                out.push(Member { nick: m.get("nick").and_then(|n| n.as_str()).map(String::from), user, status, group: group.clone() });
            }
        }
        let channel = self.subscribed.get(&gid).cloned()?;
        self.members.insert(channel, out);
        Some(Change::Members)
    }

    /// Apply a gateway dispatch; returns what changed (for the UI to redraw / notify).
    pub fn apply(&mut self, name: &str, d: &Value) -> Vec<Change> {
        let me = self.me_id();
        match name {
            "READY" => {
                self.apply_ready(d);
                vec![Change::Guilds]
            }
            "MESSAGE_CREATE" => {
                let Ok(m) = serde_json::from_value::<Message>(d.clone()) else { return vec![] };
                if m.author.id == me {
                    self.read_state.insert(m.channel_id.clone(), m.id.clone());
                }
                if self.add_message(m.clone()) { vec![Change::NewMessage(m)] } else { vec![] }
            }
            "MESSAGE_UPDATE" => {
                if d.get("author").is_none() {
                    return vec![];
                }
                let Ok(m) = serde_json::from_value::<Message>(d.clone()) else { return vec![] };
                self.replace_message(m);
                vec![Change::Messages]
            }
            "MESSAGE_DELETE" => {
                let ch = sv(d, "channel_id");
                self.remove_message(&ch, &sv(d, "id"));
                vec![Change::Messages]
            }
            "MESSAGE_REACTION_ADD" | "MESSAGE_REACTION_REMOVE" => {
                let e = d.get("emoji").cloned().unwrap_or(Value::Null);
                let name_ = e.get("name").and_then(|n| n.as_str()).unwrap_or("?");
                let emoji = if e.get("id").is_some_and(|i| !i.is_null()) { format!(":{name_}:") } else { name_.to_string() };
                let ch = sv(d, "channel_id");
                let delta = if name.ends_with("ADD") { 1 } else { -1 };
                self.apply_reaction(&ch, &sv(d, "message_id"), &emoji, delta, sv(d, "user_id") == me);
                vec![Change::Messages]
            }
            "TYPING_START" => {
                let uid = sv(d, "user_id");
                if uid == me {
                    return vec![];
                }
                let ch = sv(d, "channel_id");
                let member = d.get("member").cloned().unwrap_or(Value::Null);
                let name = member
                    .get("nick")
                    .and_then(|n| n.as_str())
                    .map(String::from)
                    .or_else(|| serde_json::from_value::<User>(member.get("user").cloned()?).ok().map(|u| u.display().to_string()))
                    .or_else(|| self.users.get(&uid).map(|u| u.display().to_string()))
                    .unwrap_or_else(|| uid.clone());
                self.typing.entry(ch.clone()).or_default().insert(uid, (name, Instant::now()));
                vec![Change::Typing]
            }
            "PRESENCE_UPDATE" => {
                self.store_presence(d);
                let uid = d.get("user").map(|u| sv(u, "id")).unwrap_or_default();
                let st = self.status_of(&uid);
                for list in self.members.values_mut() {
                    for m in list.iter_mut().filter(|m| m.user.id == uid) {
                        m.status = st.clone();
                    }
                }
                vec![Change::Presence]
            }
            "VOICE_STATE_UPDATE" => {
                let Ok(mut vs) = serde_json::from_value::<VoiceState>(d.clone()) else { return vec![] };
                self.voice_name(&mut vs);
                self.roster.update(vs);
                vec![Change::Voice]
            }
            "GUILD_MEMBER_LIST_UPDATE" => self.apply_member_list(d).into_iter().collect(),
            "MESSAGE_ACK" => {
                let ch = sv(d, "channel_id");
                self.read_state.insert(ch.clone(), sv(d, "message_id"));
                self.unread.remove(&ch);
                vec![Change::Read]
            }
            "GUILD_CREATE" => {
                self.apply_ready(&serde_json::json!({"guilds": [d], "user": self.me}));
                vec![Change::Guilds]
            }
            "GUILD_DELETE" => {
                let id = sv(d, "id");
                self.guilds.retain(|g| g.id != id);
                self.channels.remove(&id);
                vec![Change::Guilds]
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE" | "THREAD_CREATE" | "THREAD_UPDATE" | "THREAD_DELETE" => {
                let Ok(c) = serde_json::from_value::<Channel>(d.clone()) else { return vec![] };
                let guild = c.guild();
                let bucket = if c.is_dm() { &mut self.dms } else { self.channels.entry(guild.clone()).or_default() };
                bucket.retain(|x| x.id != c.id);
                if !name.ends_with("DELETE") {
                    bucket.push(c);
                }
                vec![Change::Channels]
            }
            _ => vec![],
        }
    }

    /// Members for the sidebar: lazy list if we have it, else DM recipients / people seen.
    pub fn members_for(&self, channel: &Channel) -> Vec<Member> {
        if let Some(m) = self.members.get(&channel.id).filter(|m| !m.is_empty()) {
            return m.clone();
        }
        let mut users: Vec<User> = if channel.is_dm() {
            channel.recipients.iter().cloned().chain(self.me.clone()).collect()
        } else {
            let mut seen: Vec<User> = vec![];
            for m in self.messages.get(&channel.id).into_iter().flatten() {
                if !seen.iter().any(|u| u.id == m.author.id) {
                    seen.push(m.author.clone());
                }
            }
            seen
        };
        users.sort_by_key(|u| u.display().to_lowercase());
        users
            .into_iter()
            .map(|u| {
                let status = self.status_of(&u.id);
                let group = if status == "offline" { "Offline" } else { "Online" }.to_string();
                Member { user: u, nick: None, status, group }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ready() -> Value {
        json!({
            "session_id": "s", "user": {"id": "1", "username": "kaori"},
            "guilds": [{
                "id": "100", "name": "G", "owner_id": "9",
                "roles": [{"id": "100", "permissions": "1024"}, {"id": "501", "name": "Mods", "permissions": "0"}],
                "members": [{"user": {"id": "1"}, "roles": ["501"]}],
                "channels": [
                    {"id": "110", "name": "general", "type": 0, "last_message_id": "1120"},
                    {"id": "113", "name": "secret", "type": 0, "permission_overwrites": [{"id": "100", "type": 0, "allow": "0", "deny": "1024"}]},
                    {"id": "112", "name": "lounge", "type": 2}
                ],
                "threads": [{"id": "115", "name": "notes", "type": 11, "parent_id": "110"}],
                "voice_states": [{"user_id": "4", "channel_id": "112", "self_mute": true, "member": {"nick": "Bob"}}],
                "presences": [{"user": {"id": "3"}, "status": "idle"}]
            }],
            "private_channels": [{"id": "900", "type": 1, "recipients": [{"id": "3", "username": "alice"}], "last_message_id": "7"},
                                 {"id": "901", "type": 3, "name": "gang", "recipient_ids": ["3"], "last_message_id": "8"}],
            "read_state": {"entries": [{"id": "110", "last_message_id": "1100"}, {"id": "900", "last_message_id": "7"}]}
        })
    }

    #[test]
    fn ready_permissions_unread_voice() {
        let mut s = State::default();
        s.apply("READY", &ready());
        assert_eq!(s.me_id(), "1");
        let names: Vec<String> = s.visible_channels("100").iter().map(|c| c.label()).collect();
        assert_eq!(names, ["general", "notes", "lounge"]); // secret hidden, thread under parent
        assert!(s.unread.contains("110") && !s.unread.contains("900") && s.unread.contains("901"));
        assert_eq!(s.roster.in_channel("112")[0].name, "Bob");
        assert_eq!(s.status_of("3"), "idle");
        assert_eq!(s.visible_channels(DM_GUILD)[0].label(), "gang");
        assert_eq!(s.visible_channels(DM_GUILD)[0].recipients[0].username, "alice");
    }

    #[test]
    fn messages_pending_history_and_events() {
        let mut s = State::default();
        s.apply("READY", &ready());
        // live event before history is loaded -> buffered, merged on load
        let ch = s.apply("MESSAGE_CREATE", &json!({"id": "1200", "channel_id": "110", "content": "live", "author": {"id": "3"}}));
        assert!(matches!(ch[0], Change::NewMessage(_)));
        s.set_history("110", vec![Message { id: "1150".into(), channel_id: "110".into(), ..Default::default() }], false, 50);
        assert_eq!(s.messages["110"].iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["1150", "1200"]);
        assert!(s.history_done.contains("110"));
        assert!(s.apply("MESSAGE_CREATE", &json!({"id": "1200", "channel_id": "110", "author": {}})).is_empty(), "dedupe");
        s.apply("MESSAGE_UPDATE", &json!({"id": "1200", "channel_id": "110", "content": "edited", "author": {"id": "3"}, "edited_timestamp": "x"}));
        assert_eq!(s.messages["110"][1].content, "edited");
        s.apply("MESSAGE_REACTION_ADD", &json!({"channel_id": "110", "message_id": "1200", "user_id": "3", "emoji": {"name": "🔥"}}));
        s.apply("MESSAGE_REACTION_ADD", &json!({"channel_id": "110", "message_id": "1200", "user_id": "1", "emoji": {"name": "🔥"}}));
        assert_eq!((s.messages["110"][1].reactions[0].count, s.messages["110"][1].reactions[0].me), (2, true));
        s.apply("MESSAGE_DELETE", &json!({"id": "1200", "channel_id": "110"}));
        assert_eq!(s.messages["110"].len(), 1);
        s.apply("TYPING_START", &json!({"channel_id": "110", "user_id": "3", "member": {"nick": "Alice"}}));
        assert_eq!(s.typing_names("110"), ["Alice"]);
        s.apply("VOICE_STATE_UPDATE", &json!({"user_id": "4", "channel_id": null}));
        assert!(s.roster.in_channel("112").is_empty());
        assert!(s.apply("MESSAGE_CREATE", &json!({"broken": true})).is_empty());
    }

    #[test]
    fn lazy_member_list() {
        let mut s = State::default();
        s.apply("READY", &ready());
        s.subscribed.insert("100".into(), "110".into());
        let ch = s.apply("GUILD_MEMBER_LIST_UPDATE", &json!({"guild_id": "100", "id": "everyone", "ops": [{"op": "SYNC", "range": [0, 99], "items": [
            {"group": {"id": "online"}}, {"member": {"user": {"id": "3", "username": "alice"}, "presence": {"status": "idle"}}},
            {"group": {"id": "offline"}}, {"member": {"user": {"id": "8", "username": "zed"}}}]}]}));
        assert!(matches!(ch.as_slice(), [Change::Members]));
        let m = &s.members["110"];
        assert_eq!((m[0].display(), m[0].status.as_str(), m[0].group.as_str()), ("alice".to_string(), "idle", "Online"));
        assert_eq!(m[1].group, "Offline");
    }
}
