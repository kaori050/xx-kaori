//! Local perks: emoji shortcodes, badges ("Terminal Nitro" - cosmetic, local only),
//! bookmarks, search and mention detection.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::api::models::Message;

pub const EMOTES: [(&str, &str, &str); 24] = [
    ("skull", "💀", "x_x"), ("fire", "🔥", "(~)"), ("cat", "🐱", "=^.^="), ("heart", "❤️", "<3"),
    ("joy", "😂", "XD"), ("sob", "😭", "T_T"), ("thumbsup", "👍", "(y)"), ("+1", "👍", "(y)"),
    ("eyes", "👀", "o_o"), ("rocket", "🚀", "=>"), ("sparkles", "✨", "*"), ("100", "💯", "[100]"),
    ("tada", "🎉", "\\o/"), ("thinking", "🤔", "(._.)?"), ("clown", "🤡", ":o)"), ("wave", "👋", "o/"),
    ("pray", "🙏", "_/\\_"), ("star", "⭐", "*"), ("zap", "⚡", "/\\/"), ("ghost", "👻", "~(o.o)~"),
    ("coffee", "☕", "c[_]"), ("shrug", "¯\\_(ツ)_/¯", "¯\\_(ツ)_/¯"), ("tableflip", "(╯°□°)╯︵ ┻━┻", "(╯°□°)╯︵ ┻━┻"),
    ("lenny", "( ͡° ͜ʖ ͡°)", "( ͡° ͜ʖ ͡°)"),
];

pub fn emote(name: &str, ascii: bool) -> Option<&'static str> {
    EMOTES.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(name)).map(|(_, u, a)| if ascii { *a } else { *u })
}

/// Expand `:shortcode:` outside `code` spans.
pub fn expand(text: &str, ascii: bool) -> String {
    let mut out = String::new();
    let mut in_code = false;
    let mut rest = text;
    while let Some(pos) = rest.find(['`', ':']) {
        let (before, after) = rest.split_at(pos);
        out.push_str(before);
        if let Some(tail) = after.strip_prefix('`') {
            in_code = !in_code;
            out.push('`');
            rest = tail;
            continue;
        }
        if !in_code
            && let Some(end) = after[1..].find(':') {
                let name = &after[1..1 + end];
                if !name.is_empty() && name.len() <= 32 && name.chars().all(|c| c.is_ascii_alphanumeric() || "_+-".contains(c))
                    && let Some(e) = emote(name, ascii) {
                        out.push_str(e);
                        rest = &after[end + 2..];
                        continue;
                    }
            }
        out.push(':');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub message_id: String,
    pub channel_id: String,
    pub channel: String,
    pub author: String,
    pub content: String,
    pub saved_at: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct LocalState {
    #[serde(default)]
    pub bookmarks: Vec<Bookmark>,
    #[serde(skip)]
    pub path: Option<PathBuf>,
}

impl LocalState {
    pub fn open(path: Option<PathBuf>) -> Self {
        let mut s = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<LocalState>(&t).ok())
            .unwrap_or_default();
        s.path = path;
        s
    }
    fn save(&self) {
        if let (Some(p), Ok(data)) = (&self.path, serde_json::to_vec_pretty(self)) {
            let _ = crate::accounts::write_private(p, &data);
        }
    }
    pub fn is_saved(&self, id: &str) -> bool {
        self.bookmarks.iter().any(|b| b.message_id == id)
    }
    /// Toggle; returns true if now saved.
    pub fn toggle(&mut self, m: &Message, channel: &str) -> bool {
        if self.is_saved(&m.id) {
            self.bookmarks.retain(|b| b.message_id != m.id);
            self.save();
            return false;
        }
        self.bookmarks.push(Bookmark {
            message_id: m.id.clone(),
            channel_id: m.channel_id.clone(),
            channel: channel.into(),
            author: m.author.display().into(),
            content: m.body(),
            saved_at: chrono::Utc::now().to_rfc3339(),
        });
        self.save();
        true
    }
}

/// `/find words from:name in:channel` - returns (from, in, terms) lower-cased.
pub fn parse_query(q: &str) -> (Option<String>, Option<String>, Vec<String>) {
    let (mut from, mut inn, mut terms) = (None, None, vec![]);
    for tok in q.split_whitespace() {
        let low = tok.to_lowercase();
        if let Some(f) = low.strip_prefix("from:").filter(|s| !s.is_empty()) {
            from = Some(f.trim_start_matches('@').to_string());
        } else if let Some(c) = low.strip_prefix("in:").filter(|s| !s.is_empty()) {
            inn = Some(c.trim_start_matches('#').to_string());
        } else {
            terms.push(low);
        }
    }
    (from, inn, terms)
}

pub fn matches(m: &Message, text: &str, from: &Option<String>, terms: &[String]) -> bool {
    if let Some(f) = from
        && !m.author.display().to_lowercase().contains(f) && !m.author.username.to_lowercase().contains(f) {
            return false;
        }
    let low = text.to_lowercase();
    terms.iter().all(|t| low.contains(t))
}

/// Badge label + whether it animates (NITRO = rainbow, BOOST = pulse, others static).
pub fn badge_style(name: &str) -> &'static str {
    match name.to_ascii_uppercase().as_str() {
        "NITRO" => "rainbow",
        "BOOST" => "pulse",
        _ => "static",
    }
}

/// HSV → RGB for rainbow badges.
pub fn hsv(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let h = (h.rem_euclid(1.0)) * 6.0;
    let i = h.floor();
    let f = h - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i as i32 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    ((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcodes() {
        assert_eq!(expand("hot :fire: :skull: :nope:", false), "hot 🔥 💀 :nope:");
        assert_eq!(expand("`:fire:` and :cat:", false), "`:fire:` and 🐱");
        assert_eq!(expand(":skull: 12:30", true), "x_x 12:30");
    }

    #[test]
    fn bookmarks_persist() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.json");
        let mut s = LocalState::open(Some(p.clone()));
        let m = Message { id: "1".into(), channel_id: "c".into(), content: "hi".into(), ..Default::default() };
        assert!(s.toggle(&m, "general"));
        assert!(LocalState::open(Some(p.clone())).is_saved("1"));
        assert!(!s.toggle(&m, "general"));
        assert!(!LocalState::open(Some(p)).is_saved("1"));
    }

    #[test]
    fn search_query() {
        let (f, i, t) = parse_query("from:@Alice in:#gen Hello");
        assert_eq!((f.as_deref(), i.as_deref(), t.clone()), (Some("alice"), Some("gen"), vec!["hello".to_string()]));
        let m = Message { author: crate::api::models::User { username: "alice".into(), ..Default::default() }, ..Default::default() };
        assert!(matches(&m, "Hello world", &f, &t));
        assert!(!matches(&m, "bye", &f, &t));
        assert_eq!(hsv(0.0, 1.0, 1.0), (255, 0, 0));
    }
}
