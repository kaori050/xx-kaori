//! Application state + input handling (no drawing here — see ui/draw.rs).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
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
use crate::voice::{self, VoiceSession};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Focus {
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
    JoinVoice(String),
    Voice(&'static str),
    SwitchAccount(String),
    RemoveAccount(String),
    ConfirmRemoveAccount(String),
    AddAccount,
    Logout,
    ConfirmLogout,
    Noop,
}

pub struct Menu {
    pub title: String,
    pub items: Vec<(String, Action)>,
    pub sel: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SettingKind {
    Choice(Vec<(&'static str, &'static str)>),
    Toggle,
    Text,
    Info,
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
}

pub struct FilePicker {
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
}

pub const HELP_KEYS: [(&str, &str); 22] = [
    ("Tab / Shift+Tab", "move between panels: servers · channels · messages · input"),
    ("↑ / ↓ · Enter", "move · open channel or join voice · message actions menu"),
    ("S / F7", "Settings — theme, font, density, images, encryption, voice, network"),
    ("A / F12", "Accounts — swap, add, remove (also click the header)"),
    ("V", "Voice — join a channel / voice controls"),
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
            cfg,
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
        }
    }

    pub fn palette(&self) -> Palette {
        theme::palette(&self.cfg.theme)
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
        self.voice = None;
        self.guild_sel = 0;
        self.chan_sel = 0;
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
                    self.show_login(&format!("session ended: {rest} — please log in again"));
                } else {
                    self.status = "error".into();
                    self.error(format!("startup failed: {e} — /reconnect to retry"));
                }
            }
            AppEvent::Gw(GwEvent::Status(s)) => self.status = s,
            AppEvent::Gw(GwEvent::AuthFailed) => self.show_login("session ended: the gateway rejected the token — log in again"),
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
            AppEvent::Captcha(_) => {} // handled by main (needs async helper start)
        }
    }

    fn on_dispatch(&mut self, name: &str, data: &serde_json::Value) {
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
                l.status = "2FA is on — enter the 6-digit code from your authenticator app".into();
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
                status = "Opened in your browser — solve it there; this dialog continues by itself.".into();
            } else {
                let tool = captcha::copy_text(&url, &self.env);
                status = format!(
                    "No graphical browser here. Open the link on a machine with a browser ({}), solve it — or paste the token below.",
                    tool.map(|t| format!("copied with {t}")).unwrap_or_else(|| "copy it from above".into())
                );
                if ssh {
                    status.push_str(&format!("  {}", captcha::ssh_hint(helper.as_ref().map(|h| h.port).unwrap_or(0), true)));
                }
            }
        } else {
            status = "The helper page couldn't start — paste a solved token below or cancel.".into();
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
                g.status = "searching…".into();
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
        self.notify(format!("uploading {}…", files.iter().filter_map(|f| f.file_name()?.to_str()).collect::<Vec<_>>().join(", ")));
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
            Ok(_) => self.error("nothing to encrypt — e.g. /enc rot13 hello"),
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
                items: vec![("⎋ Yes, log out".into(), Action::ConfirmLogout), ("Cancel".into(), Action::Noop)],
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
            other => self.error(format!("unknown command /{other} — press ? for help")),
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
                    Ok((p, how)) => self.notify(format!("wrote {} — {how}", p.display())),
                    Err(e) => self.error(e),
                },
                None => self.error(format!("terminal not detected: /termfont export <{}>", fonts::TERMINALS.join("|"))),
            },
            _ => match target(sub, &self.env) {
                Some(t) => match fonts::snippet(&t, &self.cfg.terminal_font_family, self.cfg.terminal_font_size) {
                    Ok((name, text, how)) => self.notify(format!("{t} → {name}: {} ({how})", text.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join(" ; "))),
                    Err(e) => self.error(e),
                },
                None => self.error(format!("terminal not detected — /termfont <{}>", fonts::TERMINALS.join("|"))),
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
        self.overlay = Overlay::Menu(Menu { title: format!("⌕ {} match(es) for {q:?}", hits.len()), items: hits, sel: 0 });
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
            title: format!("Delete for everyone? “{snippet}”"),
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
                self.overlay = Overlay::Viewer(Viewer { media: md, decoded: d, frame: 0, playing, last: Instant::now() });
            }
            None => {
                if let Some(e) = self.media.error(&md.fetch_url).map(String::from) {
                    if !captcha::open_in_browser(&md.url, &self.env) {
                        self.notify(format!("can't show it here ({e}); link: {}", md.url));
                    }
                } else {
                    self.wanted_media.borrow_mut().push(md.fetch_url.clone());
                    self.notify("loading… press O again in a moment");
                }
            }
        }
    }

    pub fn message_menu(&mut self, m: Message) {
        let me = self.st.me_id();
        let own = m.author.id == me;
        let id = m.id.clone();
        let mut items = vec![("↩ Reply".into(), Action::Msg("reply", id.clone()))];
        if own {
            items.push(("✎ Edit".into(), Action::Msg("edit", id.clone())));
            items.push(("✕ Delete".into(), Action::Msg("delete", id.clone())));
        }
        let media = m.media();
        for (i, md) in media.iter().enumerate() {
            items.push((format!("🖼 Open {} {}", if md.animated { "GIF" } else { "image" }, md.filename), Action::OpenMedia(id.clone(), i)));
        }
        items.push(("⧉ Copy text".into(), Action::Msg("copy", id.clone())));
        match self.cipher.incoming(&m.content) {
            Some(d) if !d.ok => items.push(("🔓 Decrypt with a key…".into(), Action::Msg("decrypt", id.clone()))),
            None if own => items.push(("🔒 Encrypt this message…".into(), Action::Msg("encrypt", id.clone()))),
            _ => {}
        }
        for e in ["🔥", "💀", "😂", "👍", "👀"] {
            let mine = m.reactions.iter().any(|r| r.label() == e && r.me);
            items.push((format!("{} {e} on Discord", if mine { "Remove" } else { "React" }), Action::React(id.clone(), e.into())));
        }
        let saved = self.local.is_saved(&id);
        items.push((if saved { "☆ Remove bookmark" } else { "★ Bookmark" }.into(), Action::Msg("bookmark", id.clone())));
        items.push(("❝ Quote into input".into(), Action::Msg("quote", id)));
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
                        self.overlay = Overlay::Menu(Menu { title: "Encrypt this message as…".into(), items, sel: 0 });
                    }
                    "bookmark" => self.toggle_bookmark(&m),
                    "quote" => {
                        let first = m.body().lines().next().unwrap_or("").to_string();
                        self.input.set(&format!("> {}: {first} — ", m.author.display()));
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
            Action::JoinVoice(c) => {
                if let Some(ch) = self.st.channel(&c).cloned() {
                    self.join_voice(&ch);
                }
            }
            Action::Voice(what) => self.voice_action(what),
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
                            self.show_login("account removed — log in again");
                        }
                    }
                } else {
                    self.notify("account removed");
                }
            }
            Action::AddAccount => {
                if self.demo {
                    self.error("demo mode — start without --demo to log in");
                    return;
                }
                self.reset();
                self.show_login("log in to another account — saved accounts are listed above");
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
    pub fn join_voice(&mut self, c: &Channel) {
        if self.voice.as_ref().is_some_and(|v| v.channel_id == c.id) {
            self.notify(format!("already in {}", c.label()));
            return;
        }
        let session = VoiceSession::new(&c.guild(), &c.id, &c.label(), self.cfg.voice_activation == "ptt");
        if let Some(n) = &self.net {
            n.gateway(GwCommand::VoiceState { guild: Some(session.guild_id.clone()), channel: Some(c.id.clone()), mute: session.self_mute, deaf: session.self_deaf });
        }
        self.notify(format!("joined {} — {}", c.label(), voice::audio_status()));
        self.voice = Some(session);
    }

    pub fn voice_action(&mut self, what: &str) {
        let Some(v) = self.voice.as_mut() else {
            self.notify("not in a voice channel — press V to join one");
            return;
        };
        match what {
            "mute" => v.toggle_mute(),
            "deaf" => v.toggle_deaf(),
            "ptt" => {
                v.ptt = !v.ptt;
                let mode = if v.ptt { "ptt" } else { "voice" };
                self.cfg.voice_activation = mode.into();
                self.persist("voice", "activation", mode.into());
                return;
            }
            "leave" => {
                let g = v.guild_id.clone();
                self.voice = None;
                if let Some(n) = &self.net {
                    n.gateway(GwCommand::VoiceState { guild: Some(g), channel: None, mute: false, deaf: false });
                }
                self.notify("left the voice channel");
                return;
            }
            _ => return,
        }
        let (g, c, m, d) = (v.guild_id.clone(), v.channel_id.clone(), v.self_mute, v.self_deaf);
        if !m {
            self.notify("others now see you unmuted, but no audio is sent in monitoring mode");
        }
        if let Some(n) = &self.net {
            n.gateway(GwCommand::VoiceState { guild: Some(g), channel: Some(c), mute: m, deaf: d });
        }
    }

    pub fn voice_menu(&mut self) {
        if let Some(v) = &self.voice {
            let title = format!("Voice: {} — {}", v.channel_name, voice::audio_status());
            let items = vec![
                ("🎙 Microphone on/off [M]".into(), Action::Voice("mute")),
                ("🔇 Sound on/off [D]".into(), Action::Voice("deaf")),
                ("⇄ Voice activity / push-to-talk [P]".into(), Action::Voice("ptt")),
                ("⎋ Leave voice [L]".into(), Action::Voice("leave")),
            ];
            self.overlay = Overlay::Menu(Menu { title, items, sel: 0 });
            return;
        }
        let mut items = vec![];
        for g in self.guild_ids() {
            for c in self.st.visible_channels(&g).into_iter().filter(|c| c.is_voice()) {
                let n = self.st.roster.in_channel(&c.id).len();
                items.push((format!("♪ {} · {}{}", c.label(), self.guild_name(&g), if n > 0 { format!("  ({n})") } else { String::new() }), Action::JoinVoice(c.id.clone())));
            }
        }
        if items.is_empty() {
            self.notify("no voice channels");
            return;
        }
        self.overlay = Overlay::Menu(Menu { title: "Join a voice channel".into(), items, sel: 0 });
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
    pub fn settings_tabs() -> Vec<(&'static str, Vec<SettingItem>)> {
        use SettingKind::*;
        vec![
            ("Appearance", vec![
                SettingItem { key: "theme", label: "Theme", kind: Choice(vec![("Black", "black"), ("Blue", "blue"), ("Green", "green")]) },
                SettingItem { key: "font", label: "Font style", kind: Choice(vec![("Default", "default"), ("Bold Headers", "bold-headers"), ("Nerd Icons", "nerd-icons"), ("Retro ASCII", "retro-ascii")]) },
                SettingItem { key: "density", label: "Message density", kind: Choice(vec![("Normal", "normal"), ("Compact", "compact")]) },
            ]),
            ("Chat & media", vec![
                SettingItem { key: "images", label: "Images in chat", kind: Choice(vec![("Auto (colour)", "auto"), ("ASCII", "ascii"), ("Hide", "hide")]) },
                SettingItem { key: "gif_autoplay", label: "Play GIFs automatically", kind: Toggle },
                SettingItem { key: "load_media", label: "Load images from Discord's media CDN", kind: Toggle },
                SettingItem { key: "default_encryption", label: "Encrypt my messages by default", kind: Choice(vec![("Off", "off"), ("ROT13", "rot13"), ("XOR", "xor"), ("Base64", "base64")]) },
                SettingItem { key: "default_xor_key", label: "XOR key", kind: Text },
                SettingItem { key: "bell", label: "Terminal bell on mentions", kind: Toggle },
                SettingItem { key: "notify_level", label: "Notify about", kind: Choice(vec![("All messages", "all"), ("Mentions & DMs", "mentions"), ("Nothing", "off")]) },
            ]),
            ("Voice & audio", vec![
                SettingItem { key: "voice_status", label: "Audio", kind: Info },
                SettingItem { key: "voice_input", label: "Microphone", kind: Choice(vec![("System default", "default")]) },
                SettingItem { key: "voice_output", label: "Output", kind: Choice(vec![("System default", "default")]) },
                SettingItem { key: "voice_volume", label: "Volume", kind: Choice(vec![("50%", "50"), ("75%", "75"), ("100%", "100"), ("150%", "150"), ("200%", "200")]) },
                SettingItem { key: "voice_activation", label: "Activation", kind: Choice(vec![("Voice activity", "voice"), ("Push-to-talk", "ptt")]) },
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
        match key {
            "theme" => c.theme.clone(),
            "font" => c.font_style.clone(),
            "density" => c.density.clone(),
            "images" => c.images.clone(),
            "gif_autoplay" => c.gif_autoplay.to_string(),
            "load_media" => c.load_media.to_string(),
            "default_encryption" => c.default_encryption.clone(),
            "default_xor_key" => if c.default_xor_key.is_empty() { String::new() } else { crypto::mask_key(&c.default_xor_key) },
            "bell" => c.bell.to_string(),
            "notify_level" => c.notify_level.clone(),
            "voice_status" => voice::audio_status().into(),
            "voice_input" => c.voice_input.clone(),
            "voice_output" => c.voice_output.clone(),
            "voice_volume" => c.voice_volume.to_string(),
            "voice_activation" => c.voice_activation.clone(),
            "api_base_url" => c.api_base_url.clone(),
            "auto_open_captcha_browser" => c.auto_open_captcha_browser.to_string(),
            "strict_api_only" => c.strict_api_only.to_string(),
            "telemetry" => "disabled permanently — no analytics, metrics or crash reports".into(),
            _ => String::new(),
        }
    }

    pub fn open_settings(&mut self) {
        self.overlay = Overlay::Settings(Settings { tab: 0, item: 0, editing: None });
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
            self.notify("font: Nerd Icons — your terminal needs a Nerd Font (/termfont)");
        }
    }

    /// Apply a setting immediately and save it. Returns an error message if refused.
    pub fn apply_setting(&mut self, key: &str, value: &str) -> Result<(), String> {
        let b = value == "true";
        match key {
            "theme" => self.set_theme(value),
            "font" => self.set_font(value),
            "density" | "images" => {
                if key == "density" { self.cfg.density = value.into() } else { self.cfg.images = value.into() }
                self.render_cache.borrow_mut().clear();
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
                    "voice_input" => self.cfg.voice_input = value.into(),
                    "voice_output" => self.cfg.voice_output = value.into(),
                    _ => {
                        self.cfg.voice_activation = value.into();
                        if let Some(v) = self.voice.as_mut() {
                            v.ptt = value == "ptt";
                        }
                    }
                }
                self.persist("voice", field, value.into());
            }
            "voice_volume" => {
                let v: u16 = value.parse().map_err(|_| "bad volume".to_string())?;
                self.cfg.voice_volume = v;
                self.persist("voice", "volume", (v as i64).into());
            }
            "api_base_url" => {
                let mut trial = self.cfg.clone();
                trial.api_base_url = value.trim().trim_end_matches('/').into();
                trial.validate().map_err(|e| e.to_string())?;
                self.cfg.api_base_url = trial.api_base_url.clone();
                self.cfg.discovered_gateway.clear();
                self.persist("api", "base_url", trial.api_base_url.into());
                self.notify("API_BASE_URL saved — used from the next (re)connect · /reconnect");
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

    pub fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('q')) {
            self.quit = true;
            return;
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
                self.focus = match self.focus { Focus::Guilds => Focus::Channels, Focus::Channels => Focus::Messages, Focus::Messages => Focus::Input, Focus::Input => Focus::Guilds };
                return;
            }
            KeyCode::BackTab => {
                self.focus = match self.focus { Focus::Guilds => Focus::Input, Focus::Channels => Focus::Guilds, Focus::Messages => Focus::Channels, Focus::Input => Focus::Messages };
                return;
            }
            _ => {}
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
            Focus::Input => {}
        }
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
                            l.status = format!("checking {} …", acc.handle());
                            l.error = false;
                            if let Some(a) = &self.auth {
                                a.token(&acc.token);
                            }
                        }
                    }
                    1 => {
                        l.busy = true;
                        l.status = "checking the token with /users/@me …".into();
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
                        l.status = "logging in …".into();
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
        let mut f = FilePicker { dir: dir.clone(), entries: vec![], sel: 0, path: LineEdit::default(), typing: false, error: String::new() };
        f.entries = list_dir(&dir);
        self.overlay = Overlay::Files(f);
    }

    pub fn open_gifs(&mut self) {
        if self.active_channel.is_none() {
            self.error("open a channel first");
            return;
        }
        self.overlay = Overlay::Gifs(GifPicker { query: LineEdit::default(), results: vec![], sel: 0, status: "searching…".into(), dirty_at: Some(Instant::now() - Duration::from_secs(1)) });
    }

    fn overlay_key(&mut self, k: KeyEvent) {
        let esc = k.code == KeyCode::Esc;
        let overlay = std::mem::replace(&mut self.overlay, Overlay::None);
        match overlay {
            Overlay::None => {}
            Overlay::Help => {
                if !(esc || matches!(k.code, KeyCode::F(1) | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter)) {
                    self.overlay = Overlay::Help;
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
                        let cur = self.setting_value(it.key);
                        let next = match &it.kind {
                            SettingKind::Toggle => Some((cur != "true").to_string()),
                            SettingKind::Choice(opts) => {
                                let i = opts.iter().position(|(_, v)| *v == cur).map(|i| (i + 1) % opts.len()).unwrap_or(0);
                                Some(opts[i].1.to_string())
                            }
                            SettingKind::Text => {
                                let start = if it.key == "default_xor_key" { String::new() } else { cur };
                                s.editing = Some(LineEdit::new(&start));
                                None
                            }
                            SettingKind::Info => None,
                        };
                        if let Some(v) = next
                            && let Err(e) = self.apply_setting(it.key, &v) {
                                self.error(e);
                            }
                    }
                    _ => {}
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
                                c.status = if ok { "Opened in your browser.".into() } else { "No graphical browser here — open the link elsewhere.".into() };
                            }
                        }
                    }
                    KeyCode::F(4) => {
                        if let Overlay::Captcha(c) = &self.overlay {
                            let url = c.url.clone();
                            let tool = captcha::copy_text(&url, &self.env);
                            if let Overlay::Captcha(c) = &mut self.overlay {
                                c.status = format!("link copied ({})", tool.unwrap_or("no clipboard tool — copy it from the screen"));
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
                KeyCode::Left | KeyCode::Right => {
                    let n = v.decoded.frames.len();
                    v.playing = false;
                    v.frame = if k.code == KeyCode::Left { (v.frame + n - 1) % n } else { (v.frame + 1) % n };
                    self.overlay = Overlay::Viewer(v);
                }
                KeyCode::Char('h') => {
                    match media::detect_graphics(&self.env) {
                        Some(p) => self.hq_request = Some((p.to_string(), 0, 0)),
                        None => self.notify("this terminal has no graphics protocol (Kitty/iTerm2/Sixel) — half-blocks are the best it can do"),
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
                        self.notify(format!("no graphical session — link {}: {}", if tool.is_some() { "copied" } else { "" }, v.media.url));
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
                                self.send_files(vec![p]);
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
                                self.send_files(vec![p]);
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
