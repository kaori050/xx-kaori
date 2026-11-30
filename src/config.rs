//! Configuration: defaults < config.toml < .env < environment < CLI flags.
//!
//! Every endpoint derives from `api_base_url` (env `DISCORD_API_URL` / `API_BASE_URL`);
//! the gateway URL is *asked from* `API_BASE_URL/gateway` unless set explicitly.
//! `TELEMETRY_ENABLED=true` is rejected; `STRICT_API_ONLY` defaults to true.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

pub const DEFAULT_API: &str = "https://discord.com/api/v10";
pub const GATEWAY_QUERY: &str = "v=10&encoding=json";
pub const DEFAULT_MEDIA_HOSTS: [&str; 3] = ["cdn.discordapp.com", "media.discordapp.net", "*.discordapp.net"];

#[derive(Debug, Error, PartialEq)]
pub enum ConfigError {
    #[error("{0}")]
    Invalid(String),
}

fn invalid<T>(msg: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError::Invalid(msg.into()))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub api_base_url: String,
    /// "auto" = ask API_BASE_URL/gateway
    pub gateway_url: String,
    pub token: String,
    pub telemetry_enabled: bool,
    pub strict_api_only: bool,
    pub theme: String,
    pub font_style: String,
    pub density: String,
    pub images: String,
    pub gif_autoplay: bool,
    pub load_media: bool,
    pub media_hosts: Vec<String>,
    pub default_encryption: String,
    pub default_xor_key: String,
    pub terminal_font_family: String,
    pub terminal_font_size: f64,
    pub auto_open_captcha_browser: bool,
    pub captcha_helper_port: u16,
    pub voice_activation: String,
    pub voice_input: String,
    pub voice_output: String,
    pub voice_volume: u16,
    pub bell: bool,
    pub notify_level: String,
    pub badges: Vec<String>,
    pub custom_status: String,
    pub message_limit: u16,
    pub request_timeout_secs: u64,
    pub console_mode: String,
    /// accent colour: "theme" (the theme's own), a preset name or "#rrggbb"
    pub accent_color: String,
    /// panel border colour: "theme", "accent", a preset name or "#rrggbb"
    pub border_color: String,
    /// nick colours: "rainbow" (stable per user) | "accent" | "mono"
    pub nick_colors: String,
    /// local avatar image (PNG/JPG/WebP/GIF) shown in the TUI; "" = Discord avatar / pixel identicon
    pub avatar_path: String,
    /// "photo" | "pixel" | "ascii" | "initials"
    pub avatar_style: String,
    /// avatar frame colour: "accent", a preset name or "#rrggbb"
    pub avatar_frame: String,
    /// voice-activity sensitivity: "low" | "medium" | "high"
    pub voice_sensitivity: String,
    /// where /theme, settings etc. are written back ("" = don't persist)
    #[serde(skip)]
    pub config_path: Option<PathBuf>,
    /// gateway announced by the API at login (runtime only)
    #[serde(skip)]
    pub discovered_gateway: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api_base_url: DEFAULT_API.into(),
            gateway_url: "auto".into(),
            token: String::new(),
            telemetry_enabled: false,
            strict_api_only: true,
            theme: "black".into(),
            font_style: "default".into(),
            density: "normal".into(),
            images: "auto".into(),
            gif_autoplay: true,
            load_media: true,
            media_hosts: DEFAULT_MEDIA_HOSTS.iter().map(|s| s.to_string()).collect(),
            default_encryption: "off".into(),
            default_xor_key: String::new(),
            terminal_font_family: "JetBrainsMono Nerd Font".into(),
            terminal_font_size: 13.0,
            auto_open_captcha_browser: true,
            captcha_helper_port: 0,
            voice_activation: "voice".into(),
            voice_input: "default".into(),
            voice_output: "default".into(),
            voice_volume: 100,
            bell: true,
            notify_level: "mentions".into(),
            badges: vec!["NITRO".into(), "BOOST".into()],
            custom_status: String::new(),
            message_limit: 50,
            request_timeout_secs: 15,
            console_mode: "auto".into(),
            accent_color: "theme".into(),
            border_color: "theme".into(),
            nick_colors: "rainbow".into(),
            avatar_path: String::new(),
            avatar_style: "photo".into(),
            avatar_frame: "accent".into(),
            voice_sensitivity: "medium".into(),
            config_path: None,
            discovered_gateway: String::new(),
        }
    }
}

pub const THEMES: [&str; 3] = ["black", "blue", "green"];
pub const FONT_STYLES: [&str; 4] = ["default", "bold-headers", "nerd-icons", "retro-ascii"];
pub const DENSITIES: [&str; 2] = ["normal", "compact"];
pub const IMAGE_MODES: [&str; 4] = ["auto", "blocks", "ascii", "hide"];
pub const ENCRYPTIONS: [&str; 4] = ["off", "rot13", "xor", "base64"];
pub const NOTIFY_LEVELS: [&str; 3] = ["all", "mentions", "off"];
pub const NICK_MODES: [&str; 3] = ["rainbow", "accent", "mono"];
pub const AVATAR_STYLES: [&str; 4] = ["photo", "pixel", "ascii", "initials"];
pub const SENSITIVITIES: [&str; 3] = ["low", "medium", "high"];

fn host_of(url: &str) -> String {
    Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase())).unwrap_or_default()
}

impl Config {
    pub fn api_host(&self) -> String {
        host_of(&self.api_base_url)
    }
    pub fn gateway_auto(&self) -> bool {
        self.gateway_url.trim().eq_ignore_ascii_case("auto")
    }
    pub fn effective_gateway(&self) -> String {
        if self.gateway_auto() { self.discovered_gateway.clone() } else { self.gateway_url.clone() }
    }
    pub fn gateway_host(&self) -> String {
        host_of(&self.effective_gateway())
    }
    /// Hosts XX Kaori may contact for API traffic.
    pub fn allowed_hosts(&self) -> Vec<String> {
        let mut v = vec![self.api_host()];
        let g = self.gateway_host();
        if !g.is_empty() && !v.contains(&g) {
            v.push(g);
        }
        v.retain(|h| !h.is_empty());
        v
    }
    pub fn media_enabled(&self) -> bool {
        self.load_media && self.images != "hide"
    }
    /// Is `host` allowed for an image download? (API host always; media CDN when enabled)
    pub fn media_host_allowed(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        if host == self.api_host() {
            return true;
        }
        if !self.media_enabled() {
            return false;
        }
        self.media_hosts.iter().any(|p| {
            let p = p.to_ascii_lowercase();
            match p.strip_prefix('*') {
                Some(suffix) => host.ends_with(suffix),
                None => host == p,
            }
        })
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.telemetry_enabled {
            return invalid(
                "TELEMETRY_ENABLED=true is not supported: XX Kaori ships with no telemetry, analytics \
                 or crash reporting. Set TELEMETRY_ENABLED=false.",
            );
        }
        match Url::parse(&self.api_base_url) {
            Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => {}
            _ => return invalid(format!("API_BASE_URL={:?} is invalid; expected http(s)://host/...", self.api_base_url)),
        }
        if !self.gateway_auto() {
            match Url::parse(&self.gateway_url) {
                Ok(u) if matches!(u.scheme(), "ws" | "wss") && u.host_str().is_some() => {}
                _ => return invalid(format!("DISCORD_GATEWAY_URL={:?} is invalid; expected wss://host or auto", self.gateway_url)),
            }
        }
        let checks: [(&str, &str, &[&str]); 9] = [
            ("colors.nicks", &self.nick_colors, &NICK_MODES),
            ("avatar.style", &self.avatar_style, &AVATAR_STYLES),
            ("voice.sensitivity", &self.voice_sensitivity, &SENSITIVITIES),
            ("theme", &self.theme, &THEMES),
            ("font style", &self.font_style, &FONT_STYLES),
            ("density", &self.density, &DENSITIES),
            ("images", &self.images, &IMAGE_MODES),
            ("default_encryption", &self.default_encryption, &ENCRYPTIONS),
            ("notify level", &self.notify_level, &NOTIFY_LEVELS),
        ];
        for (name, value, allowed) in checks {
            if !allowed.contains(&value) {
                return invalid(format!("{name}={value:?}; expected one of {allowed:?}"));
            }
        }
        if !["voice", "ptt"].contains(&self.voice_activation.as_str()) {
            return invalid("voice activation must be voice or ptt");
        }
        if !["auto", "on", "off"].contains(&self.console_mode.as_str()) {
            return invalid("console_mode must be auto, on or off");
        }
        if self.default_encryption == "xor" && self.default_xor_key.is_empty() {
            return invalid("default_encryption = \"xor\" needs default_xor_key");
        }
        if !(1..=100).contains(&self.message_limit) {
            return invalid("message_limit must be 1..100");
        }
        for (name, v, extra) in [("colors.accent", &self.accent_color, "theme"), ("colors.border", &self.border_color, "theme"), ("avatar.frame", &self.avatar_frame, "accent")] {
            let ok = v == extra || (name == "colors.border" && v == "accent") || crate::ui::theme::parse_color(v).is_some();
            if !ok {
                return invalid(format!("{name}={v:?}; expected {extra}, a preset ({}) or #rrggbb", crate::ui::theme::ACCENT_NAMES.join(", ")));
            }
        }
        if self.voice_volume > 200 {
            return invalid("voice volume must be 0..200");
        }
        Ok(())
    }

    pub fn console_active(&self, env: &HashMap<String, String>) -> bool {
        match self.console_mode.as_str() {
            "on" => true,
            "off" => false,
            _ => matches!(
                env.get("TERM").map(|s| s.to_ascii_lowercase()).as_deref(),
                Some("linux" | "vt100" | "vt102" | "vt220" | "cons25" | "dumb")
            ),
        }
    }
}

// ----------------------------------------------------------------------------- paths
pub fn config_dir(env: &HashMap<String, String>) -> PathBuf {
    match env.get("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        Some(p) => PathBuf::from(p).join("xx-kaori"),
        None => home(env).join(".config").join("xx-kaori"),
    }
}

pub fn cache_dir(env: &HashMap<String, String>) -> PathBuf {
    match env.get("XDG_CACHE_HOME").filter(|s| !s.is_empty()) {
        Some(p) => PathBuf::from(p).join("xx-kaori"),
        None => home(env).join(".cache").join("xx-kaori"),
    }
}

fn home(env: &HashMap<String, String>) -> PathBuf {
    env.get("HOME").map(PathBuf::from).or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."))
}

// ----------------------------------------------------------------------------- parsing
pub fn parse_bool(value: &str, key: &str) -> Result<bool, ConfigError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" | "" => Ok(false),
        _ => invalid(format!("{key}={value:?} is not a boolean")),
    }
}

pub fn parse_dotenv(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for raw in text.lines() {
        let mut line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim_start();
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let mut v = v.trim().to_string();
        if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
            v = v[1..v.len() - 1].to_string();
        } else if let Some(idx) = v.find(" #") {
            v.truncate(idx);
            v = v.trim_end().to_string();
        }
        out.insert(k.trim().to_string(), v);
    }
    out
}

fn get_str(t: &toml::Table, section: &str, key: &str) -> Option<String> {
    t.get(section)?.as_table()?.get(key).and_then(|v| match v {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    })
}

fn apply_toml(cfg: &mut Config, t: &toml::Table) -> Result<(), ConfigError> {
    let s = |sec: &str, key: &str| get_str(t, sec, key);
    if let Some(v) = s("api", "base_url") { cfg.api_base_url = v; }
    if let Some(v) = s("api", "gateway_url") { cfg.gateway_url = v; }
    if let Some(v) = s("api", "token") { cfg.token = v; }
    if let Some(v) = s("api", "request_timeout") {
        cfg.request_timeout_secs = v.parse::<f64>().map_err(|_| ConfigError::Invalid("request_timeout".into()))? as u64;
    }
    if let Some(v) = s("privacy", "telemetry_enabled") { cfg.telemetry_enabled = parse_bool(&v, "telemetry_enabled")?; }
    if let Some(v) = s("privacy", "strict_api_only") { cfg.strict_api_only = parse_bool(&v, "strict_api_only")?; }
    if let Some(v) = s("ui", "theme") { cfg.theme = v; }
    if let Some(v) = s("ui", "density") { cfg.density = v; }
    if let Some(v) = s("ui", "images") { cfg.images = v; }
    if let Some(v) = s("ui", "console_mode") { cfg.console_mode = v; }
    if let Some(v) = s("ui", "message_limit") {
        cfg.message_limit = v.parse().map_err(|_| ConfigError::Invalid("message_limit".into()))?;
    }
    if let Some(v) = s("fonts", "style") { cfg.font_style = v; }
    if let Some(v) = s("fonts", "family") { cfg.terminal_font_family = v; }
    if let Some(v) = s("fonts", "size") {
        cfg.terminal_font_size = v.parse().map_err(|_| ConfigError::Invalid("font size".into()))?;
    }
    if let Some(v) = s("chat", "gif_autoplay") { cfg.gif_autoplay = parse_bool(&v, "gif_autoplay")?; }
    if let Some(v) = s("chat", "default_encryption") { cfg.default_encryption = v; }
    if let Some(v) = s("chat", "default_xor_key") { cfg.default_xor_key = v; }
    if let Some(v) = s("media", "load") { cfg.load_media = parse_bool(&v, "media.load")?; }
    if let Some(arr) = t.get("media").and_then(|m| m.get("hosts")).and_then(|h| h.as_array()) {
        cfg.media_hosts = arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
    }
    if let Some(v) = s("captcha", "auto_open_browser") { cfg.auto_open_captcha_browser = parse_bool(&v, "auto_open_browser")?; }
    if let Some(v) = s("captcha", "helper_port") {
        cfg.captcha_helper_port = v.parse().map_err(|_| ConfigError::Invalid("helper_port".into()))?;
    }
    if let Some(v) = s("voice", "activation") { cfg.voice_activation = v; }
    if let Some(v) = s("voice", "input") { cfg.voice_input = v; }
    if let Some(v) = s("voice", "output") { cfg.voice_output = v; }
    if let Some(v) = s("voice", "volume") {
        cfg.voice_volume = v.parse().map_err(|_| ConfigError::Invalid("voice volume".into()))?;
    }
    if let Some(v) = s("voice", "sensitivity") { cfg.voice_sensitivity = v; }
    if let Some(v) = s("colors", "accent") { cfg.accent_color = v; }
    if let Some(v) = s("colors", "border") { cfg.border_color = v; }
    if let Some(v) = s("colors", "nicks") { cfg.nick_colors = v; }
    if let Some(v) = s("avatar", "path") { cfg.avatar_path = v; }
    if let Some(v) = s("avatar", "style") { cfg.avatar_style = v; }
    if let Some(v) = s("avatar", "frame") { cfg.avatar_frame = v; }
    if let Some(v) = s("notify", "bell") { cfg.bell = parse_bool(&v, "bell")?; }
    if let Some(v) = s("notify", "level") { cfg.notify_level = v; }
    if let Some(v) = s("perks", "status") { cfg.custom_status = v; }
    if let Some(arr) = t.get("perks").and_then(|m| m.get("badges")).and_then(|h| h.as_array()) {
        cfg.badges = arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
    }
    Ok(())
}

fn apply_env(cfg: &mut Config, env: &HashMap<String, String>) -> Result<(), ConfigError> {
    let get = |k: &str| env.get(k).filter(|v| !v.is_empty()).cloned();
    if let Some(v) = get("API_BASE_URL") { cfg.api_base_url = v; }
    if let Some(v) = get("DISCORD_API_URL") { cfg.api_base_url = v; }
    if let Some(v) = get("DISCORD_GATEWAY_URL") { cfg.gateway_url = v; }
    if let Some(v) = get("DISCORD_TOKEN") { cfg.token = v; }
    if let Some(v) = env.get("TELEMETRY_ENABLED") { cfg.telemetry_enabled = parse_bool(v, "TELEMETRY_ENABLED")?; }
    if let Some(v) = env.get("STRICT_API_ONLY") { cfg.strict_api_only = parse_bool(v, "STRICT_API_ONLY")?; }
    if let Some(v) = env.get("AUTO_OPEN_CAPTCHA_BROWSER") {
        cfg.auto_open_captcha_browser = parse_bool(v, "AUTO_OPEN_CAPTCHA_BROWSER")?;
    }
    if let Some(v) = get("XX_KAORI_THEME") { cfg.theme = v; }
    if let Some(v) = get("XX_KAORI_FONT") { cfg.font_style = v; }
    if let Some(v) = get("XX_KAORI_IMAGES") { cfg.images = v; }
    if let Some(v) = get("XX_KAORI_CONSOLE") { cfg.console_mode = v; }
    if let Some(v) = get("XX_KAORI_ACCENT") { cfg.accent_color = v; }
    if let Some(v) = get("XX_KAORI_CAPTCHA_PORT") {
        cfg.captcha_helper_port = v.parse().map_err(|_| ConfigError::Invalid("XX_KAORI_CAPTCHA_PORT".into()))?;
    }
    Ok(())
}

/// Load configuration. `explicit` = `--config`, else XX_KAORI_CONFIG, ./config.toml, ~/.config/xx-kaori/config.toml.
pub fn load(explicit: Option<&Path>, env_file: Option<&Path>, env: &HashMap<String, String>) -> Result<Config, ConfigError> {
    let mut cfg = Config::default();
    let default_path = config_dir(env).join("config.toml");
    let candidates: Vec<PathBuf> = match explicit.map(PathBuf::from).or_else(|| env.get("XX_KAORI_CONFIG").map(PathBuf::from)) {
        Some(p) => vec![p],
        None => vec![PathBuf::from("config.toml"), default_path.clone()],
    };
    match candidates.iter().find(|p| p.is_file()) {
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Invalid(format!("{}: {e}", path.display())))?;
            let table: toml::Table =
                text.parse().map_err(|e| ConfigError::Invalid(format!("{}: invalid TOML: {e}", path.display())))?;
            apply_toml(&mut cfg, &table)?;
            cfg.config_path = Some(path.clone());
        }
        None if explicit.is_some() => return invalid(format!("config file not found: {}", candidates[0].display())),
        None => cfg.config_path = Some(if explicit.is_some() { candidates[0].clone() } else { default_path }),
    }
    let dotenv = env_file.map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".env"));
    if dotenv.is_file()
        && let Ok(text) = std::fs::read_to_string(&dotenv) {
            apply_env(&mut cfg, &parse_dotenv(&text))?;
        }
    apply_env(&mut cfg, env)?;
    cfg.api_base_url = cfg.api_base_url.trim_end_matches('/').to_string();
    cfg.validate()?;
    Ok(cfg)
}

/// Write one value into config.toml, keeping comments and formatting (toml_edit).
pub fn persist(path: &Path, section: &str, key: &str, value: toml_edit::Value) -> Result<(), ConfigError> {
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !ok(section) || !ok(key) {
        return invalid(format!("refusing to write odd key [{section}].{key}"));
    }
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut =
        text.parse().map_err(|e| ConfigError::Invalid(format!("{}: {e}", path.display())))?;
    if !doc.contains_table(section) {
        // A file with only comments keeps them as document "trailing" text, which toml_edit
        // prints after the tables - move them in front of the first table we add.
        let only_comments = doc.as_table().is_empty();
        let lead = if only_comments { doc.trailing().as_str().unwrap_or("").to_string() } else { String::new() };
        doc[section] = toml_edit::table();
        if only_comments && !lead.is_empty() {
            doc.set_trailing("");
            if let Some(t) = doc[section].as_table_mut() {
                t.decor_mut().set_prefix(lead);
            }
        }
    }
    doc[section][key] = toml_edit::Item::Value(value);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| ConfigError::Invalid(e.to_string()))?;
    }
    crate::accounts::write_private(path, doc.to_string().as_bytes()).map_err(|e| ConfigError::Invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn defaults_are_valid_and_private() {
        let c = Config::default();
        c.validate().unwrap();
        assert!(!c.telemetry_enabled && c.strict_api_only && c.gateway_auto());
        assert_eq!(c.allowed_hosts(), vec!["discord.com"]);
    }

    #[test]
    fn telemetry_true_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let e = env(&[("TELEMETRY_ENABLED", "true"), ("HOME", dir.path().to_str().unwrap())]);
        let err = load(None, Some(&dir.path().join("none")), &e).unwrap_err();
        assert!(err.to_string().contains("TELEMETRY_ENABLED=true is not supported"));
    }

    #[test]
    fn api_base_url_precedence_and_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let toml_path = dir.path().join("c.toml");
        std::fs::write(&toml_path, "[api]\nbase_url = \"https://toml.example/api\"\n").unwrap();
        let dot = dir.path().join(".env");
        std::fs::write(&dot, "API_BASE_URL='https://dotenv.example/api/'\n").unwrap();
        let cfg = load(Some(&toml_path), Some(&dot), &env(&[])).unwrap();
        assert_eq!(cfg.api_base_url, "https://dotenv.example/api");
        let cfg = load(Some(&toml_path), Some(&dot), &env(&[("DISCORD_API_URL", "https://env.example/api/v9")])).unwrap();
        assert_eq!(cfg.api_base_url, "https://env.example/api/v9");
        let mut cfg = cfg;
        cfg.discovered_gateway = "wss://gw.env.example/?v=10".into();
        assert_eq!(cfg.allowed_hosts(), vec!["env.example", "gw.env.example"]);
    }

    #[test]
    fn media_hosts_policy() {
        let mut c = Config::default();
        assert!(c.media_host_allowed("cdn.discordapp.com"));
        assert!(c.media_host_allowed("images-ext-1.discordapp.net"));
        assert!(!c.media_host_allowed("evil.com"));
        assert!(!c.media_host_allowed("discordapp.net.evil.com"));
        c.load_media = false;
        assert!(!c.media_host_allowed("cdn.discordapp.com"));
        assert!(c.media_host_allowed("discord.com"));
    }

    #[test]
    fn invalid_values() {
        let mut c = Config::default();
        c.theme = "pink".into();
        assert!(c.validate().is_err());
        let mut c = Config::default();
        c.default_encryption = "xor".into();
        assert!(c.validate().is_err());
        let mut c = Config::default();
        c.gateway_url = "http://nope".into();
        assert!(c.validate().is_err());
    }

    #[test]
    fn dotenv_parsing() {
        let m = parse_dotenv("# c\nexport A=1\nB=\"two words\"\nC=x # comment\nbad line\n");
        assert_eq!(m["A"], "1");
        assert_eq!(m["B"], "two words");
        assert_eq!(m["C"], "x");
    }

    #[test]
    fn persist_keeps_comments() {
        let dir = tempfile::tempdir().unwrap();
        let fresh = dir.path().join("fresh.toml");
        std::fs::write(&fresh, "# only a comment\n").unwrap();
        persist(&fresh, "ui", "theme", "blue".into()).unwrap();
        let t = std::fs::read_to_string(&fresh).unwrap();
        assert!(t.starts_with("# only a comment"), "{t}");
        let p = dir.path().join("config.toml");
        std::fs::write(&p, "# mine\n[ui]\ntheme = \"black\" # inline\n").unwrap();
        persist(&p, "ui", "theme", "green".into()).unwrap();
        persist(&p, "fonts", "style", "retro-ascii".into()).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("# mine"));
        let t: toml::Table = text.parse().unwrap();
        assert_eq!(t["ui"]["theme"].as_str(), Some("green"));
        assert_eq!(t["fonts"]["style"].as_str(), Some("retro-ascii"));
        assert!(persist(&p, "ui]\nx", "y", "z".into()).is_err());
    }

    #[test]
    fn console_detection() {
        let mut c = Config::default();
        assert!(c.console_active(&env(&[("TERM", "linux")])));
        assert!(!c.console_active(&env(&[("TERM", "xterm-256color")])));
        c.console_mode = "on".into();
        assert!(c.console_active(&env(&[])));
    }
}
