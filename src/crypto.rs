//! Fun, *not secure* message "encryption": rot13 (+ROT16 for Cyrillic), caesar, xor,
//! base64, reverse, leet. Wire format: `[ENC:MODE] payload` (plain printable text).
//! Decoding never panics: a wrong key or broken payload yields `ok = false`.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub const MAX_MESSAGE_LEN: usize = 2000;
const XOR_MAGIC: &[u8] = b"tc1:";
pub const MODES: [&str; 6] = ["rot13", "caesar", "xor", "base64", "reverse", "leet"];

#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    pub mode: String,
    pub tag: String,
    pub ok: bool,
    pub text: String,
    pub prefix: String,
    pub note: &'static str,
}

#[derive(Debug, thiserror::Error, PartialEq)]
#[error("{0}")]
pub struct CryptError(pub String);

fn err<T>(m: impl Into<String>) -> Result<T, CryptError> {
    Err(CryptError(m.into()))
}

pub fn normalize_mode(name: &str) -> Result<&'static str, CryptError> {
    let n = name.trim().to_ascii_lowercase();
    let n = match n.as_str() {
        "rot" => "rot13",
        "shift" => "caesar",
        "b64" => "base64",
        "rev" => "reverse",
        "1337" | "hacker" => "leet",
        other => other,
    };
    MODES.iter().copied().find(|m| *m == n).ok_or_else(|| CryptError(format!("unknown mode {name:?}; available: {}", MODES.join(", "))))
}

fn tag_of(mode: &str) -> &'static str {
    match mode {
        "rot13" => "ROT13",
        "caesar" => "CAESAR",
        "xor" => "XOR",
        "base64" => "B64",
        "reverse" => "REV",
        _ => "LEET",
    }
}

fn mode_of_tag(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "ROT13" => "rot13",
        "CAESAR" => "caesar",
        "XOR" => "xor",
        "B64" => "base64",
        "REV" => "reverse",
        "LEET" => "leet",
        _ => return None,
    })
}

/// Replace control chars / bidi overrides that could mess up a terminal.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| {
            let bidi = matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}');
            if c == '\n' || c == '\t' {
                c
            } else if bidi || c.is_control() {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}

fn shift_char(c: char, latin: i32, cyr: i32) -> char {
    let o = c as u32;
    let rot = |base: u32, n: u32, k: i32| char::from_u32(base + ((o - base) as i32 + k).rem_euclid(n as i32) as u32).unwrap_or(c);
    match o {
        0x61..=0x7a => rot(0x61, 26, latin),
        0x41..=0x5a => rot(0x41, 26, latin),
        0x430..=0x44f => rot(0x430, 32, cyr),
        0x410..=0x42f => rot(0x410, 32, cyr),
        _ => c,
    }
}

pub fn shift_text(text: &str, latin: i32, cyr: i32) -> String {
    text.chars().map(|c| shift_char(c, latin, cyr)).collect()
}

pub fn rot13(text: &str) -> String {
    shift_text(text, 13, 16)
}

fn leet_char(c: char) -> Option<char> {
    Some(match c.to_lowercase().next()? {
        'a' | 'а' | 'ч' => '4',
        'e' | 'е' | 'з' => '3',
        'i' => '1',
        'o' | 'о' => '0',
        's' => '5',
        't' => '7',
        'b' => '8',
        'g' => '9',
        'б' => '6',
        _ => return None,
    })
}

pub fn leet(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() || c == '\\' {
            out.push('\\');
            out.push(c);
        } else {
            out.push(leet_char(c).unwrap_or(c));
        }
    }
    out
}

pub fn unleet(text: &str) -> String {
    let mut out = String::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\'
            && let Some(n) = it.next() {
                out.push(n);
                continue;
            }
        out.push(match c {
            '4' => 'a',
            '3' => 'e',
            '1' => 'i',
            '0' => 'o',
            '5' => 's',
            '7' => 't',
            '8' => 'b',
            '9' => 'g',
            '6' => 'б',
            o => o,
        });
    }
    out
}

fn xor(data: &[u8], key: &[u8]) -> Vec<u8> {
    data.iter().enumerate().map(|(i, b)| b ^ key[i % key.len()]).collect()
}

fn b64d(text: &str) -> Option<Vec<u8>> {
    let clean: String = text.split_whitespace().collect();
    if !clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    URL_SAFE_NO_PAD.decode(clean.trim_end_matches('=')).ok()
}

pub fn encode(mode: &str, text: &str, key: Option<&str>) -> Result<String, CryptError> {
    let mode = normalize_mode(mode)?;
    if text.is_empty() {
        return err("nothing to encode");
    }
    let wire = match mode {
        "rot13" => format!("[ENC:ROT13] {}", rot13(text)),
        "caesar" => {
            let shift: i32 = match key {
                None | Some("") => 3,
                Some(k) => k.parse().map_err(|_| CryptError(format!("caesar shift must be an integer, got {k:?}")))?,
            };
            format!("[ENC:CAESAR{shift:+}] {}", shift_text(text, shift, shift))
        }
        "xor" => {
            let Some(k) = key.filter(|k| !k.is_empty()) else { return err("xor needs a key: /enc xor <key> <text>") };
            let mut data = XOR_MAGIC.to_vec();
            data.extend_from_slice(text.as_bytes());
            format!("[ENC:XOR] {}", URL_SAFE_NO_PAD.encode(xor(&data, k.as_bytes())))
        }
        "base64" => format!("[ENC:B64] {}", URL_SAFE_NO_PAD.encode(text.as_bytes())),
        "reverse" => format!("[ENC:REV] {}", text.chars().rev().collect::<String>()),
        _ => format!("[ENC:LEET] {}", leet(text)),
    };
    if wire.chars().count() > MAX_MESSAGE_LEN {
        return err(format!("encoded message is {} chars, limit is {MAX_MESSAGE_LEN}", wire.chars().count()));
    }
    Ok(wire)
}

/// Find `[ENC:TAG(+n)] ` in `content`. Returns (start, end, tag, shift).
fn find_tag(content: &str) -> Option<(usize, usize, String, Option<i32>)> {
    let start = content.find("[ENC:")?;
    let rest = &content[start + 5..];
    let close = rest.find(']')?;
    let inner = &rest[..close];
    let (name, arg) = match inner.find(['+', '-']) {
        Some(i) => (&inner[..i], inner[i..].parse::<i32>().ok()),
        None => (inner, None),
    };
    if name.len() < 2 || name.len() > 10 || !name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
        return None;
    }
    let mut end = start + 5 + close + 1;
    if content[end..].starts_with(' ') {
        end += 1;
    }
    Some((start, end, inner.to_string(), arg))
}

pub fn decode(content: &str, keys: &[String]) -> Option<Decoded> {
    let (start, end, tag, arg) = find_tag(content)?;
    let name: String = tag.chars().take_while(|c| *c != '+' && *c != '-').collect();
    let prefix = sanitize(&content[..start]);
    let payload = &content[end..];
    let mode = mode_of_tag(&name).map(String::from).unwrap_or_else(|| name.to_lowercase());
    let fail = |note: &'static str| Decoded {
        mode: mode.clone(),
        tag: format!("ENC:{tag}"),
        ok: false,
        text: sanitize(payload),
        prefix: prefix.clone(),
        note,
    };
    let (text, note) = match mode.as_str() {
        "rot13" => (rot13(payload), "decoded"),
        "caesar" => {
            let s = arg.unwrap_or(3);
            (shift_text(payload, -s, -s), "decoded")
        }
        "base64" => match b64d(payload).and_then(|b| String::from_utf8(b).ok()) {
            Some(t) => (t, "decoded"),
            None => return Some(fail("corrupted")),
        },
        "reverse" => (payload.chars().rev().collect(), "decoded"),
        "leet" => (unleet(payload), "≈ decoded"),
        "xor" => {
            let Some(raw) = b64d(payload) else { return Some(fail("corrupted")) };
            let keys: Vec<&String> = keys.iter().filter(|k| !k.is_empty()).collect();
            if keys.is_empty() {
                return Some(fail("no key"));
            }
            let found = keys.iter().find_map(|k| {
                let plain = xor(&raw, k.as_bytes());
                plain.strip_prefix(XOR_MAGIC).and_then(|p| String::from_utf8(p.to_vec()).ok())
            });
            match found {
                Some(t) => (t, "decoded"),
                None => return Some(fail("wrong key")),
            }
        }
        _ => return Some(fail("unknown mode")),
    };
    Some(Decoded { mode, tag: format!("ENC:{tag}"), ok: true, text: sanitize(&text), prefix, note })
}

/// Parse `mode[:key] [key-if-xor] rest...` → (mode, key, rest)
pub fn parse_spec(line: &str) -> Result<(&'static str, Option<String>, String), CryptError> {
    let line = line.trim();
    let (head, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    if head.is_empty() {
        return err(format!("missing mode; available: {}", MODES.join(", ")));
    }
    let (name, key) = match head.split_once(':') {
        Some((n, k)) => (n, Some(k.to_string()).filter(|k| !k.is_empty())),
        None => (head, None),
    };
    let mode = normalize_mode(name)?;
    let mut rest = rest.trim().to_string();
    let mut key = key;
    if mode == "xor" && key.is_none() {
        let (k, r) = rest.split_once(char::is_whitespace).map(|(a, b)| (a.to_string(), b.trim().to_string())).unwrap_or((rest.clone(), String::new()));
        if k.is_empty() {
            return err("xor needs a key, e.g. xor:secret or xor secret");
        }
        key = Some(k);
        rest = r;
    }
    Ok((mode, key, rest))
}

/// Armed "fun mode" + known keys.
#[derive(Debug, Default, Clone)]
pub struct CipherSession {
    pub keys: Vec<String>,
    pub armed: Option<(String, Option<String>)>,
    pub remaining: Option<u32>,
    pub show_decoded: bool,
}

impl CipherSession {
    pub fn new() -> Self {
        Self { show_decoded: true, ..Default::default() }
    }
    pub fn add_key(&mut self, key: &str) -> bool {
        if key.is_empty() || self.keys.iter().any(|k| k == key) {
            return false;
        }
        self.keys.push(key.to_string());
        true
    }
    pub fn arm(&mut self, mode: &str, key: Option<String>, count: Option<u32>) {
        if let Some(k) = &key
            && mode == "xor" {
                self.add_key(k);
            }
        self.armed = Some((mode.to_string(), key));
        self.remaining = count;
    }
    pub fn disarm(&mut self) {
        self.armed = None;
        self.remaining = None;
    }
    pub fn outgoing(&mut self, text: &str) -> Result<String, CryptError> {
        let Some((mode, key)) = self.armed.clone() else { return Ok(text.to_string()) };
        let wire = encode(&mode, text, key.as_deref())?;
        if let Some(r) = self.remaining.as_mut() {
            *r = r.saturating_sub(1);
            if *r == 0 {
                self.disarm();
            }
        }
        Ok(wire)
    }
    pub fn incoming(&self, content: &str) -> Option<Decoded> {
        let d = decode(content, &self.keys)?;
        if !self.show_decoded {
            return Some(Decoded { ok: false, note: "raw", ..d });
        }
        Some(d)
    }
    pub fn status(&self) -> Option<String> {
        let (mode, key) = self.armed.as_ref()?;
        let mut label = tag_of(mode).to_string();
        if mode == "caesar"
            && let Some(k) = key {
                label.push_str(&format!("{:+}", k.parse::<i32>().unwrap_or(3)));
            }
        let left = self.remaining.map(|r| r.to_string()).unwrap_or_else(|| "∞".into());
        Some(format!("ENC:{label} ×{left}"))
    }
}

pub fn mask_key(key: &str) -> String {
    let n = key.chars().count();
    if n <= 2 {
        return "*".repeat(n);
    }
    let first = key.chars().next().unwrap_or('*');
    let last = key.chars().last().unwrap_or('*');
    format!("{first}{}{last}", "*".repeat(n - 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLES: [&str; 4] = ["Hello, World!", "Привет, мир! Ёлка", "mixed 123 🙂 text\nline2", "a"];

    #[test]
    fn roundtrip_all_modes() {
        let cases: [(&str, Option<&str>); 8] = [
            ("rot13", None), ("caesar", None), ("caesar", Some("7")), ("caesar", Some("-30")),
            ("base64", None), ("reverse", None), ("xor", Some("s3cr3t")), ("xor", Some("ключ")),
        ];
        for text in SAMPLES {
            for (mode, key) in cases {
                let wire = encode(mode, text, key).unwrap();
                assert!(wire.starts_with("[ENC:"));
                let keys: Vec<String> = key.map(|k| vec![k.to_string()]).unwrap_or_default();
                let d = decode(&wire, &keys).unwrap();
                assert!(d.ok, "{mode} {text}");
                assert_eq!(d.text, sanitize(text));
            }
        }
    }

    #[test]
    fn rot13_and_caesar() {
        assert_eq!(rot13("Hello"), "Uryyb");
        assert_eq!(rot13(&rot13("Привет")), "Привет");
        assert_eq!(encode("caesar", "abc", Some("5")).unwrap(), "[ENC:CAESAR+5] fgh");
    }

    #[test]
    fn leet_keeps_digits() {
        let w = encode("leet", "test 42 big", None).unwrap();
        assert_eq!(w, r"[ENC:LEET] 7357 \4\2 819");
        let d = decode(&w, &[]).unwrap();
        assert_eq!(d.text, "test 42 big");
        assert!(d.note.starts_with('≈'));
    }

    #[test]
    fn xor_wrong_or_missing_key() {
        let w = encode("xor", "top secret", Some("right")).unwrap();
        assert_eq!(decode(&w, &[]).unwrap().note, "no key");
        assert_eq!(decode(&w, &["wrong".into()]).unwrap().note, "wrong key");
        let d = decode(&w, &["wrong".into(), "right".into()]).unwrap();
        assert!(d.ok && d.text == "top secret");
    }

    #[test]
    fn corrupted_never_panics() {
        for c in ["[ENC:B64] !!!", "[ENC:XOR] @@@", "[ENC:B64] _w", "[ENC:ZZZ] x", "[ENC:XOR]", "[ENC:", "[ENC:]"] {
            if let Some(d) = decode(c, &["k".into()]) {
                assert!(!d.ok);
            }
        }
        assert!(decode("normal message", &[]).is_none());
    }

    #[test]
    fn prefix_and_sanitize() {
        let d = decode(&format!("echo: {}", encode("reverse", "abc", None).unwrap()), &[]).unwrap();
        assert_eq!((d.prefix.as_str(), d.text.as_str()), ("echo: ", "abc"));
        let evil = "hi\x1b[2J\u{202e}boom";
        assert!(!sanitize(evil).contains('\x1b') && !sanitize(evil).contains('\u{202e}'));
    }

    #[test]
    fn spec_parsing_and_session() {
        assert_eq!(parse_spec("xor secret hello there").unwrap(), ("xor", Some("secret".into()), "hello there".into()));
        assert_eq!(parse_spec("b64 hi").unwrap().0, "base64");
        assert!(parse_spec("xor").is_err());
        let mut s = CipherSession::new();
        assert_eq!(s.outgoing("plain").unwrap(), "plain");
        s.arm("rot13", None, Some(2));
        assert_eq!(s.status().unwrap(), "ENC:ROT13 ×2");
        assert!(s.outgoing("a").unwrap().starts_with("[ENC:ROT13]"));
        assert!(s.outgoing("b").unwrap().starts_with("[ENC:ROT13]"));
        assert_eq!(s.outgoing("c").unwrap(), "c");
        assert_eq!(mask_key("secret"), "s****t");
    }

    #[test]
    fn length_limit() {
        assert!(encode("base64", &"x".repeat(MAX_MESSAGE_LEN), None).is_err());
    }
}
