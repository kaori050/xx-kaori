//! Discord (user-account) data models. Decoding is defensive: every field has a default,
//! so odd or partial gateway payloads never fail the whole event.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

pub const DM_GUILD: &str = "@me";
const TEXT_TYPES: [u8; 8] = [0, 1, 3, 5, 10, 11, 12, 15];
const IMAGE_EXTS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];

/// Accept ids as strings or numbers.
pub fn de_id<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    })
}

fn de_opt_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) if !s.is_empty() => Some(s),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn de_u64_str<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s.parse().unwrap_or(0),
        Value::Number(n) => n.as_u64().unwrap_or(0),
        _ => 0,
    })
}

fn de_lossy<'de, D: Deserializer<'de>, T: Default + serde::de::DeserializeOwned>(d: D) -> Result<T, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

/// Lists: keep every element that decodes, drop the broken ones.
fn de_vec<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(items) => items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect(),
        _ => Vec::new(),
    })
}

pub fn snowflake(id: &str) -> u64 {
    id.parse().unwrap_or(0)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    pub username: String,
    pub global_name: Option<String>,
    pub discriminator: Option<String>,
    pub bot: bool,
    pub email: Option<String>,
    pub mfa_enabled: bool,
    pub premium_type: Option<u8>,
    /// avatar hash (CDN: avatars/{id}/{hash}.png)
    pub avatar: Option<String>,
}

impl User {
    /// Discord CDN URL of the avatar, if the user has one.
    pub fn avatar_url(&self, size: u32) -> Option<String> {
        let h = self.avatar.as_deref().filter(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))?;
        Some(format!("https://cdn.discordapp.com/avatars/{}/{h}.png?size={size}", self.id))
    }
    pub fn display(&self) -> &str {
        match &self.global_name {
            Some(g) if !g.is_empty() => g,
            _ if self.username.is_empty() => "unknown",
            _ => &self.username,
        }
    }
    pub fn handle(&self) -> String {
        match self.discriminator.as_deref() {
            Some(d) if d != "0" && d != "0000" && !d.is_empty() => format!("{}#{d}", self.username),
            _ => format!("@{}", self.username),
        }
    }
    pub fn nitro(&self) -> &'static str {
        match self.premium_type.unwrap_or(0) {
            1 => "Nitro Classic",
            2 => "Nitro",
            3 => "Nitro Basic",
            _ => "none",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Role {
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "de_u64_str")]
    pub permissions: u64,
    pub color: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Overwrite {
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    #[serde(rename = "type", deserialize_with = "de_lossy")]
    pub kind: u8,
    #[serde(deserialize_with = "de_u64_str")]
    pub allow: u64,
    #[serde(deserialize_with = "de_u64_str")]
    pub deny: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Channel {
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(deserialize_with = "de_opt_id")]
    pub guild_id: Option<String>,
    pub position: i64,
    #[serde(deserialize_with = "de_opt_id")]
    pub parent_id: Option<String>,
    #[serde(deserialize_with = "de_vec")]
    pub recipients: Vec<User>,
    #[serde(deserialize_with = "de_vec")]
    pub permission_overwrites: Vec<Overwrite>,
    #[serde(deserialize_with = "de_opt_id")]
    pub last_message_id: Option<String>,
    pub topic: Option<String>,
}

impl Channel {
    pub fn is_text(&self) -> bool {
        TEXT_TYPES.contains(&self.kind)
    }
    pub fn is_voice(&self) -> bool {
        matches!(self.kind, 2 | 13)
    }
    pub fn is_category(&self) -> bool {
        self.kind == 4
    }
    pub fn is_thread(&self) -> bool {
        matches!(self.kind, 10..=12)
    }
    pub fn is_dm(&self) -> bool {
        matches!(self.kind, 1 | 3) || self.guild_id.as_deref() == Some(DM_GUILD)
    }
    pub fn is_group_dm(&self) -> bool {
        self.kind == 3
    }
    pub fn label(&self) -> String {
        match &self.name {
            Some(n) if !n.is_empty() => n.clone(),
            _ if !self.recipients.is_empty() => {
                self.recipients.iter().map(|u| u.display().to_string()).collect::<Vec<_>>().join(", ")
            }
            _ => self.id.clone(),
        }
    }
    pub fn guild(&self) -> String {
        if self.is_dm() { DM_GUILD.into() } else { self.guild_id.clone().unwrap_or_else(|| DM_GUILD.into()) }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Guild {
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    pub name: Option<String>,
    #[serde(deserialize_with = "de_opt_id")]
    pub owner_id: Option<String>,
    #[serde(deserialize_with = "de_vec")]
    pub roles: Vec<Role>,
    #[serde(deserialize_with = "de_vec")]
    pub channels: Vec<Channel>,
    #[serde(deserialize_with = "de_vec")]
    pub threads: Vec<Channel>,
    #[serde(deserialize_with = "de_vec")]
    pub voice_states: Vec<VoiceState>,
    pub properties: Option<Value>,
    pub unavailable: bool,
    /// filled from READY members: None = unknown (don't hide channels)
    #[serde(skip)]
    pub my_roles: Option<Vec<String>>,
}

impl Guild {
    pub fn title(&self) -> String {
        self.name
            .clone()
            .or_else(|| self.properties.as_ref().and_then(|p| p.get("name")).and_then(|n| n.as_str()).map(String::from))
            .unwrap_or_else(|| "(unavailable)".into())
    }
    pub fn owner(&self) -> Option<String> {
        self.owner_id.clone().or_else(|| {
            self.properties.as_ref().and_then(|p| p.get("owner_id")).and_then(|v| v.as_str()).map(String::from)
        })
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Attachment {
    pub filename: String,
    pub url: String,
    pub proxy_url: Option<String>,
    pub content_type: Option<String>,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl Attachment {
    pub fn is_image(&self) -> bool {
        self.content_type.as_deref().is_some_and(|c| c.starts_with("image/"))
            || IMAGE_EXTS.iter().any(|e| self.filename.to_ascii_lowercase().ends_with(e))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EmbedImage {
    pub url: Option<String>,
    pub proxy_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Embed {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub url: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<EmbedImage>,
    pub thumbnail: Option<EmbedImage>,
}

/// Something we can show as an image/GIF.
#[derive(Debug, Clone, PartialEq)]
pub struct Media {
    pub url: String,
    pub fetch_url: String,
    pub filename: String,
    pub animated: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EmojiRef {
    pub id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Reaction {
    pub emoji: EmojiRef,
    pub count: u32,
    pub me: bool,
}

impl Reaction {
    pub fn label(&self) -> String {
        let name = self.emoji.name.clone().unwrap_or_else(|| "?".into());
        if self.emoji.id.is_some() { format!(":{name}:") } else { name }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Message {
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    #[serde(deserialize_with = "de_id")]
    pub channel_id: String,
    #[serde(deserialize_with = "de_opt_id")]
    pub guild_id: Option<String>,
    #[serde(deserialize_with = "de_lossy")]
    pub author: User,
    #[serde(deserialize_with = "de_lossy")]
    pub content: String,
    pub timestamp: Option<String>,
    pub edited_timestamp: Option<String>,
    #[serde(deserialize_with = "de_vec")]
    pub attachments: Vec<Attachment>,
    #[serde(deserialize_with = "de_vec")]
    pub embeds: Vec<Embed>,
    #[serde(deserialize_with = "de_vec")]
    pub mentions: Vec<User>,
    #[serde(deserialize_with = "de_vec")]
    pub reactions: Vec<Reaction>,
    #[serde(deserialize_with = "de_lossy")]
    pub referenced_message: Option<Box<Message>>,
    #[serde(rename = "type")]
    pub kind: u8,
}

impl Message {
    pub fn time(&self) -> DateTime<Utc> {
        self.timestamp
            .as_deref()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_default())
    }
    pub fn edited(&self) -> bool {
        self.edited_timestamp.is_some()
    }
    pub fn mentions_user(&self, id: &str) -> bool {
        self.mentions.iter().any(|u| u.id == id) || self.content.contains(&format!("<@{id}>"))
    }
    /// Text to show when `content` is empty (embeds / stickers).
    pub fn body(&self) -> String {
        if !self.content.is_empty() {
            return self.content.clone();
        }
        self.embeds
            .iter()
            .filter_map(|e| e.title.clone().or_else(|| e.description.clone()))
            .map(|t| format!("[{t}]"))
            .collect::<Vec<_>>()
            .join(" | ")
    }
    pub fn media(&self) -> Vec<Media> {
        let mut out: Vec<Media> = self
            .attachments
            .iter()
            .filter(|a| a.is_image())
            .map(|a| Media {
                url: a.url.clone(),
                fetch_url: a.proxy_url.clone().filter(|u| !u.is_empty()).unwrap_or_else(|| a.url.clone()),
                filename: a.filename.clone(),
                animated: a.content_type.as_deref() == Some("image/gif") || a.filename.to_ascii_lowercase().ends_with(".gif"),
            })
            .collect();
        for e in &self.embeds {
            if let Some(img) = e.image.as_ref().or(e.thumbnail.as_ref())
                && let Some(fetch) = img.proxy_url.clone().or_else(|| img.url.clone())
                    && !out.iter().any(|m| m.fetch_url == fetch) {
                        let url = e.url.clone().or_else(|| img.url.clone()).unwrap_or_else(|| fetch.clone());
                        let name = url.rsplit('/').next().unwrap_or("image").chars().take(60).collect();
                        let animated = e.kind.as_deref() == Some("gifv") || fetch.to_ascii_lowercase().contains(".gif");
                        out.push(Media { url, fetch_url: fetch, filename: name, animated });
                    }
        }
        if out.is_empty() {
            for w in self.content.split_whitespace() {
                let base = w.split('?').next().unwrap_or("").to_ascii_lowercase();
                if w.starts_with("https://") && IMAGE_EXTS.iter().any(|e| base.ends_with(e)) {
                    out.push(Media {
                        url: w.into(),
                        fetch_url: w.into(),
                        filename: w.rsplit('/').next().unwrap_or(w).chars().take(60).collect(),
                        animated: base.ends_with(".gif"),
                    });
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MemberRef {
    pub user: Option<User>,
    pub nick: Option<String>,
    #[serde(deserialize_with = "de_vec")]
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct VoiceState {
    #[serde(deserialize_with = "de_id")]
    pub user_id: String,
    #[serde(deserialize_with = "de_opt_id")]
    pub channel_id: Option<String>,
    #[serde(deserialize_with = "de_opt_id")]
    pub guild_id: Option<String>,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub mute: bool,
    pub deaf: bool,
    pub self_stream: bool,
    pub self_video: bool,
    pub suppress: bool,
    pub member: Option<MemberRef>,
    #[serde(skip)]
    pub name: String,
    #[serde(skip)]
    pub speaking: bool,
}

impl VoiceState {
    pub fn muted(&self) -> bool {
        self.self_mute || self.mute || self.suppress
    }
    pub fn deafened(&self) -> bool {
        self.self_deaf || self.deaf
    }
    pub fn flags(&self) -> String {
        let mut p = vec![];
        if self.speaking {
            p.push("speaking");
        }
        if self.deafened() {
            p.push("deafened");
        } else if self.muted() {
            p.push("muted");
        }
        if self.self_stream {
            p.push("live");
        }
        if self.self_video {
            p.push("camera");
        }
        p.iter().map(|s| format!("({s})")).collect::<Vec<_>>().join(" ")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub user: User,
    pub nick: Option<String>,
    pub status: String,
    pub group: String,
}

impl Member {
    pub fn display(&self) -> String {
        self.nick.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| self.user.display().to_string())
    }
}

/// Discord ordering: uncategorised first, then each category with its children,
/// threads right below their parent. DMs: most recent first.
pub fn sort_channels(mut chans: Vec<Channel>) -> Vec<Channel> {
    if !chans.is_empty() && chans.iter().all(|c| c.is_dm()) {
        chans.sort_by_key(|c| std::cmp::Reverse(snowflake(c.last_message_id.as_deref().unwrap_or("0"))));
        return chans;
    }
    let (threads, rest): (Vec<Channel>, Vec<Channel>) = chans.into_iter().partition(|c| c.is_thread());
    let cats: Vec<&Channel> = {
        let mut c: Vec<&Channel> = rest.iter().filter(|c| c.is_category()).collect();
        c.sort_by_key(|c| (c.position, snowflake(&c.id)));
        c
    };
    let cat_ids: Vec<&str> = cats.iter().map(|c| c.id.as_str()).collect();
    let key = |c: &&Channel| (c.is_voice(), c.position, snowflake(&c.id));
    let mut loose: Vec<&Channel> =
        rest.iter().filter(|c| !c.is_category() && !c.parent_id.as_deref().is_some_and(|p| cat_ids.contains(&p))).collect();
    loose.sort_by_key(key);
    let mut out: Vec<Channel> = loose.into_iter().cloned().collect();
    for cat in &cats {
        let mut kids: Vec<&Channel> = rest.iter().filter(|c| c.parent_id.as_deref() == Some(cat.id.as_str())).collect();
        if kids.is_empty() {
            continue;
        }
        kids.sort_by_key(key);
        out.push((*cat).clone());
        out.extend(kids.into_iter().cloned());
    }
    let mut threads = threads;
    threads.sort_by_key(|t| std::cmp::Reverse(snowflake(t.last_message_id.as_deref().unwrap_or(&t.id))));
    for t in threads {
        match out.iter().position(|c| Some(c.id.as_str()) == t.parent_id.as_deref()) {
            Some(mut idx) => {
                idx += 1;
                while idx < out.len() && out[idx].is_thread() && out[idx].parent_id == t.parent_id {
                    idx += 1;
                }
                out.insert(idx, t);
            }
            None => out.push(t),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_payloads_decode() {
        let m: Message = serde_json::from_value(serde_json::json!({
            "id": 5, "channel_id": "1", "author": null, "timestamp": "garbage",
            "attachments": [{"filename": "a.png", "url": "https://cdn/x", "proxy_url": "https://media/x",
                             "content_type": "image/png"}, "junk"],
            "reactions": [{"emoji": {"name": "🔥"}, "count": 3, "me": true}, {"emoji": {"name": "kek", "id": "77"}}],
            "referenced_message": {"id": "4", "author": {"username": "bob"}, "content": "hi"},
            "embeds": [{"type": "gifv", "url": "https://tenor.com/view/x", "thumbnail": {"url": "https://media.tenor.com/x.png",
                        "proxy_url": "https://images-ext-1.discordapp.net/x.png"}}]
        }))
        .unwrap_or_default();
        assert_eq!(m.id, "5");
        assert_eq!(m.author.display(), "unknown");
        let media = m.media();
        assert_eq!(media.len(), 2);
        assert_eq!(media[0].fetch_url, "https://media/x");
        assert!(media[1].animated);
        assert_eq!(m.reactions[1].label(), ":kek:");
        assert_eq!(m.referenced_message.unwrap().author.username, "bob");
    }

    #[test]
    fn link_images_and_ordering() {
        let m = Message { content: "look https://ex.org/cat.gif?x=1".into(), ..Default::default() };
        assert!(m.media()[0].animated);
        let ch = |id: &str, kind: u8, pos: i64, parent: Option<&str>| Channel {
            id: id.into(), name: Some(id.into()), kind, position: pos, parent_id: parent.map(String::from),
            guild_id: Some("g".into()), ..Default::default()
        };
        let sorted = sort_channels(vec![ch("b", 0, 1, None), ch("t", 11, 0, Some("a")), ch("a", 0, 0, None),
                                         ch("cat", 4, 0, None), ch("v", 2, 0, Some("cat"))]);
        let ids: Vec<&str> = sorted.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["a", "t", "b", "cat", "v"]);
    }
}
