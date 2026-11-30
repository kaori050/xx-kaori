//! Application state + input handling (no drawing here - see ui/draw.rs).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::text::Line;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use crate::accounts::AccountStore;
use crate::api::models::{DM_GUILD, Channel, Media, Message};
use crate::captcha::{self, Challenge, Helper, Solution};
use crate::config::{self, Config};
use crate::crypto::{self, CipherSession};
use crate::extras::{self, LocalState};
use crate::gateway::{GwCommand, GwEvent};
use crate::media::cache::MediaCache;
use crate::media::{self, Decoded};
use crate::net::{AppEvent, Auth, AuthEvent, Background, Net};
use crate::state::{Change, State};
use crate::ui::fonts::{self, FontStyle};
use crate::ui::input::LineEdit;
use crate::ui::theme::{self, Palette};
use crate::voice::{self, Engine, Link, VoiceEvent, VoiceSession};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Focus {
    /// the top navigation bar
    Bar,
    Guilds,
    Channels,
    Messages,
    Input,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Msg(&'static str, String),
    ConfirmDelete(String, String),
    React(String, String),
    EncryptAs(String, &'static str),
    OpenMedia(String, usize),
    JumpTo(String, Option<String>),
    SwitchAccount(String),
    RemoveAccount(String),
    ConfirmRemoveAccount(String),
    AddAccount,
    OpenDm(String),
    Mention(String),
    CopyText(String),
    Logout,
    ConfirmLogout,
    Noop,
}

/// Top-bar tabs: (label, short label for narrow terminals).
pub const TABS: [(&str, &str); 7] = [("Chat", "Chat"), ("Voice", "Voice"), ("Accounts", "Acc"), ("Settings", "Set"), ("Colours", "Col"), ("Avatar", "Ava"), ("Help", "?")];

/// Something on screen that reacts to the mouse. Rebuilt on every frame by the renderer.
#[derive(Debug, Clone, PartialEq)]
pub enum Hit {
    Tab(usize),
    AccountChip,
    Guild(usize),
    Channel(usize),
    Message(usize),
    Media(usize, usize),
    Member(String),
    Input,
    /// wheel target
    Pane(Pane),
    /// behaves like pressing this key (dock hints)
    Key(KeyCode),
    VoiceBtn(&'static str),
    /// click outside a dialog closes it
    Backdrop,
    /// a row of the open dialog's list
    Row(usize),
    SettingsTab(usize),
    SettingItem(usize),
    SettingOpt(usize, usize),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pane {
    Guilds,
    Channels,
    Chat,
    Members,
    Overlay,
}

pub struct Menu {
    pub title: String,
    pub items: Vec<(String, Action)>,
    pub sel: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SettingKind {
    Choice(Vec<(&'static str, &'static str)>),
    /// colour swatches: the first entry ("theme"/"accent") then the presets
    Colour(&'static str),
    /// audio devices from the OS (true = microphones)
    Device(bool),
    Toggle,
    Text,
    /// Enter runs it
    Button,
    /// live microphone level
    Meter,
    Info,
}

impl SettingKind {
    /// (label, value) options for choice-like kinds.
    pub fn options(&self, devices: Option<&(Vec<String>, Vec<String>)>) -> Vec<(String, String)> {
        match self {
            SettingKind::Choice(o) => o.iter().map(|(l, v)| (l.to_string(), v.to_string())).collect(),
            SettingKind::Colour(first) => {
                let label = if *first == "theme" { "Theme default" } else { "Accent" };
                std::iter::once((label.to_string(), first.to_string()))
                    .chain(theme::ACCENTS.iter().map(|(n, l, _)| (l.to_string(), n.to_string())))
                    .collect()
            }
            SettingKind::Device(input) => {
                let list = devices.map(|d| if *input { d.0.clone() } else { d.1.clone() }).unwrap_or_default();
                let none = if *input { "None - listen only" } else { "None - silent" };
                std::iter::once(("System default".to_string(), "default".to_string()))
                    .chain(list.into_iter().map(|n| (n.clone(), n)))
                    .chain(std::iter::once((none.to_string(), "none".to_string())))
                    .collect()
            }
            _ => vec![],
        }
    }
}

pub struct SettingItem {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: SettingKind,
}

pub struct Settings {
    pub tab: usize,
    pub item: usize,
    pub editing: Option<LineEdit>,
}

pub struct CaptchaUi {
    pub challenge: Challenge,
    pub action: String,
    pub reply: Option<oneshot::Sender<Option<Solution>>>,
    pub helper: Option<Helper>,
    pub url: String,
    pub status: String,
    pub token: LineEdit,
}

pub struct Viewer {
    pub media: Media,
    pub decoded: Arc<Decoded>,
    pub frame: usize,
    pub playing: bool,
    pub last: Instant,
    /// 1.0 = fit to screen; up to 8×
    pub zoom: f32,
    /// -1..1 of the hidden part, when zoomed in
    pub pan: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PickFor {
    Send,
    Avatar,
}

pub struct FilePicker {
    pub purpose: PickFor,
    pub dir: PathBuf,
    pub entries: Vec<(String, bool)>,
    pub sel: usize,
    pub path: LineEdit,
    pub typing: bool,
    pub error: String,
}

pub struct GifPicker {
    pub query: LineEdit,
    pub results: Vec<(String, String, String)>,
    pub sel: usize,
    pub status: String,
    pub dirty_at: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PromptFor {
    DecryptKey,
    EncryptKey(String),
}

pub struct Prompt {
    pub title: String,
    pub input: LineEdit,
    pub mask: bool,
    pub purpose: PromptFor,
}

pub enum Overlay {
    None,
    Help,
    Menu(Menu),
    Settings(Settings),
    Accounts(usize),
    Captcha(Box<CaptchaUi>),
    Viewer(Viewer),
    Files(FilePicker),
    Gifs(GifPicker),
    Prompt(Prompt),
    /// voice panel; usize = selected row in the channel list
    Voice(usize),
}

#[derive(Default)]
pub struct Login {
    pub field: usize, // 0 saved list, 1 token, 2 login, 3 password, 4 mfa
    pub token: LineEdit,
    pub login: LineEdit,
    pub password: LineEdit,
    pub mfa: LineEdit,
    pub ticket: Option<String>,
    pub status: String,
    pub error: bool,
    pub busy: bool,
    pub saved: usize,
}

pub struct Notice {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

pub struct App {
    pub cfg: Config,
    pub policy: Arc<RwLock<Config>>,
    pub env: HashMap<String, String>,
    pub accounts: AccountStore,
    pub local: LocalState,
    pub net: Option<Net>,
    pub auth: Option<Auth>,
    pub tx: UnboundedSender<AppEvent>,
    pub st: State,
    pub login: Option<Login>,
    pub overlay: Overlay,
    pub focus: Focus,
    pub guild_sel: usize,
    pub active_guild: Option<String>,
    pub chan_list: Vec<Channel>,
    pub chan_sel: usize,
    pub active_channel: Option<String>,
    pub msg_sel: Option<usize>,
    pub input: LineEdit,
    pub reply_to: Option<Message>,
    pub editing: Option<Message>,
    pub cipher: CipherSession,
    pub media: MediaCache,
    pub voice: Option<VoiceSession>,
    pub status: String,
    pub presence: String,
    pub notices: VecDeque<Notice>,
    pub tick: u64,
    pub show_members: bool,
    pub quit: bool,
    pub last_typing: Option<Instant>,
    pub loading_older: bool,
    pub console: bool,
    pub demo: bool,
    pub token: Option<String>,
    pub render_cache: RefCell<HashMap<(String, u16, u16), Vec<Line<'static>>>>,
    pub wanted_media: RefCell<Vec<String>>,
    pub bell_pending: bool,
    pub hq_request: Option<(String, u16, u16)>,
    /// clickable regions of the last frame (later entries are on top)
    pub hits: RefCell<Vec<(Rect, Hit)>>,
    /// terminal graphics (Kitty / Sixel / iTerm2) - None = colour half-blocks
    pub picker: Option<ratatui_image::picker::Picker>,
    /// encoded terminal images, keyed by url|size|frame|zoom
    pub gfx: RefCell<HashMap<String, ratatui_image::protocol::Protocol>>,
    pub bar_sel: usize,
    pub members_scroll: usize,
    pub help_scroll: usize,
    pub engine: Engine,
    pub audio_devices: Option<(Vec<String>, Vec<String>)>,
    /// the terminal reports key releases (true push-to-talk)
    pub key_release: bool,
}

pub const HELP_KEYS: [(&str, &str); 22] = [
    ("Tab / Shift+Tab", "move between panels: servers · channels · messages · input"),
    ("↑ / ↓ · Enter", "move · open channel or join voice · message actions menu"),
    ("S / F7", "Settings - theme, font, density, images, encryption, voice, network"),
    ("A / F12", "Accounts - swap, add, remove (also click the header)"),
    ("V", "Voice - join a channel / voice controls"),
    ("M · D · P · L", "voice: microphone · sound · push-to-talk · leave"),
    ("F", "search messages (/find words from:name)"),
    ("G / F6 · U / F5", "send a GIF · attach an image"),
    ("I · /", "write a message · type a command"),
    ("Messages: R E O C B Del", "reply · edit · open image/GIF · copy · bookmark · delete"),
    ("Messages: ↑ at top / Home", "load older messages"),
    ("Channels: R", "mark as read"),
    ("Esc", "cancel reply/edit · back to messages · close dialog"),
    ("↑ / ↓ in the input", "input history"),
    ("F2 · F10", "next theme · next font style"),
    ("Ctrl+U", "show / hide members"),
    ("Viewer: Space ← → H O", "pause · frames · high quality (Kitty/iTerm2/Sixel) · open original"),
    ("/theme /font /enc /key", "black|blue|green · style · fun encryption · xor keys"),
    ("/rot13 /b64 /rev /leet /xor", "send one encrypted message"),
    ("/reply /edit /delete /react", "message actions as commands"),
    ("/presence /logout /termfont", "status · log out · terminal font snippet"),
    ("Ctrl+Q / Ctrl+C", "quit"),
];

impl App {
    pub fn new(cfg: Config, env: HashMap<String, String>, accounts: AccountStore, local: LocalState, tx: UnboundedSender<AppEvent>, cache_dir: Option<PathBuf>) -> Self {
        let console = cfg.console_active(&env);
        let mut cfg = cfg;
        if console && matches!(cfg.font_style.as_str(), "default" | "nerd-icons") {
            cfg.font_style = "retro-ascii".into();
        }
        let mut cipher = CipherSession::new();
        if cfg.default_encryption != "off" {
            let key = (cfg.default_encryption == "xor").then(|| cfg.default_xor_key.clone());
            cipher.arm(&cfg.default_encryption, key, None);
        }
        let policy = Arc::new(RwLock::new(cfg.clone()));
        Self {
            policy,
            env,
            accounts,
            local,
            net: None,
            auth: None,
            tx,
            st: State::default(),
            login: None,
            overlay: Overlay::None,
            focus: Focus::Input,
            guild_sel: 0,
            active_guild: None,
            chan_list: vec![],
            chan_sel: 0,
            active_channel: None,
            msg_sel: None,
            input: LineEdit::default(),
            reply_to: None,
            editing: None,
            cipher,
            media: MediaCache::new(cache_dir.map(|d| d.join("media"))),
            voice: None,
            status: "starting".into(),
            presence: "online".into(),
            notices: VecDeque::new(),
            tick: 0,
            show_members: true,
            quit: false,
            last_typing: None,
            loading_older: false,
            console,
            demo: false,
            token: None,
            render_cache: RefCell::new(HashMap::new()),
            wanted_media: RefCell::new(vec![]),
            bell_pending: false,
            hq_request: None,
            hits: RefCell::new(vec![]),
            picker: None,
            gfx: RefCell::new(HashMap::new()),
            bar_sel: 0,
            members_scroll: 0,
            help_scroll: 0,
            engine: Engine::new(cfg.voice_volume, &cfg.voice_sensitivity),
            audio_devices: None,
            key_release: false,
            cfg,
        }
    }

    /// Theme + accent/border choices (static: no animated colours, so frames are stable).
    pub fn palette(&self) -> Palette {
        theme::customized(&self.cfg.theme, &self.cfg.accent_color, &self.cfg.border_color)
    }

    /// Which screen is up - when it changes, the terminal is repainted from scratch.
    pub fn screen_kind(&self) -> String {
        let o = match &self.overlay {
            Overlay::None => "main".to_string(),
            Overlay::Help => "help".into(),
            Overlay::Menu(m) => format!("menu:{}", m.title),
            Overlay::Settings(s) => format!("settings:{}", s.tab),
            Overlay::Accounts(_) => "accounts".into(),
            Overlay::Captcha(_) => "captcha".into(),
            Overlay::Viewer(v) => format!("viewer:{}", v.media.fetch_url),
            Overlay::Files(_) => "files".into(),
            Overlay::Gifs(_) => "gifs".into(),
            Overlay::Prompt(_) => "prompt".into(),
            Overlay::Voice(_) => "voice".into(),
        };
        format!("{}|{o}|{}", self.login.is_some(), self.active_channel.clone().unwrap_or_default())
    }

    /// Nick colour according to Settings → Colours → Nicknames.
    pub fn nick(&self, id: &str) -> ratatui::style::Color {
        match self.cfg.nick_colors.as_str() {
            "accent" => self.palette().accent2,
            "mono" => self.palette().text,
            _ => theme::nick_color(id),
        }
    }

    pub fn graphics(&self) -> bool {
        self.picker.as_ref().is_some_and(|p| p.protocol_type() != ratatui_image::picker::ProtocolType::Halfblocks)
            && self.cfg.images == "auto"
            && !self.console
    }

    /// Media key of my avatar: local file, else my Discord avatar. None → pixel identicon.
    pub fn avatar_key(&self) -> Option<String> {
        if !self.cfg.avatar_path.is_empty() {
            return Some(format!("file://{}", self.cfg.avatar_path));
        }
        self.st.me.as_ref().and_then(|u| u.avatar_url(128)).filter(|_| self.cfg.load_media && !self.demo)
    }
    pub fn avatar_image(&self) -> Option<Arc<Decoded>> {
        let key = self.avatar_key()?;
        match self.media.get(&key) {
            Some(d) => Some(d),
            None => {
                if self.media.error(&key).is_none() {
                    self.wanted_media.borrow_mut().push(key);
                }
                None
            }
        }
    }
    pub fn font(&self) -> FontStyle {
        fonts::style(&self.cfg.font_style)
    }
    pub fn ascii(&self) -> bool {
        self.console || self.cfg.font_style == "retro-ascii"
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.notices.push_back(Notice { text: text.into(), error: false, at: Instant::now() });
        while self.notices.len() > 5 {
            self.notices.pop_front();
        }
    }
    pub fn error(&mut self, text: impl Into<String>) {
        self.notices.push_back(Notice { text: text.into(), error: true, at: Instant::now() });
    }
    pub fn current_notice(&self) -> Option<&Notice> {
        self.notices.back().filter(|n| n.at.elapsed() < Duration::from_secs(6))
    }

    fn sync_policy(&self) {
        if let Ok(mut p) = self.policy.write() {
            *p = self.cfg.clone();
        }
    }

    fn persist(&mut self, section: &str, key: &str, value: toml_edit::Value) {
        if let Some(path) = self.cfg.config_path.clone()
            && let Err(e) = config::persist(&path, section, key, value) {
                self.error(format!("could not save to config: {e}"));
            }
        self.sync_policy();
    }

    // ------------------------------------------------------------------ lifecycle
    pub fn start_demo(&mut self) {
        self.demo = true;
        let mut net = Net::demo(self.tx.clone(), self.policy.clone());
        net.start();
        self.net = Some(net);
    }

    /// Connect with a token (saved session, DISCORD_TOKEN or a fresh login).
    pub fn connect(&mut self, token: String) {
        self.reset();
        match Net::discord(&self.cfg, token.clone(), self.tx.clone(), self.policy.clone(), self.media.dir.clone()) {
            Ok(mut net) => {
                net.start();
                self.net = Some(net);
                self.token = Some(token);
                self.status = "connecting".into();
                self.login = None;
            }
            Err(e) => self.show_login(&format!("cannot start: {e}")),
        }
    }

    pub fn show_login(&mut self, notice: &str) {
        if let Some(n) = self.net.as_mut() {
            n.stop();
        }
        self.net = None;
        self.auth = Auth::new(&self.cfg, self.tx.clone()).ok();
        let mut l = Login { field: if self.accounts.accounts.is_empty() { 1 } else { 0 }, ..Default::default() };
        l.status = notice.to_string();
        l.error = !notice.is_empty() && !notice.starts_with("log in");
        if let Some(e) = self.accounts.error.take() {
            l.status = e;
            l.error = true;
        }
        self.login = Some(l);
        self.status = "logged out".into();
    }

    fn reset(&mut self) {
        if let Some(n) = self.net.as_mut() {
            n.stop();
        }
        self.net = None;
        self.st = State::default();
        self.active_guild = None;
        self.active_channel = None;
        self.chan_list.clear();
        self.msg_sel = None;
        self.reply_to = None;
        self.editing = None;
        self.leave_voice_quietly();
        self.guild_sel = 0;
        self.chan_sel = 0;
        self.members_scroll = 0;
    }

    pub fn start(&mut self, demo: bool) {
        if demo {
            self.start_demo();
            return;
        }
        let token = if !self.cfg.token.is_empty() { Some(self.cfg.token.clone()) } else { self.accounts.current().map(|a| a.token.clone()) };
        match token {
            Some(t) => self.connect(t),
            None => self.show_login("log in to your Discord account"),
        }
    }

    // ------------------------------------------------------------------ navigation data
    pub fn guild_ids(&self) -> Vec<String> {
        std::iter::once(DM_GUILD.to_string()).chain(self.st.guilds.iter().map(|g| g.id.clone())).collect()
    }

    pub fn guild_name(&self, id: &str) -> String {
        if id == DM_GUILD { "Direct Messages".into() } else { self.st.guild(id).map(|g| g.title()).unwrap_or_else(|| id.into()) }
    }

    fn refresh_channels(&mut self) {
        let Some(g) = self.active_guild.clone() else { return };
        let mut list = self.st.visible_channels(&g);
        if g == DM_GUILD {
            let (unread, read): (Vec<Channel>, Vec<Channel>) = list.into_iter().partition(|c| self.st.unread.contains(&c.id) || self.st.mentions.contains(&c.id));
            list = if unread.is_empty() {
                read
            } else {
                let hdr = |id: &str, name: &str| Channel { id: id.into(), name: Some(name.into()), kind: 4, ..Default::default() };
                std::iter::once(hdr("hdr-unread", "Unread")).chain(unread).chain(std::iter::once(hdr("hdr-all", "All messages"))).chain(read).collect()
            };
        }
        self.chan_list = list;
        if let Some(active) = &self.active_channel
            && let Some(i) = self.chan_list.iter().position(|c| &c.id == active) {
                self.chan_sel = i;
            }
        self.chan_sel = self.chan_sel.min(self.chan_list.len().saturating_sub(1));
    }

    pub fn select_guild(&mut self, id: &str, open_first: bool) {
        self.active_guild = Some(id.to_string());
        if let Some(i) = self.guild_ids().iter().position(|g| g == id) {
            self.guild_sel = i;
        }
        self.chan_sel = 0;
        self.refresh_channels();
        if open_first {
            let first = self.chan_list.iter().find(|c| c.is_text()).cloned();
            if let Some(c) = first {
                self.open_channel(&c);
            }
        }
    }

    pub fn open_channel(&mut self, c: &Channel) {
        if c.is_category() {
            return;
        }
        if c.is_voice() {
            self.join_voice(c);
            return;
        }
        if self.active_channel.as_deref() != Some(c.id.as_str()) {
            self.reply_to = None;
            self.editing = None;
        }
        self.active_channel = Some(c.id.clone());
        self.msg_sel = None;
        let was_unread = self.st.unread.remove(&c.id) | self.st.mentions.remove(&c.id);
        if was_unread {
            self.refresh_channels(); // DMs: move it out of the "Unread" section
        }
        if let Some(i) = self.chan_list.iter().position(|x| x.id == c.id) {
            self.chan_sel = i;
        }
        let limit = self.cfg.message_limit;
        if !self.st.messages.contains_key(&c.id) {
            if let Some(n) = &self.net {
                n.load_history(c.id.clone(), limit, None);
            }
        } else {
            self.ack_latest();
        }
        if let (Some(n), Some(g)) = (&self.net, self.active_guild.clone())
            && g != DM_GUILD {
                self.st.subscribed.insert(g.clone(), c.id.clone());
                n.gateway(GwCommand::LazyMembers { guild: g, channel: c.id.clone() });
            }
        if let (Some(me), false) = (self.st.me.as_ref().map(|u| u.id.clone()), self.demo) {
            let g = self.active_guild.clone();
            self.accounts.set_location(&me, g.as_deref(), Some(&c.id));
        }
    }

    pub fn jump_to(&mut self, channel_id: &str, message: Option<&str>) {
        let Some(c) = self.st.channel(channel_id).cloned() else {
            self.error("that channel isn't loaded");
            return;
        };
        let g = c.guild();
        if self.active_guild.as_deref() != Some(g.as_str()) {
            self.select_guild(&g, false);
        }
        self.open_channel(&c);
        if let Some(mid) = message
            && let Some(i) = self.messages().iter().position(|m| m.id == mid) {
                self.msg_sel = Some(i);
                self.focus = Focus::Messages;
            }
    }

    fn ack_latest(&mut self) {
        let (Some(c), Some(n)) = (self.active_channel.clone(), &self.net) else { return };
        if let Some(last) = self.st.messages.get(&c).and_then(|l| l.last()) {
            self.st.read_state.insert(c.clone(), last.id.clone());
            n.background(Background::Ack(c, last.id.clone()));
        }
    }

    pub fn messages(&self) -> &[Message] {
        self.active_channel.as_ref().and_then(|c| self.st.messages.get(c)).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn selected_message(&self) -> Option<Message> {
        let msgs = self.messages();
        let i = self.msg_sel.unwrap_or(msgs.len().saturating_sub(1));
        msgs.get(i).cloned()
    }

    fn find_message(&self, id: &str) -> Option<Message> {
        self.st.messages.values().flatten().find(|m| m.id == id).cloned()
    }

    fn load_older(&mut self) {
        let Some(c) = self.active_channel.clone() else { return };
        if self.loading_older {
            return;
        }
        if self.st.history_done.contains(&c) {
            self.notify("beginning of the conversation");
            return;
        }
        let first = self.messages().first().map(|m| m.id.clone());
        if let Some(n) = &self.net {
            self.loading_older = true;
            n.load_history(c, self.cfg.message_limit, first);
        }
    }

    // ------------------------------------------------------------------ network events
    pub fn on_event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::Started(Ok((me, gw))) => {
                if let Some(url) = gw {
                    self.cfg.discovered_gateway = url;
                    self.sync_policy();
                }
                if let (Some(t), false) = (self.token.clone(), self.demo) {
                    let a = self.accounts.remember(&me.id, &me.username, me.display(), me.discriminator.as_deref().unwrap_or("0"), &t);
                    let _ = a;
                }
                self.st.me = Some(me);
            }
            AppEvent::Started(Err(e)) => {
                if let Some(rest) = e.strip_prefix("AUTH: ") {
                    if let (Some(t), Some(cur)) = (&self.token, self.accounts.current().cloned())
                        && &cur.token == t {
                            self.accounts.forget(&cur.user_id);
                        }
                    self.show_login(&format!("session ended: {rest} - please log in again"));
                } else {
                    self.status = "error".into();
                    self.error(format!("startup failed: {e} - /reconnect to retry"));
                }
            }
            AppEvent::Gw(GwEvent::Status(s)) => self.status = s,
            AppEvent::Gw(GwEvent::AuthFailed) => self.show_login("session ended: the gateway rejected the token - log in again"),
            AppEvent::Gw(GwEvent::Dispatch(name, data)) => self.on_dispatch(&name, &data),
            AppEvent::History { channel, before, result } => {
                self.loading_older = false;
                match result {
                    Ok(msgs) => {
                        let old_len = self.st.messages.get(&channel).map(|l| l.len()).unwrap_or(0);
                        let n = msgs.len();
                        self.st.set_history(&channel, msgs, before, self.cfg.message_limit as usize);
                        if before && self.active_channel.as_deref() == Some(channel.as_str()) {
                            let added = self.st.messages.get(&channel).map(|l| l.len()).unwrap_or(0).saturating_sub(old_len);
                            self.msg_sel = Some(added.saturating_sub(1));
                            if n == 0 { self.notify("beginning of the conversation") } else { self.notify(format!("loaded {added} older message(s)")) }
                        }
                        if !before && self.active_channel.as_deref() == Some(channel.as_str()) {
                            self.ack_latest();
                        }
                    }
                    Err(e) => self.error(format!("cannot load messages: {e}")),
                }
            }
            AppEvent::Sent(Ok(m)) => {
                self.st.add_message(m);
                self.msg_sel = None;
            }
            AppEvent::Sent(Err(e)) => self.error(format!("send failed: {e}")),
            AppEvent::Edited(Ok(m)) => self.st.replace_message(m),
            AppEvent::Edited(Err(e)) => self.error(format!("edit failed: {e}")),
            AppEvent::Deleted { channel, id, result } => match result {
                Ok(()) => self.st.remove_message(&channel, &id),
                Err(e) => self.error(format!("delete failed: {e}")),
            },
            AppEvent::Media(url, r) => {
                self.media.finish(&url, r);
                self.render_cache.borrow_mut().retain(|k, _| k.0 != url);
            }
            AppEvent::Gifs(r) => {
                if let Overlay::Gifs(g) = &mut self.overlay {
                    match r {
                        Ok(list) => {
                            g.status = if list.is_empty() { "no GIFs found".into() } else { String::new() };
                            g.results = list;
                            g.sel = 0;
                        }
                        Err(e) => g.status = format!("GIF search unavailable: {e}"),
                    }
                }
            }
            AppEvent::Auth(a) => self.on_auth(a),
            AppEvent::Notice(t) => self.error(t),
            AppEvent::Voice(ev) => self.on_voice_event(ev),
            AppEvent::Devices(i, o) => self.audio_devices = Some((i, o)),
            AppEvent::Avatar(r) => match r {
                Ok(u) => {
                    if let Some(me) = self.st.me.as_mut() {
                        me.avatar = u.avatar.clone();
                    }
                    self.notify("profile avatar updated on Discord");
                }
                Err(e) => self.error(format!("avatar upload failed: {e}")),
            },
            AppEvent::DmOpened(r) => match r {
                Ok(v) => {
                    let id = v.get("id").and_then(|x| x.as_str()).unwrap_or_default().to_string();
                    if !id.is_empty() {
                        self.st.apply("CHANNEL_CREATE", &v);
                        self.select_guild(DM_GUILD, false);
                        if let Some(c) = self.st.channel(&id).cloned() {
                            self.open_channel(&c);
                            self.focus = Focus::Input;
                        }
                    }
                }
                Err(e) => self.error(format!("can't open a DM: {e}")),
            },
            AppEvent::Captcha(_) => {} // handled by main (needs async helper start)
        }
    }

    fn on_dispatch(&mut self, name: &str, data: &serde_json::Value) {
        self.voice_dispatch(name, data);
        let changes = self.st.apply(name, data);
        for ch in changes {
            match ch {
                Change::Guilds => {
                    if self.active_guild.is_none() {
                        let last = self.accounts.current().filter(|_| !self.demo).and_then(|a| Some((a.last_guild.clone()?, a.last_channel.clone())));
                        match last.filter(|(g, _)| g == DM_GUILD || self.st.guild(g).is_some()) {
                            Some((g, ch)) => {
                                self.select_guild(&g, ch.is_none());
                                if let Some(c) = ch.and_then(|c| self.st.channel(&c).cloned()) {
                                    self.open_channel(&c);
                                }
                            }
                            None => {
                                let first = self.st.guilds.first().map(|g| g.id.clone()).unwrap_or_else(|| DM_GUILD.into());
                                self.select_guild(&first, true);
                            }
                        }
                    } else {
                        self.refresh_channels();
                    }
                }
                Change::Channels | Change::Read => self.refresh_channels(),
                Change::NewMessage(m) => {
                    let active = self.active_channel.as_deref() == Some(m.channel_id.as_str());
                    let me = self.st.me_id();
                    if !active && m.author.id != me {
                        self.st.unread.insert(m.channel_id.clone());
                    }
                    let mention = m.mentions_user(&me) || (self.st.channel(&m.channel_id).is_some_and(|c| c.is_dm()) && m.author.id != me);
                    if m.author.id != me && (mention || self.cfg.notify_level == "all") && self.cfg.notify_level != "off" {
                        if self.cfg.bell {
                            self.bell_pending = true;
                        }
                        if mention && !active {
                            self.st.mentions.insert(m.channel_id.clone());
                            let where_ = self.st.channel(&m.channel_id).map(|c| c.label()).unwrap_or_else(|| "DM".into());
                            self.notify(format!("{} in #{where_}: {}", m.author.display(), m.body().chars().take(60).collect::<String>()));
                        }
                    }
                    if active {
                        self.ack_latest();
                    }
                    self.refresh_channels();
                }
                Change::Voice => {
                    let me = self.st.me_id();
                    if let Some(v) = &self.voice
                        && self.st.roster.channel_of(&me).is_none() && !self.demo && self.status == "online" {
                            let _ = v;
                        }
                }
                _ => {}
            }
        }
    }

    fn on_auth(&mut self, a: AuthEvent) {
        let Some(l) = self.login.as_mut() else { return };
        l.busy = false;
        match a {
            AuthEvent::Ok { user, token } => {
                self.accounts.remember(&user.id, &user.username, user.display(), user.discriminator.as_deref().unwrap_or("0"), &token);
                self.connect(token);
            }
            AuthEvent::Mfa { ticket } => {
                l.ticket = Some(ticket);
                l.field = 4;
                l.password.clear();
                l.status = "2FA is on - enter the 6-digit code from your authenticator app".into();
                l.error = false;
            }
            AuthEvent::Failed(e) => {
                if !e.contains("CAPTCHA cancelled") {
                    l.password.clear();
                }
                l.status = e;
                l.error = true;
            }
        }
    }

    // ------------------------------------------------------------------ captcha
    pub fn show_captcha(&mut self, req: crate::api::rest::CaptchaRequest, helper: Option<Helper>) {
        let url = helper.as_ref().map(|h| h.url.clone()).unwrap_or_default();
        let ssh = captcha::is_ssh(&self.env);
        let display = captcha::has_display(&self.env, std::env::consts::OS);
        let mut status;
        if !url.is_empty() {
            if self.cfg.auto_open_captcha_browser && display && captcha::open_in_browser(&url, &self.env) {
                status = "Opened in your browser - solve it there; this dialog continues by itself.".into();
            } else {
                let tool = captcha::copy_text(&url, &self.env);
                status = format!(
                    "No graphical browser here. Open the link on a machine with a browser ({}), solve it - or paste the token below.",
                    tool.map(|t| format!("copied with {t}")).unwrap_or_else(|| "copy it from above".into())
                );
                if ssh {
                    status.push_str(&format!("  {}", captcha::ssh_hint(helper.as_ref().map(|h| h.port).unwrap_or(0), true)));
                }
            }
        } else {
            status = "The helper page couldn't start - paste a solved token below or cancel.".into();
        }
        self.notify(format!("Discord wants a CAPTCHA to {}", req.action));
        self.overlay = Overlay::Captcha(Box::new(CaptchaUi {
            challenge: req.challenge,
            action: req.action,
            reply: Some(req.reply),
            helper,
            url,
            status,
            token: LineEdit::default(),
        }));
    }

    fn finish_captcha(&mut self, raw: Option<String>) {
        let Overlay::Captcha(c) = &mut self.overlay else { return };
        let answer = match raw {
            Some(r) => match Solution::new(&c.challenge, &r) {
                Ok(s) => Some(s),
                Err(e) => {
                    c.status = e;
                    return;
                }
            },
            None => None,
        };
        if let Some(reply) = c.reply.take() {
            let _ = reply.send(answer.clone());
        }
        if answer.is_none() {
            self.notify("CAPTCHA cancelled");
        }
        self.overlay = Overlay::None;
    }

    /// Called every tick: helper page result, GIF search debounce, viewer frames, typing expiry.
    pub fn on_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        let mut solved: Option<String> = None;
        if let Overlay::Captcha(c) = &mut self.overlay
            && let Some(h) = c.helper.as_mut()
                && let Ok(t) = h.result.try_recv() {
                    solved = Some(t);
                }
        if let Some(t) = solved {
            self.finish_captcha(Some(t));
        }
        let mut search: Option<String> = None;
        if let Overlay::Gifs(g) = &mut self.overlay
            && g.dirty_at.is_some_and(|t| t.elapsed() > Duration::from_millis(250)) {
                g.dirty_at = None;
                g.status = "searching...".into();
                search = Some(g.query.text.clone());
            }
        if let (Some(q), Some(n)) = (search, &self.net) {
            n.search_gifs(q);
        }
        if let Overlay::Viewer(v) = &mut self.overlay
            && v.playing && v.decoded.animated() && v.last.elapsed() >= v.decoded.delays[v.frame % v.decoded.delays.len()] {
                v.frame = (v.frame + 1) % v.decoded.frames.len();
                v.last = Instant::now();
            }
        for n in self.engine.shared.take_notes() {
            self.error(n);
        }
        if self.demo && self.voice.is_some() && self.tick % 40 < 14 {
            // demo: Bob "talks" now and then so the speaking indicators can be seen
            self.engine.shared.mark_speaking("4");
        }
        let wanted: Vec<String> = self.wanted_media.borrow_mut().drain(..).collect();
        for url in wanted {
            if self.media.begin(&url)
                && let Some(n) = &self.net {
                    n.fetch_media(url);
                }
        }
    }

    // ------------------------------------------------------------------ sending
    fn dropped_file(text: &str) -> Option<PathBuf> {
        let raw = text.trim().trim_matches(|c| c == '\'' || c == '"').replace("\\ ", " ");
        if !(raw.starts_with('/') || raw.starts_with('~') || raw.starts_with("./")) || raw.contains('\n') {
            return None;
        }
        let p = if let Some(rest) = raw.strip_prefix("~/") {
            dirs::home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(&raw))
        } else {
            PathBuf::from(&raw)
        };
        (media::is_image_path(&p) && p.is_file()).then_some(p)
    }

    pub fn send_text(&mut self, text: &str, raw: bool) {
        let Some(c) = self.active_channel.clone() else {
            self.error("open a channel first");
            return;
        };
        let body = if raw { text.to_string() } else { extras::expand(text, self.ascii()) };
        let chunks: Vec<String> = if body.chars().count() > crypto::MAX_MESSAGE_LEN && !raw {
            let chars: Vec<char> = body.chars().collect();
            chars.chunks(1900).map(|c| c.iter().collect()).collect()
        } else {
            vec![body]
        };
        let reply = self.reply_to.take().map(|m| m.id);
        for chunk in chunks {
            let wire = if raw {
                chunk
            } else {
                match self.cipher.outgoing(&chunk) {
                    Ok(w) => w,
                    Err(e) => {
                        self.error(format!("not sent: {e}"));
                        return;
                    }
                }
            };
            if let Some(n) = &self.net {
                n.send(c.clone(), wire, reply.clone(), vec![]);
            }
        }
    }

    pub fn send_files(&mut self, files: Vec<PathBuf>) {
        let Some(c) = self.active_channel.clone() else {
            self.error("open a channel first");
            return;
        };
        for f in &files {
            if let Err(e) = media::check_upload(f) {
                self.error(format!("not sent: {e}"));
                return;
            }
        }
        let caption = if self.input.text.starts_with('/') { String::new() } else { self.input.take() };
        let reply = self.reply_to.take().map(|m| m.id);
        self.notify(format!("uploading {}...", files.iter().filter_map(|f| f.file_name()?.to_str()).collect::<Vec<_>>().join(", ")));
        if let Some(n) = &self.net {
            n.send(c, caption, reply, files);
        }
    }

    fn send_encrypted(&mut self, spec: &str) {
        match crypto::parse_spec(spec) {
            Ok((mode, key, rest)) if !rest.trim().is_empty() => {
                let text = extras::expand(rest.trim(), self.ascii());
                match crypto::encode(mode, &text, key.as_deref()) {
                    Ok(w) => {
                        if let (Some(k), "xor") = (&key, mode) {
                            self.cipher.add_key(k);
                        }
                        self.send_text(&w, true);
                    }
                    Err(e) => self.error(e.0),
                }
            }
            Ok(_) => self.error("nothing to encrypt - e.g. /enc rot13 hello"),
            Err(e) => self.error(e.0),
        }
    }

    pub fn submit(&mut self) {
        let text = self.input.take();
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        if let Some(m) = self.editing.take()
            && !t.starts_with('/') {
                let body = extras::expand(t, self.ascii());
                if body != m.content
                    && let Some(n) = &self.net {
                        n.edit(m.channel_id.clone(), m.id.clone(), body);
                    }
                return;
            }
        if let Some(p) = Self::dropped_file(t) {
            self.send_files(vec![p]);
        } else if let Some(lit) = t.strip_prefix("//") {
            self.send_text(&format!("/{lit}"), false);
        } else if let Some(cmd) = t.strip_prefix('/') {
            self.command(cmd);
        } else if let Some(spec) = t.strip_prefix(">>") {
            self.send_encrypted(spec);
        } else {
            self.send_text(t, false);
        }
    }

    fn nth(&self, n: usize) -> Option<Message> {
        let msgs = self.messages();
        msgs.len().checked_sub(n).and_then(|i| msgs.get(i)).cloned()
    }

    fn mine(&self) -> Vec<Message> {
        let me = self.st.me_id();
        self.messages().iter().filter(|m| m.author.id == me).cloned().collect()
    }

    // ------------------------------------------------------------------ commands
    pub fn command(&mut self, line: &str) {
        let (cmd, arg) = line.split_once(' ').map(|(a, b)| (a, b.trim())).unwrap_or((line, ""));
        match cmd.to_lowercase().as_str() {
            "help" | "?" | "hotkeys" => self.overlay = Overlay::Help,
            "quit" | "exit" | "q" => self.quit = true,
            "theme" => self.set_theme(if arg.is_empty() { theme::next_theme(&self.cfg.theme) } else { arg }),
            "font" => self.set_font(if arg.is_empty() { fonts::next_style(&self.cfg.font_style) } else { arg }),
            "settings" => self.open_settings(),
            "accounts" | "account" | "me" => self.overlay = Overlay::Accounts(self.active_account_index()),
            "enc" => self.cmd_enc(arg),
            "s" | "secret" => self.send_encrypted(arg),
            "rot13" => self.send_encrypted(&format!("rot13 {arg}")),
            "b64" | "base64" => self.send_encrypted(&format!("base64 {arg}")),
            "rev" | "reverse" => self.send_encrypted(&format!("reverse {arg}")),
            "leet" => self.send_encrypted(&format!("leet {arg}")),
            "xor" => self.send_encrypted(&format!("xor {arg}")),
            "caesar" => self.send_encrypted(&format!("caesar {arg}")),
            "key" => {
                if arg == "clear" {
                    self.cipher.keys.clear();
                    self.notify("all decoding keys forgotten");
                } else if self.cipher.add_key(arg) {
                    self.notify(format!("key {} added", crypto::mask_key(arg)));
                }
            }
            "find" | "search" => self.find(arg),
            "save" | "bookmark" => {
                if let Some(m) = self.nth(arg.parse().unwrap_or(1)) {
                    self.toggle_bookmark(&m);
                }
            }
            "reply" | "r" => {
                let (n, text) = split_n(arg);
                match self.nth(n) {
                    Some(m) => {
                        self.reply_to = Some(m);
                        if !text.is_empty() {
                            self.send_text(&text, false);
                        } else {
                            self.focus = Focus::Input;
                        }
                    }
                    None => self.error(format!("no message #{n}")),
                }
            }
            "edit" => match self.mine().last().cloned() {
                Some(m) if !arg.is_empty() => {
                    if let Some(n) = &self.net {
                        n.edit(m.channel_id.clone(), m.id.clone(), extras::expand(arg, self.ascii()));
                    }
                }
                Some(m) => self.start_edit(m),
                None => self.error("you have no messages here to edit"),
            },
            "delete" | "del" => {
                let mine = self.mine();
                let n: usize = arg.parse().unwrap_or(1);
                match mine.len().checked_sub(n).and_then(|i| mine.get(i)) {
                    Some(m) => self.confirm_delete(m.clone()),
                    None => self.error("no such message of yours here"),
                }
            }
            "react" => {
                let mut parts = arg.split_whitespace();
                let emoji = parts.next().unwrap_or("");
                let n: usize = parts.next().and_then(|x| x.parse().ok()).unwrap_or(1);
                let emoji = if emoji.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !emoji.is_empty() {
                    extras::emote(emoji, false).map(String::from).unwrap_or_else(|| emoji.into())
                } else {
                    extras::expand(emoji, false)
                };
                match (emoji.is_empty(), self.nth(n)) {
                    (false, Some(m)) => self.react(&m, &emoji),
                    _ => self.error("usage: /react 🔥 [n]"),
                }
            }
            "older" => self.load_older(),
            "members" => self.show_members = !self.show_members,
            "presence" | "status" if ["online", "idle", "dnd", "invisible"].contains(&arg) => self.set_presence(arg),
            "status" => {
                self.cfg.custom_status = arg.to_string();
                self.persist("perks", "status", arg.into());
                self.notify("custom status set (local)");
            }
            "badge" => {
                if arg == "clear" {
                    self.cfg.badges.clear();
                } else if let Some(b) = arg.strip_prefix("add ") {
                    self.cfg.badges.push(b.trim().to_uppercase().chars().take(12).collect());
                }
                let arr: toml_edit::Array = self.cfg.badges.iter().map(|s| s.as_str()).collect();
                self.persist("perks", "badges", toml_edit::Value::Array(arr));
            }
            "logout" => self.overlay = Overlay::Menu(Menu {
                title: "Log out? This also ends the session token on Discord.".into(),
                items: vec![("× Yes, log out".into(), Action::ConfirmLogout), ("Cancel".into(), Action::Noop)],
                sel: 1,
            }),
            "login" => self.act(Action::AddAccount),
            "reconnect" => {
                if let Some(t) = self.token.clone() {
                    self.connect(t);
                } else if self.demo {
                    self.reset();
                    self.start_demo();
                }
            }
            "termfont" => self.termfont(arg),
            "privacy" => {
                let hosts = if self.demo { "none (demo)".into() } else { self.cfg.allowed_hosts().join(", ") };
                self.notify(format!("TELEMETRY_ENABLED=false · STRICT_API_ONLY={} · allowed: {hosts} · media CDN: {}",
                    self.cfg.strict_api_only, if self.cfg.media_enabled() { self.cfg.media_hosts.join(", ") } else { "off".into() }));
            }
            other => self.error(format!("unknown command /{other} - press ? for help")),
        }
    }

    fn cmd_enc(&mut self, arg: &str) {
        if arg.is_empty() {
            let st = self.cipher.status().unwrap_or_else(|| "off".into());
            self.notify(format!("fun mode: {st} · /enc <mode> [key] <text> · /enc <mode> [key] [n] · /enc off"));
            return;
        }
        if ["off", "stop", "none"].contains(&arg) {
            self.cipher.disarm();
            self.notify("fun mode off");
            return;
        }
        match crypto::parse_spec(arg) {
            Ok((mode, key, rest)) => {
                let rest = rest.trim();
                if !rest.is_empty() && rest.parse::<u32>().is_err() {
                    self.send_encrypted(arg);
                } else {
                    self.cipher.arm(mode, key, rest.parse().ok().filter(|n| *n > 0));
                    self.notify(format!("fun mode on: {}", self.cipher.status().unwrap_or_default()));
                }
            }
            Err(e) => self.error(e.0),
        }
    }

    fn termfont(&mut self, arg: &str) {
        let (sub, rest) = arg.split_once(' ').map(|(a, b)| (a, b.trim())).unwrap_or((arg, ""));
        let target = |name: &str, env: &HashMap<String, String>| -> Option<String> {
            if name.is_empty() { fonts::detect_terminal(env).map(String::from) } else { Some(name.to_string()) }
        };
        match sub {
            "family" if !rest.is_empty() => match fonts::validate_family(rest) {
                Ok(f) => {
                    self.cfg.terminal_font_family = f.clone();
                    self.persist("fonts", "family", f.into());
                }
                Err(e) => self.error(e),
            },
            "size" => match rest.parse::<f64>() {
                Ok(s) if (6.0..=72.0).contains(&s) => {
                    self.cfg.terminal_font_size = s;
                    self.persist("fonts", "size", s.into());
                }
                _ => self.error("font size must be 6..72"),
            },
            "export" => match target(rest, &self.env) {
                Some(t) => match fonts::export(&config::config_dir(&self.env), &t, &self.cfg.terminal_font_family, self.cfg.terminal_font_size) {
                    Ok((p, how)) => self.notify(format!("wrote {} - {how}", p.display())),
                    Err(e) => self.error(e),
                },
                None => self.error(format!("terminal not detected: /termfont export <{}>", fonts::TERMINALS.join("|"))),
            },
            _ => match target(sub, &self.env) {
                Some(t) => match fonts::snippet(&t, &self.cfg.terminal_font_family, self.cfg.terminal_font_size) {
                    Ok((name, text, how)) => self.notify(format!("{t} → {name}: {} ({how})", text.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join(" ; "))),
                    Err(e) => self.error(e),
                },
                None => self.error(format!("terminal not detected - /termfont <{}>", fonts::TERMINALS.join("|"))),
            },
        }
    }

    pub fn find(&mut self, q: &str) {
        let (from, inn, terms) = extras::parse_query(q);
        if from.is_none() && terms.is_empty() {
            self.error("usage: /find words [from:name] [in:channel]");
            return;
        }
        let mut hits: Vec<(String, Action)> = vec![];
        for (cid, msgs) in &self.st.messages {
            let label = self.st.channel(cid).map(|c| c.label()).unwrap_or_else(|| cid.clone());
            if inn.as_ref().is_some_and(|i| !label.to_lowercase().contains(i)) {
                continue;
            }
            for m in msgs.iter().rev() {
                let text = match self.cipher.incoming(&m.content) {
                    Some(d) if d.ok => d.text,
                    _ => m.body(),
                };
                if extras::matches(m, &text, &from, &terms) {
                    hits.push((format!("#{label}  {}  {}: {}", m.time().with_timezone(&chrono::Local).format("%d.%m %H:%M"), m.author.display(),
                        text.chars().take(60).collect::<String>()), Action::JumpTo(cid.clone(), Some(m.id.clone()))));
                }
            }
        }
        if hits.is_empty() {
            self.notify(format!("no matches for {q:?} in loaded messages"));
            return;
        }
        hits.truncate(200);
        self.overlay = Overlay::Menu(Menu { title: format!("{} match(es) for {q:?}", hits.len()), items: hits, sel: 0 });
    }

    // ------------------------------------------------------------------ message actions
    pub fn start_edit(&mut self, m: Message) {
        if m.author.id != self.st.me_id() {
            self.error("you can only edit your own messages");
            return;
        }
        self.reply_to = None;
        self.input.set(&m.content);
        self.editing = Some(m);
        self.focus = Focus::Input;
    }

    fn confirm_delete(&mut self, m: Message) {
        if m.author.id != self.st.me_id() {
            self.error("you can only delete your own messages");
            return;
        }
        let snippet: String = m.content.chars().take(40).collect();
        self.overlay = Overlay::Menu(Menu {
            title: format!("Delete for everyone? '{snippet}'"),
            items: vec![("✕ Yes, delete it".into(), Action::ConfirmDelete(m.channel_id.clone(), m.id.clone())), ("Cancel".into(), Action::Noop)],
            sel: 0,
        });
    }

    fn react(&mut self, m: &Message, emoji: &str) {
        let mine = m.reactions.iter().any(|r| r.label() == emoji && r.me);
        let me = self.st.me_id();
        let _ = me;
        if let Some(n) = &self.net {
            n.background(Background::React { channel: m.channel_id.clone(), id: m.id.clone(), emoji: emoji.into(), add: !mine });
        }
        if !self.demo {
            self.st.apply_reaction(&m.channel_id, &m.id, emoji, if mine { -1 } else { 1 }, true);
        }
    }

    fn toggle_bookmark(&mut self, m: &Message) {
        let label = self.st.channel(&m.channel_id).map(|c| c.label()).unwrap_or_default();
        let saved = self.local.toggle(m, &label);
        self.notify(if saved { "★ saved to bookmarks" } else { "bookmark removed" });
    }

    pub fn open_media(&mut self, m: &Message, idx: usize) {
        let media = m.media();
        let Some(md) = media.get(idx.min(media.len().saturating_sub(1))).cloned() else {
            self.notify("this message has no image or GIF");
            return;
        };
        match self.media.get(&md.fetch_url) {
            Some(d) => {
                let playing = self.cfg.gif_autoplay;
                self.overlay = Overlay::Viewer(Viewer { media: md, decoded: d, frame: 0, playing, last: Instant::now(), zoom: 1.0, pan: (0.0, 0.0) });
            }
            None => {
                if let Some(e) = self.media.error(&md.fetch_url).map(String::from) {
                    if !captcha::open_in_browser(&md.url, &self.env) {
                        self.notify(format!("can't show it here ({e}); link: {}", md.url));
                    }
                } else {
                    self.wanted_media.borrow_mut().push(md.fetch_url.clone());
                    self.notify("loading... press O again in a moment");
                }
            }
        }
    }

    pub fn message_menu(&mut self, m: Message) {
        let me = self.st.me_id();
        let own = m.author.id == me;
        let id = m.id.clone();
        let mut items = vec![("↳ Reply".into(), Action::Msg("reply", id.clone()))];
        if own {
            items.push(("✎ Edit".into(), Action::Msg("edit", id.clone())));
            items.push(("✕ Delete".into(), Action::Msg("delete", id.clone())));
        }
        let media = m.media();
        for (i, md) in media.iter().enumerate() {
            items.push((format!("▣ Open {} {}", if md.animated { "GIF" } else { "image" }, md.filename), Action::OpenMedia(id.clone(), i)));
        }
        items.push(("» Copy text".into(), Action::Msg("copy", id.clone())));
        match self.cipher.incoming(&m.content) {
            Some(d) if !d.ok => items.push(("» Decrypt with a key...".into(), Action::Msg("decrypt", id.clone()))),
            None if own => items.push(("» Encrypt this message...".into(), Action::Msg("encrypt", id.clone()))),
            _ => {}
        }
        for e in ["🔥", "💀", "😂", "👍", "👀"] {
            let mine = m.reactions.iter().any(|r| r.label() == e && r.me);
            items.push((format!("{} {e} on Discord", if mine { "Remove" } else { "React" }), Action::React(id.clone(), e.into())));
        }
        let saved = self.local.is_saved(&id);
        items.push((if saved { "☆ Remove bookmark" } else { "★ Bookmark" }.into(), Action::Msg("bookmark", id.clone())));
        items.push(("» Quote into input".into(), Action::Msg("quote", id)));
        let title = format!("{}: {}", m.author.display(), m.body().chars().take(40).collect::<String>());
        self.overlay = Overlay::Menu(Menu { title, items, sel: 0 });
    }

    pub fn act(&mut self, a: Action) {
        self.overlay = Overlay::None;
        match a {
            Action::Noop => {}
            Action::Msg(kind, id) => {
                let Some(m) = self.find_message(&id) else { return };
                match kind {
                    "reply" => {
                        self.editing = None;
                        self.reply_to = Some(m);
                        self.focus = Focus::Input;
                    }
                    "edit" => self.start_edit(m),
                    "delete" => self.confirm_delete(m),
                    "copy" => {
                        let text = match self.cipher.incoming(&m.content) {
                            Some(d) if d.ok => d.text,
                            _ => m.body(),
                        };
                        let tool = captcha::copy_text(&text, &self.env);
                        self.input.set(&text);
                        self.focus = Focus::Input;
                        self.notify(match tool {
                            Some(t) => format!("copied ({t}) and put into the input"),
                            None => "put into the input (no clipboard tool found)".into(),
                        });
                    }
                    "decrypt" => self.overlay = Overlay::Prompt(Prompt { title: "XOR key for this message".into(), input: LineEdit::default(), mask: true, purpose: PromptFor::DecryptKey }),
                    "encrypt" => {
                        let items = ["rot13", "base64", "reverse", "leet", "xor"]
                            .iter()
                            .map(|mode| (format!("Encrypt as {mode}{}", if *mode == "xor" { " (asks for a key)" } else { "" }), Action::EncryptAs(id.clone(), mode)))
                            .collect();
                        self.overlay = Overlay::Menu(Menu { title: "Encrypt this message as...".into(), items, sel: 0 });
                    }
                    "bookmark" => self.toggle_bookmark(&m),
                    "quote" => {
                        let first = m.body().lines().next().unwrap_or("").to_string();
                        self.input.set(&format!("> {}: {first} - ", m.author.display()));
                        self.focus = Focus::Input;
                    }
                    _ => {}
                }
            }
            Action::ConfirmDelete(c, id) => {
                if let Some(n) = &self.net {
                    n.delete(c, id);
                }
            }
            Action::React(id, e) => {
                if let Some(m) = self.find_message(&id) {
                    self.react(&m, &e);
                }
            }
            Action::EncryptAs(id, "xor") => {
                self.overlay = Overlay::Prompt(Prompt { title: "XOR key".into(), input: LineEdit::default(), mask: true, purpose: PromptFor::EncryptKey(id) });
            }
            Action::EncryptAs(id, mode) => self.encrypt_existing(&id, mode, None),
            Action::OpenMedia(id, i) => {
                if let Some(m) = self.find_message(&id) {
                    self.open_media(&m, i);
                }
            }
            Action::JumpTo(c, m) => self.jump_to(&c, m.as_deref()),
            Action::SwitchAccount(uid) => {
                if let Some(acc) = self.accounts.switch(&uid) {
                    self.notify(format!("switching to {}", acc.handle()));
                    self.connect(acc.token);
                }
            }
            Action::RemoveAccount(uid) => {
                let handle = self.accounts.accounts.iter().find(|a| a.user_id == uid).map(|a| a.handle()).unwrap_or_default();
                self.overlay = Overlay::Menu(Menu {
                    title: format!("Remove {handle} from this computer? (the account itself is not touched)"),
                    items: vec![("✕ Yes, remove it".into(), Action::ConfirmRemoveAccount(uid)), ("Cancel".into(), Action::Noop)],
                    sel: 1,
                });
            }
            Action::ConfirmRemoveAccount(uid) => {
                let active = self.st.me_id() == uid;
                self.accounts.forget(&uid);
                if active {
                    match self.accounts.accounts.first().cloned() {
                        Some(next) => {
                            self.accounts.switch(&next.user_id);
                            self.connect(next.token);
                        }
                        None => {
                            self.reset();
                            self.show_login("account removed - log in again");
                        }
                    }
                } else {
                    self.notify("account removed");
                }
            }
            Action::AddAccount => {
                if self.demo {
                    self.error("demo mode - start without --demo to log in");
                    return;
                }
                self.reset();
                self.show_login("log in to another account - saved accounts are listed above");
            }
            Action::OpenDm(uid) => {
                let existing = self.st.dms.iter().find(|c| !c.is_group_dm() && c.recipients.iter().any(|r| r.id == uid)).cloned();
                match existing {
                    Some(c) => {
                        self.select_guild(DM_GUILD, false);
                        self.open_channel(&c);
                        self.focus = Focus::Input;
                    }
                    None => {
                        if let Some(n) = &self.net {
                            n.open_dm(uid);
                        }
                    }
                }
            }
            Action::Mention(uid) => {
                self.input.insert_str(&format!("<@{uid}> "));
                self.focus = Focus::Input;
            }
            Action::CopyText(t) => {
                let tool = captcha::copy_text(&t, &self.env);
                self.notify(match tool {
                    Some(tool) => format!("copied {t} ({tool})"),
                    None => format!("no clipboard tool - {t}"),
                });
            }
            Action::Logout => self.command("logout"),
            Action::ConfirmLogout => {
                if self.demo {
                    self.error("demo mode has no account to log out of");
                    return;
                }
                if let Some(t) = self.token.take() {
                    Auth::remote_logout(&self.cfg, t);
                }
                let me = self.st.me_id();
                self.accounts.forget(&me);
                self.reset();
                self.show_login("logged out");
            }
        }
    }

    fn encrypt_existing(&mut self, id: &str, mode: &str, key: Option<String>) {
        let Some(m) = self.find_message(id) else { return };
        match crypto::encode(mode, &m.content, key.as_deref()) {
            Ok(w) => {
                if let (Some(k), "xor") = (&key, mode) {
                    self.cipher.add_key(k);
                }
                if let Some(n) = &self.net {
                    n.edit(m.channel_id.clone(), m.id.clone(), w);
                }
            }
            Err(e) => self.error(e.0),
        }
    }

    // ------------------------------------------------------------------ voice
    /// Can this session really talk (feature built in, real network)?
    fn audio_capable(&self) -> bool {
        voice::audio_built() && !self.demo
    }

    pub fn join_voice(&mut self, c: &Channel) {
        if self.voice.as_ref().is_some_and(|v| v.channel_id == c.id) {
            self.notify(format!("already in {}", c.label()));
            return;
        }
        self.leave_voice_quietly();
        let mut session = VoiceSession::new(&c.guild(), &c.id, &c.label(), self.cfg.voice_activation == "ptt", self.audio_capable());
        if self.demo {
            session.self_mute = false;
            session.self_deaf = false;
            session.link = Link::Monitoring("demo - no network, speaking indicators are simulated".into());
        }
        self.sync_voice_flags(&session);
        // DMs/group calls: the voice server is keyed by the channel id
        let guild = (session.guild_id != DM_GUILD).then(|| session.guild_id.clone());
        if let Some(n) = &self.net {
            n.gateway(GwCommand::VoiceState { guild, channel: Some(c.id.clone()), mute: session.self_mute, deaf: session.self_deaf });
        }
        self.notify(if self.demo { format!("joined {} (demo: no audio, speaking is simulated)", c.label()) } else { format!("joining {} ...", c.label()) });
        self.voice = Some(session);
    }

    fn sync_voice_flags(&self, v: &VoiceSession) {
        use std::sync::atomic::Ordering::Relaxed;
        let sh = &self.engine.shared;
        sh.muted.store(v.self_mute, Relaxed);
        sh.deafened.store(v.self_deaf, Relaxed);
        sh.ptt.store(v.ptt, Relaxed);
    }

    /// Leave without notices (account switch, reconnect, quit).
    pub fn leave_voice_quietly(&mut self) {
        self.engine.hang_up();
        if let Some(v) = self.voice.take()
            && let Some(n) = &self.net {
                let guild = (v.guild_id != DM_GUILD).then_some(v.guild_id);
                n.gateway(GwCommand::VoiceState { guild, channel: None, mute: false, deaf: false });
            }
    }

    /// VOICE_STATE_UPDATE (ours → session id) and VOICE_SERVER_UPDATE (token + endpoint).
    fn voice_dispatch(&mut self, name: &str, d: &serde_json::Value) {
        let me = self.st.me_id();
        let s = |k: &str| d.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
        let Some(v) = self.voice.as_mut() else { return };
        match name {
            "VOICE_STATE_UPDATE" if s("user_id") == me => {
                if d.get("channel_id").is_some_and(|c| c.is_null()) && v.link != Link::Joining {
                    // kicked / moved out by someone else
                    self.engine.hang_up();
                    self.voice = None;
                    self.notify("you left the voice channel");
                    return;
                }
                if !s("session_id").is_empty() {
                    v.session_id = Some(s("session_id"));
                }
            }
            "VOICE_SERVER_UPDATE" => {
                let key = if s("guild_id").is_empty() { s("channel_id") } else { s("guild_id") };
                if key == v.guild_id || key == v.channel_id || v.guild_id == DM_GUILD {
                    if s("endpoint").is_empty() {
                        v.link = Link::Connecting; // server reallocating; another update follows
                        return;
                    }
                    v.server = Some((s("token"), s("endpoint")));
                }
            }
            _ => return,
        }
        if matches!(v.link, Link::Joining | Link::Connecting)
            && let Some(mut info) = v.ready_info(&me) {
                if info.guild_id == DM_GUILD {
                    info.guild_id = info.channel_id.clone();
                }
                v.link = Link::Connecting;
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<VoiceEvent>();
                let app_tx = self.tx.clone();
                tokio::spawn(async move {
                    while let Some(e) = rx.recv().await {
                        if app_tx.send(AppEvent::Voice(e)).is_err() {
                            break;
                        }
                    }
                });
                let (i, o) = (self.cfg.voice_input.clone(), self.cfg.voice_output.clone());
                if let Err(e) = self.engine.connect(info, &i, &o, tx) {
                    self.voice_fallback(&e);
                }
            }
    }

    /// Audio failed: stay in the channel, muted + deafened, and say why.
    fn voice_fallback(&mut self, why: &str) {
        self.engine.hang_up();
        let Some(v) = self.voice.as_mut() else { return };
        v.link = Link::Monitoring(why.to_string());
        v.self_mute = true;
        v.self_deaf = true;
        let (g, c) = (v.guild_id.clone(), v.channel_id.clone());
        let v2 = v.clone();
        self.sync_voice_flags(&v2);
        if let Some(n) = &self.net {
            n.gateway(GwCommand::VoiceState { guild: (g != DM_GUILD).then_some(g), channel: Some(c), mute: true, deaf: true });
        }
        self.error(format!("voice: {why} - staying in monitoring mode"));
    }

    fn on_voice_event(&mut self, ev: VoiceEvent) {
        match ev {
            VoiceEvent::Connected => {
                if let Some(v) = self.voice.as_mut() {
                    v.link = Link::Connected;
                    let name = v.channel_name.clone();
                    self.notify(format!("connected to {name} - M mic · D sound · {}", if self.cfg.voice_activation == "ptt" { "hold T to talk" } else { "voice activity" }));
                }
            }
            VoiceEvent::Info(t) => self.notify(t),
            VoiceEvent::Failed(e) => self.voice_fallback(&e),
            VoiceEvent::Disconnected(why) => {
                if let Some(v) = self.voice.as_mut()
                    && v.link == Link::Connected && why != "left" {
                        v.link = Link::Connecting;
                        self.notify(format!("voice connection dropped ({why}) - reconnecting..."));
                    }
            }
        }
    }

    pub fn voice_action(&mut self, what: &str) {
        let Some(v) = self.voice.as_mut() else {
            self.notify("not in a voice channel - press V to join one");
            return;
        };
        match what {
            "mute" => v.toggle_mute(),
            "deaf" => v.toggle_deaf(),
            "ptt" => {
                v.ptt = !v.ptt;
                let mode = if v.ptt { "ptt" } else { "voice" };
                let v2 = v.clone();
                self.sync_voice_flags(&v2);
                self.cfg.voice_activation = mode.into();
                self.persist("voice", "activation", mode.into());
                self.notify(if mode == "ptt" { "push-to-talk: hold T (Ctrl+Space while typing)" } else { "voice activity: the mic opens when you speak" });
                return;
            }
            "leave" => {
                let name = v.channel_name.clone();
                self.leave_voice_quietly();
                self.notify(format!("left {name}"));
                return;
            }
            _ => return,
        }
        let v2 = v.clone();
        self.sync_voice_flags(&v2);
        let (g, c, m, d) = (v2.guild_id.clone(), v2.channel_id.clone(), v2.self_mute, v2.self_deaf);
        if !m && matches!(v2.link, Link::Monitoring(_)) && !self.demo {
            self.notify("others see you unmuted, but this session sends no audio (monitoring mode)");
        }
        if let Some(n) = &self.net {
            n.gateway(GwCommand::VoiceState { guild: (g != DM_GUILD).then_some(g), channel: Some(c), mute: m, deaf: d });
        }
    }

    /// Push-to-talk key went down / up.
    pub fn ptt(&mut self, down: bool) {
        if self.voice.is_none() {
            return;
        }
        if down {
            self.engine.shared.ptt_down(self.key_release);
        } else {
            self.engine.shared.ptt_up();
        }
    }

    pub fn voice_menu(&mut self) {
        self.request_devices();
        self.overlay = Overlay::Voice(0);
    }

    /// Voice channels across all servers (for the voice panel).
    pub fn voice_channels(&self) -> Vec<Channel> {
        let mut out = vec![];
        for g in self.guild_ids() {
            out.extend(self.st.visible_channels(&g).into_iter().filter(|c| c.is_voice()));
        }
        out
    }

    /// Ask the OS for audio devices in the background (CoreAudio/ALSA can be slow).
    pub fn request_devices(&mut self) {
        if self.audio_devices.is_some() || !voice::audio_built() {
            return;
        }
        self.audio_devices = Some((vec![], vec![]));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let (i, o) = voice::list_devices();
            let _ = tx.send(AppEvent::Devices(i, o));
        });
    }

    fn set_presence(&mut self, s: &str) {
        self.presence = s.into();
        if let Some(n) = &self.net {
            n.gateway(GwCommand::Presence(s.into()));
        }
        let me = self.st.me_id();
        if !self.demo {
            self.accounts.set_status(&me, s);
        }
        self.notify(format!("status: {s}"));
    }

    // ------------------------------------------------------------------ settings
    pub const TAB_COLOURS: usize = 1;
    pub const TAB_AVATAR: usize = 2;
    pub const TAB_VOICE: usize = 4;

    pub fn settings_tabs() -> Vec<(&'static str, Vec<SettingItem>)> {
        use SettingKind::*;
        vec![
            ("Appearance", vec![
                SettingItem { key: "theme", label: "Theme", kind: Choice(vec![("Black", "black"), ("Blue", "blue"), ("Green", "green")]) },
                SettingItem { key: "font", label: "Font style", kind: Choice(vec![("Default", "default"), ("Bold Headers", "bold-headers"), ("Nerd Icons", "nerd-icons"), ("Retro ASCII", "retro-ascii")]) },
                SettingItem { key: "density", label: "Message density", kind: Choice(vec![("Normal", "normal"), ("Compact", "compact")]) },
            ]),
            ("Colours", vec![
                SettingItem { key: "theme", label: "Base theme", kind: Choice(vec![("Black", "black"), ("Blue", "blue"), ("Green", "green")]) },
                SettingItem { key: "accent", label: "Accent colour", kind: Colour("theme") },
                SettingItem { key: "accent_hex", label: "Custom accent #RRGGBB", kind: Text },
                SettingItem { key: "border", label: "Panel borders", kind: Colour("theme") },
                SettingItem { key: "border_hex", label: "Custom border #RRGGBB", kind: Text },
                SettingItem { key: "nicks", label: "Nicknames", kind: Choice(vec![("Rainbow (per user)", "rainbow"), ("Accent", "accent"), ("Plain", "mono")]) },
                SettingItem { key: "colours_reset", label: "Reset colours to the theme", kind: Button },
            ]),
            ("Avatar", vec![
                SettingItem { key: "avatar_pick", label: "Choose an image from disk...", kind: Button },
                SettingItem { key: "avatar_upload", label: "Upload it as my Discord avatar", kind: Button },
                SettingItem { key: "avatar_style", label: "Show it as", kind: Choice(vec![("Photo", "photo"), ("Pixel art", "pixel"), ("ASCII", "ascii"), ("Initials", "initials")]) },
                SettingItem { key: "avatar_frame", label: "Frame colour", kind: Colour("accent") },
                SettingItem { key: "avatar_frame_hex", label: "Custom frame #RRGGBB", kind: Text },
                SettingItem { key: "avatar_clear", label: "Forget the local image", kind: Button },
            ]),
            ("Chat & media", vec![
                SettingItem { key: "images", label: "Images in chat", kind: Choice(vec![("Auto (real pixels when possible)", "auto"), ("Colour blocks", "blocks"), ("ASCII", "ascii"), ("Hide", "hide")]) },
                SettingItem { key: "gif_autoplay", label: "Play GIFs automatically", kind: Toggle },
                SettingItem { key: "load_media", label: "Load images from Discord's media CDN", kind: Toggle },
                SettingItem { key: "default_encryption", label: "Encrypt my messages by default", kind: Choice(vec![("Off", "off"), ("ROT13", "rot13"), ("XOR", "xor"), ("Base64", "base64")]) },
                SettingItem { key: "default_xor_key", label: "XOR key", kind: Text },
                SettingItem { key: "bell", label: "Terminal bell on mentions", kind: Toggle },
                SettingItem { key: "notify_level", label: "Notify about", kind: Choice(vec![("All messages", "all"), ("Mentions & DMs", "mentions"), ("Nothing", "off")]) },
            ]),
            ("Voice", vec![
                SettingItem { key: "voice_status", label: "Audio", kind: Info },
                SettingItem { key: "voice_input", label: "Microphone", kind: Device(true) },
                SettingItem { key: "voice_output", label: "Speakers / headphones", kind: Device(false) },
                SettingItem { key: "mic_test", label: "Test the microphone", kind: Toggle },
                SettingItem { key: "mic_level", label: "Input level", kind: Meter },
                SettingItem { key: "voice_activation", label: "Talk with", kind: Choice(vec![("Voice activity", "voice"), ("Push-to-talk (hold T)", "ptt")]) },
                SettingItem { key: "voice_sensitivity", label: "Voice activity sensitivity", kind: Choice(vec![("Low", "low"), ("Medium", "medium"), ("High", "high")]) },
                SettingItem { key: "voice_volume", label: "Volume of others", kind: Choice(vec![("50%", "50"), ("75%", "75"), ("100%", "100"), ("150%", "150"), ("200%", "200")]) },
            ]),
            ("Network & privacy", vec![
                SettingItem { key: "api_base_url", label: "API_BASE_URL (used from the next connect)", kind: Text },
                SettingItem { key: "auto_open_captcha_browser", label: "Open CAPTCHA pages in a browser", kind: Toggle },
                SettingItem { key: "strict_api_only", label: "Strict API only", kind: Toggle },
                SettingItem { key: "telemetry", label: "Telemetry", kind: Info },
            ]),
        ]
    }

    pub fn setting_value(&self, key: &str) -> String {
        let c = &self.cfg;
        let hex = |v: &str| if v.starts_with('#') { v.to_string() } else { String::new() };
        match key {
            "theme" => c.theme.clone(),
            "font" => c.font_style.clone(),
            "density" => c.density.clone(),
            "accent" => c.accent_color.clone(),
            "accent_hex" => hex(&c.accent_color),
            "border" => c.border_color.clone(),
            "border_hex" => hex(&c.border_color),
            "nicks" => c.nick_colors.clone(),
            "avatar_style" => c.avatar_style.clone(),
            "avatar_frame" => c.avatar_frame.clone(),
            "avatar_frame_hex" => hex(&c.avatar_frame),
            "avatar_pick" => if c.avatar_path.is_empty() { "none - using your Discord avatar / pixel art".into() } else { c.avatar_path.clone() },
            "avatar_upload" => if c.avatar_path.is_empty() { "choose an image first".into() } else { "PATCH /users/@me (may ask for a CAPTCHA)".into() },
            "images" => c.images.clone(),
            "gif_autoplay" => c.gif_autoplay.to_string(),
            "load_media" => c.load_media.to_string(),
            "default_encryption" => c.default_encryption.clone(),
            "default_xor_key" => if c.default_xor_key.is_empty() { String::new() } else { crypto::mask_key(&c.default_xor_key) },
            "bell" => c.bell.to_string(),
            "notify_level" => c.notify_level.clone(),
            "voice_status" => voice::audio_status(),
            "voice_input" => c.voice_input.clone(),
            "voice_output" => c.voice_output.clone(),
            "mic_test" => self.engine.testing().to_string(),
            "voice_volume" => c.voice_volume.to_string(),
            "voice_activation" => c.voice_activation.clone(),
            "voice_sensitivity" => c.voice_sensitivity.clone(),
            "api_base_url" => c.api_base_url.clone(),
            "auto_open_captcha_browser" => c.auto_open_captcha_browser.to_string(),
            "strict_api_only" => c.strict_api_only.to_string(),
            "telemetry" => "disabled permanently - no analytics, metrics or crash reports".into(),
            _ => String::new(),
        }
    }

    pub fn open_settings(&mut self) {
        self.open_settings_at(0);
    }
    pub fn open_settings_at(&mut self, tab: usize) {
        if tab == Self::TAB_VOICE {
            self.request_devices();
        }
        self.overlay = Overlay::Settings(Settings { tab, item: 0, editing: None });
    }

    /// Top-bar tab → screen.
    pub fn open_tab(&mut self, i: usize) {
        self.bar_sel = i.min(TABS.len() - 1);
        match self.bar_sel {
            0 => {
                self.overlay = Overlay::None;
                self.focus = Focus::Input;
            }
            1 => self.voice_menu(),
            2 => self.overlay = Overlay::Accounts(self.active_account_index()),
            3 => self.open_settings_at(0),
            4 => self.open_settings_at(Self::TAB_COLOURS),
            5 => self.open_settings_at(Self::TAB_AVATAR),
            _ => self.overlay = Overlay::Help,
        }
    }

    /// Which top-bar tab the current screen belongs to.
    pub fn active_tab(&self) -> usize {
        match &self.overlay {
            Overlay::Voice(_) => 1,
            Overlay::Accounts(_) => 2,
            Overlay::Settings(s) if s.tab == Self::TAB_COLOURS => 4,
            Overlay::Settings(s) if s.tab == Self::TAB_AVATAR => 5,
            Overlay::Settings(_) => 3,
            Overlay::Help => 6,
            _ => 0,
        }
    }

    fn set_colour(&mut self, field: &str, value: &str) -> Result<(), String> {
        let v = value.trim().to_ascii_lowercase();
        let v = if v.len() == 6 && v.chars().all(|c| c.is_ascii_hexdigit()) { format!("#{v}") } else { v };
        let special = matches!((field, v.as_str()), ("accent", "theme") | ("border", "theme") | ("border", "accent") | ("frame", "accent"));
        if !special && theme::parse_color(&v).is_none() {
            return Err(format!("{value:?} isn't a colour - use #RRGGBB or one of: {}", theme::ACCENT_NAMES.join(", ")));
        }
        match field {
            "accent" => {
                self.cfg.accent_color = v.clone();
                self.persist("colors", "accent", v.into());
            }
            "border" => {
                self.cfg.border_color = v.clone();
                self.persist("colors", "border", v.into());
            }
            _ => {
                self.cfg.avatar_frame = v.clone();
                self.persist("avatar", "frame", v.into());
            }
        }
        self.render_cache.borrow_mut().clear();
        Ok(())
    }

    pub fn pick_avatar(&mut self) {
        let dir = dirs::picture_dir().filter(|d| d.is_dir()).or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
        let entries = list_dir(&dir);
        self.overlay = Overlay::Files(FilePicker { purpose: PickFor::Avatar, dir, entries, sel: 0, path: LineEdit::default(), typing: false, error: String::new() });
    }

    pub fn set_avatar_path(&mut self, p: &Path) {
        let path = p.display().to_string();
        self.cfg.avatar_path = path.clone();
        self.media.clear_errors();
        self.gfx.borrow_mut().clear();
        self.persist("avatar", "path", path.into());
        self.notify("avatar set - shown in the top bar and on your profile card · Settings → Avatar → Upload sends it to Discord");
        self.overlay = Overlay::Settings(Settings { tab: Self::TAB_AVATAR, item: 1, editing: None });
    }

    fn run_button(&mut self, key: &str) -> Result<(), String> {
        match key {
            "colours_reset" => {
                self.set_colour("accent", "theme")?;
                self.set_colour("border", "theme")?;
                self.cfg.nick_colors = "rainbow".into();
                self.persist("colors", "nicks", "rainbow".into());
                self.notify("colours reset to the theme");
            }
            "avatar_pick" => self.pick_avatar(),
            "avatar_upload" => {
                if self.cfg.avatar_path.is_empty() {
                    return Err("choose an image first (the line above)".into());
                }
                match &self.net {
                    Some(n) => {
                        n.set_avatar(PathBuf::from(&self.cfg.avatar_path));
                        self.notify("uploading avatar...");
                    }
                    None => return Err("not connected".into()),
                }
            }
            "avatar_clear" => {
                self.cfg.avatar_path.clear();
                self.gfx.borrow_mut().clear();
                self.persist("avatar", "path", "".into());
                self.notify("local avatar image forgotten");
            }
            _ => {}
        }
        Ok(())
    }

    pub fn set_theme(&mut self, name: &str) {
        if !config::THEMES.contains(&name) {
            self.error(format!("unknown theme {name:?}; try black, blue or green"));
            return;
        }
        self.cfg.theme = name.into();
        self.persist("ui", "theme", name.into());
    }

    pub fn set_font(&mut self, name: &str) {
        let st = fonts::style(name);
        if st.name == "default" && !["default", ""].contains(&name) {
            self.error(format!("unknown font style {name:?}"));
            return;
        }
        self.cfg.font_style = st.name.into();
        self.render_cache.borrow_mut().clear();
        self.persist("fonts", "style", st.name.into());
        if st.name == "nerd-icons" {
            self.notify("font: Nerd Icons - your terminal needs a Nerd Font (/termfont)");
        }
    }

    /// Apply a setting immediately and save it. Returns an error message if refused.
    pub fn apply_setting(&mut self, key: &str, value: &str) -> Result<(), String> {
        let b = value == "true";
        match key {
            "accent" | "accent_hex" => self.set_colour("accent", if value.is_empty() { "theme" } else { value })?,
            "border" | "border_hex" => self.set_colour("border", if value.is_empty() { "theme" } else { value })?,
            "avatar_frame" | "avatar_frame_hex" => self.set_colour("frame", if value.is_empty() { "accent" } else { value })?,
            "nicks" => {
                self.cfg.nick_colors = value.into();
                self.render_cache.borrow_mut().clear();
                self.persist("colors", "nicks", value.into());
            }
            "avatar_style" => {
                self.cfg.avatar_style = value.into();
                self.persist("avatar", "style", value.into());
            }
            "mic_test" => {
                let input = self.cfg.voice_input.clone();
                self.engine.mic_test(b, &input)?;
                if b {
                    self.notify("speak - the level meter below should move");
                }
            }
            "voice_sensitivity" => {
                self.cfg.voice_sensitivity = value.into();
                self.engine.shared.set_threshold(voice::shared::threshold_for(value));
                self.persist("voice", "sensitivity", value.into());
            }
            "theme" => self.set_theme(value),
            "font" => self.set_font(value),
            "density" | "images" => {
                if key == "density" { self.cfg.density = value.into() } else { self.cfg.images = value.into() }
                self.render_cache.borrow_mut().clear();
                self.gfx.borrow_mut().clear();
                self.persist("ui", key, value.into());
            }
            "gif_autoplay" => {
                self.cfg.gif_autoplay = b;
                self.persist("chat", "gif_autoplay", b.into());
            }
            "load_media" => {
                self.cfg.load_media = b;
                self.media.clear_errors();
                self.persist("media", "load", b.into());
            }
            "default_xor_key" => {
                self.cfg.default_xor_key = value.into();
                self.persist("chat", "default_xor_key", value.into());
                if self.cfg.default_encryption == "xor" {
                    self.cipher.arm("xor", Some(value.into()), None);
                }
            }
            "default_encryption" => {
                if value == "xor" && self.cfg.default_xor_key.is_empty() {
                    return Err("set the XOR key first (the field below), then choose XOR".into());
                }
                self.cfg.default_encryption = value.into();
                if value == "off" {
                    self.cipher.disarm();
                } else {
                    let key = (value == "xor").then(|| self.cfg.default_xor_key.clone());
                    self.cipher.arm(value, key, None);
                }
                self.persist("chat", "default_encryption", value.into());
            }
            "bell" => {
                self.cfg.bell = b;
                self.persist("notify", "bell", b.into());
            }
            "notify_level" => {
                self.cfg.notify_level = value.into();
                self.persist("notify", "level", value.into());
            }
            "voice_input" | "voice_output" | "voice_activation" => {
                let field = key.trim_start_matches("voice_");
                match key {
                    "voice_input" => {
                        self.cfg.voice_input = value.into();
                        if self.engine.testing() {
                            let _ = self.engine.mic_test(true, value);
                        }
                    }
                    "voice_output" => self.cfg.voice_output = value.into(),
                    _ => {
                        self.cfg.voice_activation = value.into();
                        if let Some(v) = self.voice.as_mut() {
                            v.ptt = value == "ptt";
                        }
                        self.engine.shared.ptt.store(value == "ptt", std::sync::atomic::Ordering::Relaxed);
                    }
                }
                self.persist("voice", field, value.into());
            }
            "voice_volume" => {
                let v: u16 = value.parse().map_err(|_| "bad volume".to_string())?;
                self.cfg.voice_volume = v;
                self.engine.shared.set_volume(v);
                self.persist("voice", "volume", (v as i64).into());
            }
            "api_base_url" => {
                let mut trial = self.cfg.clone();
                trial.api_base_url = value.trim().trim_end_matches('/').into();
                trial.validate().map_err(|e| e.to_string())?;
                self.cfg.api_base_url = trial.api_base_url.clone();
                self.cfg.discovered_gateway.clear();
                self.persist("api", "base_url", trial.api_base_url.into());
                self.notify("API_BASE_URL saved - used from the next (re)connect · /reconnect");
            }
            "auto_open_captcha_browser" => {
                self.cfg.auto_open_captcha_browser = b;
                self.persist("captcha", "auto_open_browser", b.into());
            }
            "strict_api_only" => {
                self.cfg.strict_api_only = b;
                self.persist("privacy", "strict_api_only", b.into());
            }
            _ => return Err(format!("{key} can't be changed")),
        }
        Ok(())
    }

    pub fn active_account_index(&self) -> usize {
        let me = self.st.me_id();
        self.accounts.accounts.iter().position(|a| a.user_id == me).unwrap_or(0)
    }

    // ------------------------------------------------------------------ keys
    pub fn on_paste(&mut self, text: &str) {
        match &mut self.overlay {
            Overlay::Captcha(c) => c.token.insert_str(text.trim()),
            Overlay::Prompt(p) => p.input.insert_str(text),
            Overlay::Gifs(g) => {
                g.query.insert_str(text);
                g.dirty_at = Some(Instant::now());
            }
            Overlay::Files(f) => {
                f.typing = true;
                f.path.insert_str(text.trim());
            }
            Overlay::Settings(Settings { editing: Some(e), .. }) => e.insert_str(text),
            _ => {
                if let Some(l) = self.login.as_mut() {
                    match l.field {
                        1 => l.token.insert_str(text.trim()),
                        2 => l.login.insert_str(text.trim()),
                        3 => l.password.insert_str(text),
                        4 => l.mfa.insert_str(text.trim()),
                        _ => {}
                    }
                    return;
                }
                self.focus = Focus::Input;
                self.input.insert_str(text);
            }
        }
    }

    /// Every key event, including releases (when the terminal reports them).
    pub fn on_key_event(&mut self, k: KeyEvent) {
        let ptt_key = (k.code == KeyCode::Char('t') && self.focus != Focus::Input && matches!(self.overlay, Overlay::None | Overlay::Voice(_)))
            || (k.code == KeyCode::Char(' ') && k.modifiers.contains(KeyModifiers::CONTROL));
        match k.kind {
            KeyEventKind::Release => {
                if ptt_key {
                    self.ptt(false);
                }
            }
            KeyEventKind::Repeat if ptt_key => self.ptt(true),
            _ => self.on_key(k),
        }
    }

    pub fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            self.quit = true;
            return;
        }
        if ctrl && k.code == KeyCode::Char(' ') && self.login.is_none() {
            return self.ptt(true);
        }
        // Alt+1...7 opens a top-bar tab from anywhere (except the CAPTCHA dialog / login)
        if alt
            && let KeyCode::Char(c @ '1'..='7') = k.code
            && self.login.is_none() && !matches!(self.overlay, Overlay::Captcha(_)) {
                return self.open_tab(c as usize - '1' as usize);
            }
        if !matches!(self.overlay, Overlay::None) {
            self.overlay_key(k);
            return;
        }
        if self.login.is_some() {
            self.login_key(k);
            return;
        }
        match k.code {
            KeyCode::F(1) => return self.overlay = Overlay::Help,
            KeyCode::F(2) => return self.set_theme(theme::next_theme(&self.cfg.theme)),
            KeyCode::F(10) => return self.set_font(fonts::next_style(&self.cfg.font_style)),
            KeyCode::F(5) => return self.open_files(),
            KeyCode::F(6) => return self.open_gifs(),
            KeyCode::F(7) => return self.open_settings(),
            KeyCode::F(12) => return self.overlay = Overlay::Accounts(self.active_account_index()),
            KeyCode::Tab => {
                self.focus = match self.focus { Focus::Bar => Focus::Guilds, Focus::Guilds => Focus::Channels, Focus::Channels => Focus::Messages, Focus::Messages => Focus::Input, Focus::Input => Focus::Bar };
                return;
            }
            KeyCode::BackTab => {
                self.focus = match self.focus { Focus::Bar => Focus::Input, Focus::Guilds => Focus::Bar, Focus::Channels => Focus::Guilds, Focus::Messages => Focus::Channels, Focus::Input => Focus::Messages };
                return;
            }
            _ => {}
        }
        if self.focus == Focus::Bar {
            match k.code {
                KeyCode::Left => self.bar_sel = (self.bar_sel + TABS.len() - 1) % TABS.len(),
                KeyCode::Right => self.bar_sel = (self.bar_sel + 1) % TABS.len(),
                KeyCode::Enter | KeyCode::Char(' ') => self.open_tab(self.bar_sel),
                KeyCode::Down | KeyCode::Esc => self.focus = Focus::Guilds,
                KeyCode::Char(c @ '1'..='7') => self.open_tab(c as usize - '1' as usize),
                _ => {}
            }
            return;
        }
        if ctrl && k.code == KeyCode::Char('u') && self.focus != Focus::Input {
            self.show_members = !self.show_members;
            return;
        }
        if self.focus == Focus::Input {
            self.input_key(k);
            return;
        }
        // single-letter shortcuts (not while typing)
        if let KeyCode::Char(c) = k.code
            && !ctrl {
                let handled = match (self.focus, c) {
                    (Focus::Messages, 'r') => self.selected_message().map(|m| self.act(Action::Msg("reply", m.id))).is_some(),
                    (Focus::Messages, 'e') => self.selected_message().map(|m| self.start_edit(m)).is_some(),
                    (Focus::Messages, 'o') => self.selected_message().map(|m| self.open_media(&m, 0)).is_some(),
                    (Focus::Messages, 'c') => self.selected_message().map(|m| self.act(Action::Msg("copy", m.id))).is_some(),
                    (Focus::Messages, 'b') => self.selected_message().map(|m| self.toggle_bookmark(&m)).is_some(),
                    (Focus::Channels, 'r') => {
                        if let Some(c) = self.chan_list.get(self.chan_sel).cloned() {
                            self.st.unread.remove(&c.id);
                            self.st.mentions.remove(&c.id);
                            if let (Some(last), Some(n)) = (c.last_message_id.clone(), &self.net) {
                                self.st.read_state.insert(c.id.clone(), last.clone());
                                n.background(Background::Ack(c.id.clone(), last));
                            }
                            self.notify(format!("marked {} as read", c.label()));
                            self.refresh_channels();
                        }
                        true
                    }
                    _ => false,
                };
                if handled {
                    return;
                }
                match c {
                    '1'..='7' => return self.open_tab(c as usize - '1' as usize),
                    't' => return self.ptt(true),
                    'c' if self.focus != Focus::Messages => return self.open_tab(4),
                    's' => return self.open_settings(),
                    'a' => return self.overlay = Overlay::Accounts(self.active_account_index()),
                    'v' => return self.voice_menu(),
                    'f' => {
                        self.input.set("/find ");
                        self.focus = Focus::Input;
                        return;
                    }
                    '?' => return self.overlay = Overlay::Help,
                    'g' => return self.open_gifs(),
                    'u' => return self.open_files(),
                    'i' => return self.focus = Focus::Input,
                    '/' => {
                        self.input.set("/");
                        self.focus = Focus::Input;
                        return;
                    }
                    'm' => return self.voice_action("mute"),
                    'd' => return self.voice_action("deaf"),
                    'p' => return self.voice_action("ptt"),
                    'l' => return self.voice_action("leave"),
                    _ => {}
                }
            }
        match self.focus {
            Focus::Guilds => {
                let ids = self.guild_ids();
                match k.code {
                    KeyCode::Up => self.guild_sel = self.guild_sel.saturating_sub(1),
                    KeyCode::Down => self.guild_sel = (self.guild_sel + 1).min(ids.len().saturating_sub(1)),
                    KeyCode::Enter | KeyCode::Right => {
                        if let Some(g) = ids.get(self.guild_sel).cloned() {
                            self.select_guild(&g, true);
                            self.focus = Focus::Channels;
                        }
                    }
                    _ => {}
                }
            }
            Focus::Channels => match k.code {
                KeyCode::Up => {
                    let mut i = self.chan_sel;
                    while i > 0 {
                        i -= 1;
                        if !self.chan_list[i].is_category() {
                            self.chan_sel = i;
                            break;
                        }
                    }
                }
                KeyCode::Down => {
                    let mut i = self.chan_sel;
                    while i + 1 < self.chan_list.len() {
                        i += 1;
                        if !self.chan_list[i].is_category() {
                            self.chan_sel = i;
                            break;
                        }
                    }
                }
                KeyCode::Enter | KeyCode::Right => {
                    if let Some(c) = self.chan_list.get(self.chan_sel).cloned() {
                        let text = c.is_text();
                        self.open_channel(&c);
                        if text {
                            self.focus = Focus::Input;
                        }
                    }
                }
                KeyCode::Left => self.focus = Focus::Guilds,
                _ => {}
            },
            Focus::Messages => {
                let len = self.messages().len();
                match k.code {
                    KeyCode::Up => match self.msg_sel {
                        Some(0) => self.load_older(),
                        Some(i) => self.msg_sel = Some(i - 1),
                        None if len > 0 => self.msg_sel = Some(len.saturating_sub(2)),
                        None => self.load_older(),
                    },
                    KeyCode::Down => match self.msg_sel {
                        Some(i) if i + 1 >= len => self.msg_sel = None,
                        Some(i) => self.msg_sel = Some(i + 1),
                        None => {}
                    },
                    KeyCode::PageUp => self.msg_sel = Some(self.msg_sel.unwrap_or(len.saturating_sub(1)).saturating_sub(10)),
                    KeyCode::PageDown => {
                        self.msg_sel = self.msg_sel.map(|i| i + 10).filter(|i| *i < len);
                    }
                    KeyCode::Home => self.load_older(),
                    KeyCode::End => self.msg_sel = None,
                    KeyCode::Enter => {
                        if let Some(m) = self.selected_message() {
                            self.message_menu(m);
                        }
                    }
                    KeyCode::Delete => {
                        if let Some(m) = self.selected_message() {
                            self.confirm_delete(m);
                        }
                    }
                    KeyCode::Esc => self.focus = Focus::Input,
                    _ => {}
                }
            }
            Focus::Input | Focus::Bar => {}
        }
    }

    // ------------------------------------------------------------------ mouse
    /// What's under (x, y) in the last frame; the topmost region wins.
    pub fn hit_at(&self, x: u16, y: u16) -> Option<Hit> {
        let inside = |r: &Rect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
        self.hits.borrow().iter().rev().find(|(r, _)| inside(r)).map(|(_, h)| h.clone())
    }

    fn pane_at(&self, x: u16, y: u16) -> Option<Pane> {
        let inside = |r: &Rect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
        self.hits.borrow().iter().rev().find_map(|(r, h)| match h {
            Hit::Pane(p) if inside(r) => Some(*p),
            _ => None,
        })
    }

    pub fn on_mouse(&mut self, m: MouseEvent) {
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                if !matches!(self.overlay, Overlay::None) {
                    return self.overlay_scroll(up);
                }
                match self.pane_at(m.column, m.row) {
                    Some(Pane::Guilds) => {
                        let n = self.guild_ids().len();
                        self.guild_sel = if up { self.guild_sel.saturating_sub(1) } else { (self.guild_sel + 1).min(n.saturating_sub(1)) };
                        self.focus = Focus::Guilds;
                    }
                    Some(Pane::Channels) => {
                        self.focus = Focus::Channels;
                        self.on_key(KeyEvent::from(if up { KeyCode::Up } else { KeyCode::Down }));
                    }
                    Some(Pane::Members) => {
                        self.members_scroll = if up { self.members_scroll.saturating_sub(3) } else { self.members_scroll + 3 };
                    }
                    _ => self.scroll_chat(up, 3),
                }
            }
            MouseEventKind::Down(btn) => {
                let Some(hit) = self.hit_at(m.column, m.row) else { return };
                if btn == MouseButton::Right {
                    if let Hit::Message(i) | Hit::Media(i, _) = hit
                        && let Some(msg) = self.messages().get(i).cloned() {
                            self.msg_sel = Some(i);
                            self.focus = Focus::Messages;
                            self.message_menu(msg);
                        }
                    return;
                }
                if btn == MouseButton::Left {
                    self.click(hit);
                }
            }
            _ => {}
        }
    }

    pub fn scroll_chat(&mut self, up: bool, n: usize) {
        let len = self.messages().len();
        if len == 0 {
            return;
        }
        self.focus = Focus::Messages;
        match (up, self.msg_sel) {
            (true, Some(0)) => self.load_older(),
            (true, Some(i)) => self.msg_sel = Some(i.saturating_sub(n)),
            (true, None) => self.msg_sel = Some(len.saturating_sub(1 + n)),
            (false, Some(i)) if i + n >= len => self.msg_sel = None,
            (false, Some(i)) => self.msg_sel = Some(i + n),
            (false, None) => {}
        }
    }

    fn overlay_scroll(&mut self, up: bool) {
        let key = KeyEvent::from(if up { KeyCode::Up } else { KeyCode::Down });
        match &mut self.overlay {
            Overlay::Viewer(v) => {
                v.zoom = if up { (v.zoom * 1.25).min(8.0) } else { (v.zoom / 1.25).max(1.0) };
                if v.zoom <= 1.0 {
                    v.pan = (0.0, 0.0);
                }
            }
            Overlay::Help => self.help_scroll = if up { self.help_scroll.saturating_sub(3) } else { (self.help_scroll + 3).min(60) },
            Overlay::Captcha(_) | Overlay::Prompt(_) | Overlay::None => {}
            Overlay::Settings(s) if s.editing.is_some() => {}
            _ => self.overlay_key(key),
        }
    }

    /// A left click on something.
    pub fn click(&mut self, hit: Hit) {
        match hit {
            Hit::Tab(i) => self.open_tab(i),
            Hit::AccountChip => self.open_tab(2),
            Hit::Backdrop => {
                if !matches!(self.overlay, Overlay::Captcha(_)) {
                    self.overlay = Overlay::None;
                }
            }
            Hit::Pane(Pane::Overlay) | Hit::Pane(_) => {}
            Hit::Guild(i) => {
                if let Some(g) = self.guild_ids().get(i).cloned() {
                    self.guild_sel = i;
                    self.select_guild(&g, true);
                    self.focus = Focus::Channels;
                }
            }
            Hit::Channel(i) => {
                if let Some(c) = self.chan_list.get(i).cloned() {
                    self.chan_sel = i;
                    self.focus = Focus::Channels;
                    let text = c.is_text();
                    self.open_channel(&c);
                    if text {
                        self.focus = Focus::Input;
                    }
                }
            }
            Hit::Message(i) => {
                if self.msg_sel == Some(i) && self.focus == Focus::Messages {
                    if let Some(m) = self.messages().get(i).cloned() {
                        self.message_menu(m);
                    }
                } else {
                    self.msg_sel = Some(i);
                    self.focus = Focus::Messages;
                }
            }
            Hit::Media(i, k) => {
                if let Some(m) = self.messages().get(i).cloned() {
                    self.msg_sel = Some(i);
                    self.open_media(&m, k);
                }
            }
            Hit::Member(id) => self.member_menu(&id),
            Hit::Input => self.focus = Focus::Input,
            Hit::Key(code) => self.on_key(KeyEvent::from(code)),
            Hit::VoiceBtn(a) => self.voice_action(a),
            Hit::Row(i) => self.click_row(i),
            Hit::SettingsTab(t) => {
                if let Overlay::Settings(s) = &mut self.overlay {
                    s.tab = t;
                    s.item = 0;
                    s.editing = None;
                }
                if t == Self::TAB_VOICE {
                    self.request_devices();
                }
            }
            Hit::SettingItem(i) => {
                let tab = match &mut self.overlay {
                    Overlay::Settings(s) => {
                        s.item = i;
                        s.editing = None;
                        s.tab
                    }
                    _ => return,
                };
                let tabs = Self::settings_tabs();
                let Some(it) = tabs.get(tab).and_then(|t| t.1.get(i)) else { return };
                if matches!(it.kind, SettingKind::Toggle | SettingKind::Button | SettingKind::Text) {
                    self.overlay_key(KeyEvent::from(KeyCode::Enter));
                }
            }
            Hit::SettingOpt(i, k) => {
                let tab = match &mut self.overlay {
                    Overlay::Settings(s) => {
                        s.item = i;
                        s.editing = None;
                        s.tab
                    }
                    _ => return,
                };
                let tabs = Self::settings_tabs();
                let Some(it) = tabs.get(tab).and_then(|t| t.1.get(i)) else { return };
                let opts = it.kind.options(self.audio_devices.as_ref());
                if let Some((_, v)) = opts.get(k)
                    && let Err(e) = self.apply_setting(it.key, v) {
                        self.error(e);
                    }
            }
        }
    }

    /// Click on row `i` of the open dialog: select it; a second click (or a menu) activates it.
    fn click_row(&mut self, i: usize) {
        let enter = KeyEvent::from(KeyCode::Enter);
        match &mut self.overlay {
            Overlay::Menu(m) => {
                m.sel = i.min(m.items.len().saturating_sub(1));
                self.overlay_key(enter);
            }
            Overlay::Accounts(sel) => {
                if *sel == i {
                    self.overlay_key(enter);
                } else {
                    *sel = i;
                }
            }
            Overlay::Voice(sel) => {
                *sel = i;
                self.overlay_key(enter);
            }
            Overlay::Files(f) => {
                if f.sel == i {
                    self.overlay_key(enter);
                } else {
                    f.sel = i;
                }
            }
            Overlay::Gifs(g) => {
                if g.sel == i {
                    self.overlay_key(enter);
                } else {
                    g.sel = i;
                }
            }
            _ => {}
        }
    }

    /// Clicked a member: profile card with actions.
    pub fn member_menu(&mut self, user_id: &str) {
        let me = self.st.me_id();
        let name = self.st.users.get(user_id).map(|u| format!("{} ({})", u.display(), u.handle())).unwrap_or_else(|| user_id.to_string());
        let mut items: Vec<(String, Action)> = vec![];
        if user_id != me {
            items.push(("» Send a direct message".into(), Action::OpenDm(user_id.to_string())));
            items.push(("@ Mention in the message box".into(), Action::Mention(user_id.to_string())));
        }
        items.push(("» Copy user ID".into(), Action::CopyText(user_id.to_string())));
        let status = self.st.status_of(user_id);
        self.overlay = Overlay::Menu(Menu { title: format!("{name} · {status}"), items, sel: 0 });
    }

    fn input_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Enter => self.submit(),
            KeyCode::Esc => {
                if self.editing.take().is_some() {
                    self.input.clear();
                } else if self.reply_to.take().is_none() {
                    self.focus = Focus::Messages;
                }
            }
            KeyCode::Up => self.input.history_prev(),
            KeyCode::Down => self.input.history_next(),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Backspace => self.input.backspace(),
            KeyCode::Delete => self.input.delete(),
            KeyCode::Char('w') if ctrl => self.input.delete_word(),
            KeyCode::Char('u') if ctrl => self.input.clear(),
            KeyCode::Char(c) if !ctrl => {
                self.input.insert(c);
                let typing_due = self.last_typing.is_none_or(|t| t.elapsed() > Duration::from_secs(8));
                if typing_due && !self.input.text.starts_with('/') && self.editing.is_none()
                    && let (Some(n), Some(ch)) = (&self.net, self.active_channel.clone()) {
                        n.background(Background::Typing(ch));
                        self.last_typing = Some(Instant::now());
                    }
            }
            _ => {}
        }
    }

    fn login_key(&mut self, k: KeyEvent) {
        let Some(l) = self.login.as_mut() else { return };
        let saved = self.accounts.accounts.len();
        let max_field = if l.ticket.is_some() { 4 } else { 3 };
        match k.code {
            KeyCode::Tab | KeyCode::Down if !(l.field == 0 && k.code == KeyCode::Down && l.saved + 1 < saved) => {
                l.field = if l.field >= max_field { if saved > 0 { 0 } else { 1 } } else { l.field + 1 };
            }
            KeyCode::BackTab | KeyCode::Up if !(l.field == 0 && k.code == KeyCode::Up && l.saved > 0) => {
                l.field = if l.field <= 1 { if saved > 0 && l.field == 1 { 0 } else { max_field } } else { l.field - 1 };
            }
            KeyCode::Down => l.saved += 1,
            KeyCode::Up => l.saved = l.saved.saturating_sub(1),
            KeyCode::F(2) => self.cfg.theme = theme::next_theme(&self.cfg.theme).into(),
            KeyCode::Enter => {
                if l.busy {
                    return;
                }
                match l.field {
                    0 => {
                        if let Some(acc) = self.accounts.accounts.get(l.saved).cloned() {
                            l.busy = true;
                            l.status = format!("checking {} ...", acc.handle());
                            l.error = false;
                            if let Some(a) = &self.auth {
                                a.token(&acc.token);
                            }
                        }
                    }
                    1 => {
                        l.busy = true;
                        l.status = "checking the token with /users/@me ...".into();
                        l.error = false;
                        let t = l.token.text.clone();
                        if let Some(a) = &self.auth {
                            a.token(&t);
                        }
                    }
                    2 => l.field = 3,
                    3 => {
                        if l.login.text.trim().is_empty() || l.password.text.is_empty() {
                            l.status = "enter your email/phone and password".into();
                            l.error = true;
                            return;
                        }
                        l.busy = true;
                        l.status = "logging in ...".into();
                        l.error = false;
                        let (lg, pw) = (l.login.text.trim().to_string(), l.password.text.clone());
                        if let Some(a) = &self.auth {
                            a.password(lg, pw);
                        }
                    }
                    _ => {
                        if let Some(t) = l.ticket.clone() {
                            l.busy = true;
                            let code = l.mfa.take();
                            if let Some(a) = &self.auth {
                                a.mfa(t, code);
                            }
                        }
                    }
                }
            }
            code => {
                let field = match l.field {
                    1 => &mut l.token,
                    2 => &mut l.login,
                    3 => &mut l.password,
                    4 => &mut l.mfa,
                    _ => return,
                };
                edit_field(field, code, k.modifiers);
            }
        }
        if let Some(l) = self.login.as_mut() {
            l.saved = l.saved.min(saved.saturating_sub(1));
        }
    }

    pub fn open_files(&mut self) {
        if self.active_channel.is_none() {
            self.error("open a channel first");
            return;
        }
        let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut f = FilePicker { purpose: PickFor::Send, dir: dir.clone(), entries: vec![], sel: 0, path: LineEdit::default(), typing: false, error: String::new() };
        f.entries = list_dir(&dir);
        self.overlay = Overlay::Files(f);
    }

    pub fn open_gifs(&mut self) {
        if self.active_channel.is_none() {
            self.error("open a channel first");
            return;
        }
        self.overlay = Overlay::Gifs(GifPicker { query: LineEdit::default(), results: vec![], sel: 0, status: "searching...".into(), dirty_at: Some(Instant::now() - Duration::from_secs(1)) });
    }

    /// Next (or previous, `dir` = -1) value of a toggle / choice-like setting.
    pub fn next_setting_value(&self, it: &SettingItem, dir: isize) -> Option<String> {
        let cur = self.setting_value(it.key);
        match &it.kind {
            SettingKind::Toggle => Some((cur != "true").to_string()),
            SettingKind::Choice(_) | SettingKind::Colour(_) | SettingKind::Device(_) => {
                let opts = it.kind.options(self.audio_devices.as_ref());
                if opts.is_empty() {
                    return None;
                }
                let n = opts.len() as isize;
                let i = opts.iter().position(|(_, v)| *v == cur).map(|i| (i as isize + dir).rem_euclid(n)).unwrap_or(0);
                Some(opts[i as usize].1.clone())
            }
            _ => None,
        }
    }

    fn overlay_key(&mut self, k: KeyEvent) {
        let esc = k.code == KeyCode::Esc;
        let overlay = std::mem::replace(&mut self.overlay, Overlay::None);
        match overlay {
            Overlay::None => {}
            Overlay::Help => {
                match k.code {
                    KeyCode::Up => self.help_scroll = self.help_scroll.saturating_sub(1),
                    KeyCode::Down => self.help_scroll = (self.help_scroll + 1).min(60),
                    KeyCode::PageUp => self.help_scroll = self.help_scroll.saturating_sub(10),
                    KeyCode::PageDown => self.help_scroll = (self.help_scroll + 10).min(60),
                    _ => {}
                }
                if !(esc || matches!(k.code, KeyCode::F(1) | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter)) {
                    self.overlay = Overlay::Help;
                } else {
                    self.help_scroll = 0;
                }
            }
            Overlay::Menu(mut m) => match k.code {
                KeyCode::Esc => {}
                KeyCode::Up => {
                    m.sel = m.sel.saturating_sub(1);
                    self.overlay = Overlay::Menu(m);
                }
                KeyCode::Down => {
                    m.sel = (m.sel + 1).min(m.items.len().saturating_sub(1));
                    self.overlay = Overlay::Menu(m);
                }
                KeyCode::Enter => {
                    if let Some((_, a)) = m.items.get(m.sel).cloned() {
                        self.act(a);
                    }
                }
                _ => self.overlay = Overlay::Menu(m),
            },
            Overlay::Accounts(mut sel) => {
                let n = self.accounts.accounts.len();
                match k.code {
                    KeyCode::Esc => {}
                    KeyCode::Up => {
                        sel = sel.saturating_sub(1);
                        self.overlay = Overlay::Accounts(sel);
                    }
                    KeyCode::Down => {
                        sel = (sel + 1).min(n.saturating_sub(1));
                        self.overlay = Overlay::Accounts(sel);
                    }
                    KeyCode::Enter => match self.accounts.accounts.get(sel).cloned() {
                        Some(a) if a.user_id == self.st.me_id() => {
                            self.notify("already using this account");
                            self.overlay = Overlay::Accounts(sel);
                        }
                        Some(a) => self.act(Action::SwitchAccount(a.user_id)),
                        None => self.act(Action::AddAccount),
                    },
                    KeyCode::Char('n') | KeyCode::Char('N') => self.act(Action::AddAccount),
                    KeyCode::Delete | KeyCode::Char('x') => {
                        if let Some(a) = self.accounts.accounts.get(sel).cloned() {
                            self.act(Action::RemoveAccount(a.user_id));
                        }
                    }
                    KeyCode::Char(c @ ('o' | 'i' | 'd' | 'v')) => {
                        let s = match c { 'o' => "online", 'i' => "idle", 'd' => "dnd", _ => "invisible" };
                        self.set_presence(s);
                        self.overlay = Overlay::Accounts(sel);
                    }
                    KeyCode::Char('l') => self.act(Action::Logout),
                    _ => self.overlay = Overlay::Accounts(sel),
                }
            }
            Overlay::Settings(mut s) => {
                let tabs = Self::settings_tabs();
                if let Some(mut e) = s.editing.take() {
                    match k.code {
                        KeyCode::Esc => {}
                        KeyCode::Enter => {
                            let key = tabs[s.tab].1[s.item].key;
                            if let Err(msg) = self.apply_setting(key, e.text.trim()) {
                                self.error(msg);
                            }
                        }
                        code => {
                            edit_field(&mut e, code, k.modifiers);
                            s.editing = Some(e);
                        }
                    }
                    self.overlay = Overlay::Settings(s);
                    return;
                }
                let items = &tabs[s.tab].1;
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Left => {
                        s.tab = (s.tab + tabs.len() - 1) % tabs.len();
                        s.item = 0;
                    }
                    KeyCode::Right | KeyCode::Tab => {
                        s.tab = (s.tab + 1) % tabs.len();
                        s.item = 0;
                    }
                    KeyCode::Up => s.item = s.item.saturating_sub(1),
                    KeyCode::Down => s.item = (s.item + 1).min(items.len() - 1),
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        let it = &items[s.item];
                        if it.kind == SettingKind::Button {
                            let key = it.key;
                            self.overlay = Overlay::Settings(s);
                            if let Err(e) = self.run_button(key) {
                                self.error(e);
                            }
                            return;
                        }
                        let next = self.next_setting_value(it, 1);
                        if it.kind == SettingKind::Text {
                            let cur = self.setting_value(it.key);
                            let start = if it.key == "default_xor_key" { String::new() } else { cur };
                            s.editing = Some(LineEdit::new(&start));
                        }
                        if let Some(v) = next
                            && let Err(e) = self.apply_setting(it.key, &v) {
                                self.error(e);
                            }
                    }
                    KeyCode::Backspace => {
                        let it = &items[s.item];
                        if let Some(v) = self.next_setting_value(it, -1)
                            && let Err(e) = self.apply_setting(it.key, &v) {
                                self.error(e);
                            }
                    }
                    _ => {}
                }
                if s.tab == Self::TAB_VOICE {
                    self.request_devices();
                }
                self.overlay = Overlay::Settings(s);
            }
            Overlay::Captcha(c) => {
                self.overlay = Overlay::Captcha(c);
                match k.code {
                    KeyCode::Esc => self.finish_captcha(None),
                    KeyCode::Enter => {
                        let t = if let Overlay::Captcha(c) = &self.overlay { c.token.text.clone() } else { String::new() };
                        if t.trim().is_empty() {
                            if let Overlay::Captcha(c) = &mut self.overlay {
                                c.status = "paste the solved token first (or wait for the browser page to send it)".into();
                            }
                        } else {
                            self.finish_captcha(Some(t));
                        }
                    }
                    KeyCode::F(3) => {
                        if let Overlay::Captcha(c) = &self.overlay {
                            let url = c.url.clone();
                            let ok = captcha::open_in_browser(&url, &self.env);
                            if let Overlay::Captcha(c) = &mut self.overlay {
                                c.status = if ok { "Opened in your browser.".into() } else { "No graphical browser here - open the link elsewhere.".into() };
                            }
                        }
                    }
                    KeyCode::F(4) => {
                        if let Overlay::Captcha(c) = &self.overlay {
                            let url = c.url.clone();
                            let tool = captcha::copy_text(&url, &self.env);
                            if let Overlay::Captcha(c) = &mut self.overlay {
                                c.status = format!("link copied ({})", tool.unwrap_or("no clipboard tool - copy it from the screen"));
                            }
                        }
                    }
                    code => {
                        if let Overlay::Captcha(c2) = &mut self.overlay {
                            edit_field(&mut c2.token, code, k.modifiers);
                        }
                    }
                }
            }
            Overlay::Viewer(mut v) => match k.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Char(' ') => {
                    v.playing = !v.playing;
                    self.overlay = Overlay::Viewer(v);
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down if v.zoom > 1.0 => {
                    let step = 0.25;
                    match k.code {
                        KeyCode::Left => v.pan.0 = (v.pan.0 - step).max(-1.0),
                        KeyCode::Right => v.pan.0 = (v.pan.0 + step).min(1.0),
                        KeyCode::Up => v.pan.1 = (v.pan.1 - step).max(-1.0),
                        _ => v.pan.1 = (v.pan.1 + step).min(1.0),
                    }
                    self.overlay = Overlay::Viewer(v);
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Char(',') | KeyCode::Char('.') => {
                    let n = v.decoded.frames.len();
                    v.playing = false;
                    v.frame = if matches!(k.code, KeyCode::Left | KeyCode::Char(',')) { (v.frame + n - 1) % n } else { (v.frame + 1) % n };
                    self.overlay = Overlay::Viewer(v);
                }
                KeyCode::Char('+') | KeyCode::Char('=') | KeyCode::Char('-') | KeyCode::Char('0') => {
                    v.zoom = match k.code {
                        KeyCode::Char('-') => (v.zoom / 1.5).max(1.0),
                        KeyCode::Char('0') => 1.0,
                        _ => (v.zoom * 1.5).min(8.0),
                    };
                    if v.zoom <= 1.0 {
                        v.pan = (0.0, 0.0);
                    }
                    self.overlay = Overlay::Viewer(v);
                }
                KeyCode::Char('h') => {
                    match media::detect_graphics(&self.env) {
                        Some(p) => self.hq_request = Some((p.to_string(), 0, 0)),
                        None => self.notify("this terminal has no graphics protocol (Kitty/iTerm2/Sixel) - half-blocks are the best it can do"),
                    }
                    self.overlay = Overlay::Viewer(v);
                }
                KeyCode::Char('o') => {
                    let local = self.media.local_file(&v.media.fetch_url);
                    let target = local.as_ref().map(|p| p.display().to_string());
                    let opened = match &target {
                        Some(p) if captcha::has_display(&self.env, std::env::consts::OS) => captcha::browser_command(p, std::env::consts::OS)
                            .and_then(|cmd| std::process::Command::new(&cmd[0]).args(&cmd[1..]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().ok())
                            .is_some(),
                        _ => false,
                    } || captcha::open_in_browser(&v.media.url, &self.env);
                    if !opened {
                        let tool = captcha::copy_text(&v.media.url, &self.env);
                        self.notify(format!("no graphical session - link {}: {}", if tool.is_some() { "copied" } else { "" }, v.media.url));
                    }
                    self.overlay = Overlay::Viewer(v);
                }
                _ => self.overlay = Overlay::Viewer(v),
            },
            Overlay::Files(mut f) => {
                if f.typing {
                    match k.code {
                        KeyCode::Esc => f.typing = false,
                        KeyCode::Enter => {
                            let p = expand_home(f.path.text.trim().trim_matches(|c| c == '\'' || c == '"'));
                            if p.is_dir() {
                                f.dir = p.clone();
                                f.entries = list_dir(&p);
                                f.sel = 0;
                                f.typing = false;
                            } else if media::is_image_path(&p) && p.is_file() {
                                if f.purpose == PickFor::Avatar {
                                    self.set_avatar_path(&p);
                                } else {
                                    self.send_files(vec![p]);
                                }
                                return;
                            } else {
                                f.error = format!("not an image (PNG/JPG/GIF/WebP): {}", p.display());
                            }
                        }
                        code => edit_field(&mut f.path, code, k.modifiers),
                    }
                    self.overlay = Overlay::Files(f);
                    return;
                }
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Up => f.sel = f.sel.saturating_sub(1),
                    KeyCode::Down => f.sel = (f.sel + 1).min(f.entries.len().saturating_sub(1)),
                    KeyCode::Left | KeyCode::Backspace => {
                        if let Some(p) = f.dir.parent().map(Path::to_path_buf) {
                            f.dir = p;
                            f.entries = list_dir(&f.dir);
                            f.sel = 0;
                        }
                    }
                    KeyCode::Char('/') | KeyCode::Char('p') => {
                        f.typing = true;
                        f.path.set(&format!("{}/", f.dir.display()));
                    }
                    KeyCode::Enter | KeyCode::Right => {
                        if let Some((name, is_dir)) = f.entries.get(f.sel).cloned() {
                            let p = f.dir.join(&name);
                            if is_dir {
                                f.dir = p;
                                f.entries = list_dir(&f.dir);
                                f.sel = 0;
                            } else {
                                if f.purpose == PickFor::Avatar {
                                    self.set_avatar_path(&p);
                                } else {
                                    self.send_files(vec![p]);
                                }
                                return;
                            }
                        }
                    }
                    _ => {}
                }
                self.overlay = Overlay::Files(f);
            }
            Overlay::Gifs(mut g) => {
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Up => g.sel = g.sel.saturating_sub(1),
                    KeyCode::Down => g.sel = (g.sel + 1).min(g.results.len().saturating_sub(1)),
                    KeyCode::Enter => {
                        if let Some((_, url, _)) = g.results.get(g.sel).cloned() {
                            self.send_text(&url, true);
                            return;
                        }
                    }
                    code => {
                        edit_field(&mut g.query, code, k.modifiers);
                        g.dirty_at = Some(Instant::now());
                    }
                }
                self.overlay = Overlay::Gifs(g);
            }
            Overlay::Voice(mut sel) => {
                let n = self.voice_channels().len();
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => return,
                    KeyCode::Up => sel = sel.saturating_sub(1),
                    KeyCode::Down => sel = (sel + 1).min(n.saturating_sub(1)),
                    KeyCode::Enter => {
                        if let Some(c) = self.voice_channels().get(sel).cloned() {
                            self.join_voice(&c);
                        }
                    }
                    KeyCode::Char('m') => self.voice_action("mute"),
                    KeyCode::Char('d') => self.voice_action("deaf"),
                    KeyCode::Char('p') => self.voice_action("ptt"),
                    KeyCode::Char('l') => self.voice_action("leave"),
                    KeyCode::Char('t') => self.ptt(true),
                    KeyCode::Char('s') => return self.open_settings_at(Self::TAB_VOICE),
                    _ => {}
                }
                self.overlay = Overlay::Voice(sel);
            }
            Overlay::Prompt(mut p) => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let v = p.input.text.clone();
                    match p.purpose {
                        PromptFor::DecryptKey => {
                            if self.cipher.add_key(&v) {
                                self.notify(format!("key {} added", crypto::mask_key(&v)));
                            }
                        }
                        PromptFor::EncryptKey(id) => self.encrypt_existing(&id, "xor", Some(v)),
                    }
                }
                code => {
                    edit_field(&mut p.input, code, k.modifiers);
                    self.overlay = Overlay::Prompt(p);
                }
            },
        }
    }
}

fn edit_field(f: &mut LineEdit, code: KeyCode, m: KeyModifiers) {
    let ctrl = m.contains(KeyModifiers::CONTROL);
    match code {
        KeyCode::Char('w') if ctrl => f.delete_word(),
        KeyCode::Char('u') if ctrl => f.clear(),
        KeyCode::Char(c) if !ctrl => f.insert(c),
        KeyCode::Backspace => f.backspace(),
        KeyCode::Delete => f.delete(),
        KeyCode::Left => f.left(),
        KeyCode::Right => f.right(),
        KeyCode::Home => f.home(),
        KeyCode::End => f.end(),
        _ => {}
    }
}

fn split_n(arg: &str) -> (usize, String) {
    match arg.split_once(' ') {
        Some((n, rest)) if n.parse::<usize>().is_ok() => (n.parse().unwrap_or(1), rest.trim().to_string()),
        _ if arg.parse::<usize>().is_ok() => (arg.parse().unwrap_or(1), String::new()),
        _ => (1, arg.to_string()),
    }
}

fn expand_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(p)),
        None => PathBuf::from(p),
    }
}

pub fn list_dir(dir: &Path) -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') {
                        return None;
                    }
                    let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                    (is_dir || media::is_image_path(&e.path())).then_some((name, is_dir))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    v
}
