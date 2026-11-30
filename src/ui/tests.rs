//! End-to-end UI tests: render into ratatui's TestBackend, press keys, pump backend events.

use std::collections::HashMap;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::accounts::AccountStore;
use crate::app::{App, Focus, Hit, Overlay, Pane};
use crate::config::Config;
use crate::extras::LocalState;
use crate::net::AppEvent;

fn key(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

fn demo_app(cfg_path: Option<std::path::PathBuf>) -> (App, UnboundedReceiver<AppEvent>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cfg = Config { console_mode: "off".into(), ..Config::default() };
    cfg.config_path = cfg_path;
    let mut app = App::new(cfg, HashMap::new(), AccountStore::open(None), LocalState::open(None), tx, None);
    app.start(true);
    (app, rx)
}

async fn pump(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>) {
    for _ in 0..3 {
        while let Ok(ev) = rx.try_recv() {
            if let AppEvent::Captcha(req) = ev {
                app.show_captcha(req, None);
            } else {
                app.on_event(ev);
            }
        }
        app.on_tick();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait(app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    pump(app, rx).await;
}

fn screen(app: &App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| crate::ui::draw::draw(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect::<Vec<_>>().join("\n")
}

#[tokio::test]
async fn demo_starts_and_renders_the_main_screen() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    assert_eq!(app.active_guild.as_deref(), Some("100"));
    assert_eq!(app.active_channel.as_deref(), Some("110"));
    assert_eq!(app.messages().len(), 50);
    let s = screen(&app, 160, 45);
    for needle in ["XX Kaori", "Kaori lab", "general", "release-notes", "lounge (2)", "Welcome to XX Kaori", "[Enter] Send", "telemetry: OFF", "Members", "NITRO"] {
        assert!(s.contains(needle), "missing {needle:?} in:\n{s}");
    }
    // images: first draw asks for them, the tick downloads (demo) + decodes, next draw shows half-blocks
    pump(&mut app, &mut rx).await;
    wait(&mut app, &mut rx, 300).await;
    assert!(screen(&app, 160, 45).contains('▀'), "half-block preview");
}

#[tokio::test]
async fn keyboard_navigation_context_keys_and_viewer() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    screen(&app, 160, 45);
    wait(&mut app, &mut rx, 300).await;
    app.on_key(key(KeyCode::Esc)); // input -> messages
    assert_eq!(app.focus, Focus::Messages);
    assert!(screen(&app, 160, 45).contains("[R] Reply"));
    app.on_key(key(KeyCode::Char('r'))); // reply to newest (Carol's GIF)
    assert_eq!(app.reply_to.as_ref().map(|m| m.author.username.as_str()), Some("carol"));
    assert!(screen(&app, 160, 45).contains("replying to Carol"));
    app.on_key(key(KeyCode::Esc));
    assert!(app.reply_to.is_none());
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Char('o'))); // open the GIF full screen
    assert!(matches!(app.overlay, Overlay::Viewer(_)), "viewer opens");
    if let Overlay::Viewer(v) = &app.overlay {
        assert!(v.decoded.animated() && v.playing);
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    app.on_tick();
    if let Overlay::Viewer(v) = &app.overlay {
        assert!(v.frame > 0, "GIF animates");
    }
    app.on_key(key(KeyCode::Char(' ')));
    if let Overlay::Viewer(v) = &app.overlay {
        assert!(!v.playing);
    }
    assert!(screen(&app, 120, 40).contains("Pause/play"));
    app.on_key(key(KeyCode::Esc));
    // ↑ selects the picture message, Enter opens the actions menu
    app.on_key(key(KeyCode::Up));
    assert_eq!(app.selected_message().map(|m| m.author.username), Some("bob".into()));
    app.on_key(key(KeyCode::Enter));
    let Overlay::Menu(m) = &app.overlay else { panic!("menu") };
    let labels: Vec<&str> = m.items.iter().map(|(l, _)| l.as_str()).collect();
    assert!(labels.contains(&"↳ Reply") && labels.iter().any(|l| l.starts_with("▣ Open image")) && labels.contains(&"★ Bookmark"));
    app.on_key(key(KeyCode::Esc));
    // older history: ↑ at the very top loads more
    for _ in 0..60 {
        app.on_key(key(KeyCode::Up));
    }
    pump(&mut app, &mut rx).await;
    assert!(app.messages().len() > 50, "older messages loaded");
}

#[tokio::test]
async fn sending_replies_edit_delete_reactions_and_encryption() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    for c in "hello :fire:".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    app.on_key(key(KeyCode::Enter));
    pump(&mut app, &mut rx).await;
    let mine = app.messages().last().cloned().unwrap();
    assert_eq!(mine.content, "hello 🔥");
    wait(&mut app, &mut rx, 600).await;
    assert!(app.messages().iter().any(|m| m.content == "echo: hello 🔥"), "demo echo arrives via MESSAGE_CREATE");
    app.command("edit hello (edited)");
    pump(&mut app, &mut rx).await;
    assert!(app.messages().iter().any(|m| m.id == mine.id && m.content == "hello (edited)" && m.edited()));
    app.command("rot13 secret joke");
    pump(&mut app, &mut rx).await;
    assert!(app.messages().iter().any(|m| m.content == "[ENC:ROT13] frperg wbxr"));
    assert!(screen(&app, 160, 45).contains("secret joke"), "decoded in the chat");
    app.command("enc xor k3y top secret");
    pump(&mut app, &mut rx).await;
    assert!(screen(&app, 160, 45).contains("top secret"), "own xor key remembered");
    app.command("react fire 1");
    pump(&mut app, &mut rx).await;
    let last = app.messages().last().unwrap();
    assert!(last.reactions.iter().any(|r| r.label() == "🔥" && r.me));
    app.command("delete 1");
    let Overlay::Menu(m) = &app.overlay else { panic!("confirm") };
    assert!(m.title.starts_with("Delete for everyone?"));
    app.on_key(key(KeyCode::Up));
    app.on_key(key(KeyCode::Enter));
    pump(&mut app, &mut rx).await;
    assert!(!app.messages().iter().any(|m| m.content.starts_with("[ENC:XOR]") && m.author.id == "1"));
    app.command("find echo");
    assert!(matches!(&app.overlay, Overlay::Menu(m) if m.title.contains("match")));
}

#[tokio::test]
async fn settings_apply_and_save_to_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "# mine\n").unwrap();
    let (mut app, mut rx) = demo_app(Some(path.clone()));
    pump(&mut app, &mut rx).await;
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Char('s')));
    assert!(matches!(app.overlay, Overlay::Settings(_)));
    assert!(screen(&app, 140, 40).contains("Appearance"));
    app.on_key(key(KeyCode::Enter)); // theme black -> blue
    assert_eq!(app.cfg.theme, "blue");
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter)); // font -> bold-headers
    assert_eq!(app.cfg.font_style, "bold-headers");
    for _ in 0..3 {
        app.on_key(key(KeyCode::Right)); // Colours → Avatar → Chat & media
    }
    for _ in 0..3 {
        app.on_key(key(KeyCode::Down));
    }
    app.on_key(key(KeyCode::Enter)); // default encryption off -> rot13
    assert_eq!(app.cfg.default_encryption, "rot13");
    app.on_key(key(KeyCode::Enter)); // -> xor without a key: refused
    assert_eq!(app.cfg.default_encryption, "rot13");
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter)); // edit xor key
    for c in "k3y".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Up));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.cfg.default_encryption, "xor");
    assert!(app.cipher.status().unwrap().starts_with("ENC:XOR"));
    app.on_key(key(KeyCode::Right)); // Voice
    app.on_key(key(KeyCode::Right)); // Network
    app.on_key(key(KeyCode::Enter));
    for _ in 0..40 {
        app.on_key(key(KeyCode::Backspace));
    }
    for c in "ftp://nope".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.cfg.api_base_url, "https://discord.com/api/v10", "invalid URL refused");
    app.on_key(key(KeyCode::Esc));
    let text = std::fs::read_to_string(&path).unwrap();
    let t: toml::Table = text.parse().unwrap();
    assert!(text.starts_with("# mine"));
    assert_eq!(t["ui"]["theme"].as_str(), Some("blue"));
    assert_eq!(t["fonts"]["style"].as_str(), Some("bold-headers"));
    assert_eq!(t["chat"]["default_encryption"].as_str(), Some("xor"));
    assert_eq!(t["chat"]["default_xor_key"].as_str(), Some("k3y"));
}

#[tokio::test]
async fn voice_controls_and_speaking_indicators() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    let lounge = app.st.channel("112").cloned().unwrap();
    app.open_channel(&lounge);
    pump(&mut app, &mut rx).await;
    assert!(app.voice.is_some());
    assert_eq!(app.st.roster.in_channel("112").len(), 3, "you joined");
    let s = screen(&app, 160, 45);
    assert!(s.contains("VOICE") && s.contains("Mic on") && s.contains("Leave"), "{s}");
    // demo: Bob "speaks" → speaking ring in the channel list and the dock
    wait(&mut app, &mut rx, 50).await;
    app.tick = 0;
    app.on_tick();
    assert!(app.engine.shared.is_speaking("4"));
    let s = screen(&app, 160, 45);
    let dock = s.lines().find(|l| l.contains("VOICE") && l.contains("Leave")).unwrap_or_default();
    assert!(s.contains("◉ Bob") && dock.contains("Bob"), "{s}");
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Char('m')));
    pump(&mut app, &mut rx).await;
    let v = app.voice.clone().unwrap();
    assert!(v.self_mute && !v.self_deaf);
    assert!(app.engine.shared.muted.load(std::sync::atomic::Ordering::Relaxed), "audio engine follows the mute flag");
    assert!(app.st.roster.in_channel("112").iter().any(|s| s.user_id == "1" && s.self_mute));
    app.on_key(key(KeyCode::Char('d')));
    assert!(app.engine.shared.deafened.load(std::sync::atomic::Ordering::Relaxed));
    // the voice panel (top bar → Voice) lists channels and the people in yours
    app.on_key(key(KeyCode::Char('v')));
    assert!(matches!(app.overlay, Overlay::Voice(_)));
    let s = screen(&app, 160, 45);
    assert!(s.contains("In this channel") && s.contains("gaming") && s.contains("◀ you"), "{s}");
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Char('p')));
    assert!(app.voice.as_ref().unwrap().ptt);
    app.on_key(key(KeyCode::Char('l')));
    pump(&mut app, &mut rx).await;
    assert!(app.voice.is_none() && app.st.roster.in_channel("112").len() == 2);
}

#[tokio::test]
async fn accounts_overlay_and_swap() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut store = AccountStore::open(None);
    store.remember("1", "you", "You", "0", "user.token-aaaaaaaaaaaaaaaaaaaa");
    store.remember("7", "alt", "Alt Account", "0", "user.token-bbbbbbbbbbbbbbbbbbbb");
    store.switch("1");
    let cfg = Config { api_base_url: "http://127.0.0.1:9/api/v10".into(), console_mode: "off".into(), ..Config::default() };
    let mut app = App::new(cfg, HashMap::new(), store, LocalState::open(None), tx, None);
    app.start(false);
    assert_eq!(app.token.as_deref(), Some("user.token-aaaaaaaaaaaaaaaaaaaa"), "saved session used");
    wait(&mut app, &mut rx, 300).await;
    assert!(app.notices.iter().any(|n| n.text.contains("startup failed")), "unreachable API: error, no crash");
    app.overlay = Overlay::Accounts(0);
    let s = screen(&app, 140, 40);
    assert!(s.contains("Alt Account") && s.contains("@alt"));
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.accounts.active.as_deref(), Some("7"));
    assert_eq!(app.token.as_deref(), Some("user.token-bbbbbbbbbbbbbbbbbbbb"), "swapped without restart");
    app.overlay = Overlay::Accounts(0);
    app.on_key(key(KeyCode::Delete));
    let Overlay::Menu(m) = &app.overlay else { panic!("confirm remove") };
    assert!(m.title.contains("@you"));
    app.on_key(key(KeyCode::Up));
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.accounts.accounts.len(), 1);
}

#[tokio::test]
async fn login_screen_and_captcha_dialog() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cfg = Config { api_base_url: "http://127.0.0.1:9/api/v10".into(), console_mode: "off".into(), ..Config::default() };
    let mut app = App::new(cfg, HashMap::new(), AccountStore::open(None), LocalState::open(None), tx.clone(), None);
    app.start(false);
    assert!(app.login.is_some());
    let s = screen(&app, 120, 40);
    assert!(s.contains("log in to your Discord account") && s.contains("Terms of Service"));
    for c in "nope".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    app.on_key(key(KeyCode::Enter));
    pump(&mut app, &mut rx).await;
    assert!(app.login.as_ref().unwrap().status.contains("doesn't look like"));
    assert!(!screen(&app, 120, 40).contains("nope"), "token is masked");
    // a CAPTCHA request from the REST layer
    let (rtx, rrx) = tokio::sync::oneshot::channel();
    let challenge = crate::captcha::Challenge { service: "hcaptcha".into(), sitekey: "s".into(), rqtoken: "rqt".into(), ..Default::default() };
    app.show_captcha(crate::api::rest::CaptchaRequest { challenge, action: "log in".into(), reply: rtx }, None);
    assert!(screen(&app, 120, 40).contains("Discord wants a CAPTCHA to log in"));
    app.on_paste("P1_human-solved-token-42");
    app.on_key(key(KeyCode::Enter));
    let sol = rrx.await.unwrap().unwrap();
    assert_eq!((sol.key.as_str(), sol.rqtoken.as_str()), ("P1_human-solved-token-42", "rqt"));
    assert!(matches!(app.overlay, Overlay::None));
}

#[tokio::test]
async fn pickers_bookmarks_and_narrow_screens() {
    let dir = tempfile::tempdir().unwrap();
    let pic = dir.path().join("shot.png");
    std::fs::write(&pic, crate::media::demo_image(4, 16, 16, 1)).unwrap();
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    // drag & drop a path into the input
    app.on_paste(&format!("'{}'", pic.display()));
    app.on_key(key(KeyCode::Enter));
    pump(&mut app, &mut rx).await;
    assert!(app.messages().last().unwrap().attachments.iter().any(|a| a.filename == "shot.png"));
    // GIF picker
    app.on_key(key(KeyCode::F(6)));
    for c in "parrot".chars() {
        app.on_key(key(KeyCode::Char(c)));
    }
    wait(&mut app, &mut rx, 300).await;
    let Overlay::Gifs(g) = &app.overlay else { panic!("gif picker") };
    assert_eq!(g.results.len(), 1);
    app.on_key(key(KeyCode::Enter));
    pump(&mut app, &mut rx).await;
    assert!(app.messages().last().unwrap().content.contains("party-parrot"));
    // bookmark + DMs + threads + group DM
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Char('b')));
    assert_eq!(app.local.bookmarks.len(), 1);
    app.select_guild("@me", false);
    let s = screen(&app, 160, 45);
    assert!(s.contains("terminal gang") && s.contains("UNREAD") && s.contains("ALL MESSAGES"), "group DM + unread section:\n{s}");
    let gang = app.st.channel("902").cloned().unwrap();
    app.open_channel(&gang);
    pump(&mut app, &mut rx).await;
    let s = screen(&app, 160, 45);
    assert!(s.contains("three terminals, one chat"), "group DM history:\n{s}");
    app.jump_to("113", None);
    pump(&mut app, &mut rx).await;
    assert!(screen(&app, 160, 45).contains("rewritten in Rust"));
    // narrow terminals and every dialog render without panicking
    for (w, h) in [(60, 20), (40, 12), (200, 60)] {
        for ov in 0..4 {
            app.overlay = match ov {
                0 => Overlay::None,
                1 => Overlay::Help,
                2 => Overlay::Accounts(0),
                _ => Overlay::Settings(crate::app::Settings { tab: 3, item: 0, editing: None }),
            };
            screen(&app, w, h);
        }
    }
}

// ----------------------------------------------------------------------------- mouse
fn mouse(app: &mut App, kind: MouseEventKind, x: u16, y: u16) {
    app.on_mouse(MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE });
}

/// Render, find the on-screen region for `want`, check hit-testing resolves to it, click it.
fn click(app: &mut App, want: impl Fn(&Hit) -> bool) -> (u16, u16) {
    screen(app, 160, 45);
    let found = app.hits.borrow().iter().rev().find(|(_, h)| want(h)).map(|(r, h)| (r.x, r.y, h.clone()));
    let Some((x, y, h)) = found else { panic!("nothing clickable like that on screen") };
    assert_eq!(app.hit_at(x, y), Some(h), "hit-test at ({x},{y}) resolves to the drawn element");
    mouse(app, MouseEventKind::Down(MouseButton::Left), x, y);
    (x, y)
}

#[tokio::test]
async fn mouse_top_bar_panels_messages_and_dialogs() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    screen(&app, 160, 45);
    wait(&mut app, &mut rx, 300).await;
    // top bar tabs
    let s = screen(&app, 160, 45);
    for t in ["1 Chat", "2 Voice", "3 Accounts", "4 Settings", "5 Colours", "6 Avatar", "7 Help"] {
        assert!(s.lines().next().unwrap().contains(t), "tab {t} in the top bar");
    }
    click(&mut app, |h| *h == Hit::Tab(3));
    assert!(matches!(&app.overlay, Overlay::Settings(s) if s.tab == 0));
    assert_eq!(app.active_tab(), 3);
    screen(&app, 160, 45);
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 0, 44); // outside the dialog
    assert!(matches!(app.overlay, Overlay::None), "click outside closes");
    click(&mut app, |h| *h == Hit::Tab(4));
    assert!(matches!(&app.overlay, Overlay::Settings(s) if s.tab == App::TAB_COLOURS));
    click(&mut app, |h| *h == Hit::SettingOpt(1, 2)); // accent: magenta swatch
    assert_eq!(app.cfg.accent_color, "magenta");
    assert_eq!(app.palette().accent, crate::ui::theme::parse_color("magenta").unwrap());
    click(&mut app, |h| *h == Hit::SettingsTab(App::TAB_VOICE));
    assert!(matches!(&app.overlay, Overlay::Settings(s) if s.tab == App::TAB_VOICE));
    click(&mut app, |h| *h == Hit::AccountChip);
    assert!(matches!(app.overlay, Overlay::Accounts(_)));
    app.overlay = Overlay::None;
    // servers & channels
    click(&mut app, |h| *h == Hit::Guild(2));
    assert_eq!(app.active_guild.as_deref(), Some("200"));
    click(&mut app, |h| *h == Hit::Guild(1));
    let themes = app.chan_list.iter().position(|c| c.label() == "themes").unwrap();
    click(&mut app, |h| *h == Hit::Channel(themes));
    assert_eq!(app.active_channel.as_deref(), Some("111"));
    assert_eq!(app.focus, Focus::Input);
    click(&mut app, |h| *h == Hit::Channel(0));
    pump(&mut app, &mut rx).await;
    wait(&mut app, &mut rx, 300).await;
    // messages: click selects, second click opens the actions menu, right-click too
    let (x, y) = click(&mut app, |h| matches!(h, Hit::Message(_)));
    let Some(Hit::Message(i)) = app.hit_at(x, y) else { panic!() };
    assert_eq!((app.msg_sel, app.focus), (Some(i), Focus::Messages));
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
    assert!(matches!(&app.overlay, Overlay::Menu(m) if m.items.iter().any(|(l, _)| l == "↳ Reply")));
    click(&mut app, |h| *h == Hit::Row(0)); // "Reply"
    assert!(app.reply_to.is_some() && app.focus == Focus::Input);
    app.reply_to = None;
    screen(&app, 160, 45);
    let (x, y) = app.hits.borrow().iter().rev().find(|(_, h)| matches!(h, Hit::Message(_))).map(|(r, _)| (r.x, r.y)).unwrap();
    mouse(&mut app, MouseEventKind::Down(MouseButton::Right), x, y);
    assert!(matches!(app.overlay, Overlay::Menu(_)), "right-click = actions");
    app.overlay = Overlay::None;
    // wheel scrolls the chat (and loads history at the top)
    let chat = app.hits.borrow().iter().find(|(_, h)| *h == Hit::Pane(Pane::Chat)).map(|(r, _)| (r.x + 2, r.y + 2)).unwrap();
    app.msg_sel = None;
    mouse(&mut app, MouseEventKind::ScrollUp, chat.0, chat.1);
    let after_one = app.msg_sel.unwrap();
    mouse(&mut app, MouseEventKind::ScrollUp, chat.0, chat.1);
    assert!(app.msg_sel.unwrap() < after_one);
    mouse(&mut app, MouseEventKind::ScrollDown, chat.0, chat.1);
    assert_eq!(app.msg_sel, Some(after_one));
    // input box
    click(&mut app, |h| *h == Hit::Input);
    assert_eq!(app.focus, Focus::Input);
    // members → profile card with "send a DM"
    click(&mut app, |h| matches!(h, Hit::Member(id) if id == "3"));
    assert!(matches!(&app.overlay, Overlay::Menu(m) if m.items.iter().any(|(l, _)| l.contains("direct message"))));
    click(&mut app, |h| *h == Hit::Row(0));
    assert_eq!(app.active_channel.as_deref(), Some("900"), "existing DM with Alice opened");
    // images: click opens the viewer, the wheel zooms
    app.select_guild("100", true);
    pump(&mut app, &mut rx).await;
    screen(&app, 160, 45);
    wait(&mut app, &mut rx, 300).await;
    app.msg_sel = None;
    click(&mut app, |h| matches!(h, Hit::Media(_, _)));
    assert!(matches!(app.overlay, Overlay::Viewer(_)), "click on a picture opens it");
    mouse(&mut app, MouseEventKind::ScrollUp, 50, 10);
    mouse(&mut app, MouseEventKind::ScrollUp, 50, 10);
    let Overlay::Viewer(v) = &app.overlay else { panic!() };
    assert!(v.zoom > 1.4);
    assert!(screen(&app, 160, 45).contains("zoom 1.6×"));
    app.on_key(key(KeyCode::Esc));
    // dock hints are buttons too
    app.focus = Focus::Messages;
    click(&mut app, |h| *h == Hit::Key(KeyCode::Char('v')));
    assert!(matches!(app.overlay, Overlay::Voice(_)));
    // click a voice channel row → join; dock buttons toggle mic / sound / leave
    let lounge = app.voice_channels().iter().position(|c| c.id == "112").unwrap();
    click(&mut app, |h| *h == Hit::Row(lounge));
    pump(&mut app, &mut rx).await;
    assert_eq!(app.voice.as_ref().map(|v| v.channel_id.as_str()), Some("112"));
    app.overlay = Overlay::None;
    click(&mut app, |h| *h == Hit::VoiceBtn("mute"));
    assert!(app.voice.as_ref().unwrap().self_mute);
    click(&mut app, |h| *h == Hit::VoiceBtn("leave"));
    assert!(app.voice.is_none());
}

#[tokio::test]
async fn keyboard_top_bar_and_tab_shortcuts() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    app.on_key(key(KeyCode::Tab)); // input → top bar
    assert_eq!(app.focus, Focus::Bar);
    app.on_key(key(KeyCode::Right));
    app.on_key(key(KeyCode::Right));
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.overlay, Overlay::Accounts(_)));
    app.on_key(key(KeyCode::Esc));
    app.on_key(KeyEvent::new(KeyCode::Char('6'), KeyModifiers::ALT));
    assert!(matches!(&app.overlay, Overlay::Settings(s) if s.tab == App::TAB_AVATAR));
    app.on_key(KeyEvent::new(KeyCode::Char('7'), KeyModifiers::ALT));
    assert!(matches!(app.overlay, Overlay::Help));
    app.on_key(key(KeyCode::Esc));
    app.focus = Focus::Messages;
    app.on_key(key(KeyCode::Char('2')));
    assert!(matches!(app.overlay, Overlay::Voice(_)));
}

#[tokio::test]
async fn colours_accent_hex_border_and_nicks_are_saved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let (mut app, mut rx) = demo_app(Some(path.clone()));
    pump(&mut app, &mut rx).await;
    let before = app.palette();
    app.apply_setting("accent_hex", "12ab34").unwrap();
    assert_eq!(app.cfg.accent_color, "#12ab34");
    assert_eq!(app.palette().accent, ratatui::style::Color::Rgb(0x12, 0xab, 0x34));
    assert!(app.apply_setting("accent_hex", "#zzzzzz").is_err(), "bad hex refused");
    app.apply_setting("border", "accent").unwrap();
    assert_ne!(app.palette().border, before.border);
    app.apply_setting("nicks", "mono").unwrap();
    assert_eq!(app.nick("3"), app.palette().text);
    app.apply_setting("avatar_frame", "lime").unwrap();
    app.open_settings_at(App::TAB_COLOURS);
    let s = screen(&app, 160, 45);
    assert!(s.contains("preview") && s.contains("██") && s.contains("Custom accent"), "{s}");
    let t: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
    assert_eq!(t["colors"]["accent"].as_str(), Some("#12ab34"));
    assert_eq!(t["colors"]["border"].as_str(), Some("accent"));
    assert_eq!(t["colors"]["nicks"].as_str(), Some("mono"));
    assert_eq!(t["avatar"]["frame"].as_str(), Some("lime"));
    // reloading the file gives the same colours
    let cfg = crate::config::load(Some(&path), Some(std::path::Path::new("/nonexistent")), &HashMap::new()).unwrap();
    assert_eq!((cfg.accent_color.as_str(), cfg.nick_colors.as_str()), ("#12ab34", "mono"));
    app.overlay = Overlay::Settings(crate::app::Settings { tab: App::TAB_COLOURS, item: 6, editing: None });
    app.on_key(key(KeyCode::Enter)); // "Reset colours"
    assert_eq!((app.cfg.accent_color.as_str(), app.cfg.border_color.as_str()), ("theme", "theme"));
}

#[tokio::test]
async fn avatar_pick_preview_styles_and_upload() {
    let dir = tempfile::tempdir().unwrap();
    let pic = dir.path().join("me.png");
    std::fs::write(&pic, crate::media::demo_image(7, 64, 48, 1)).unwrap();
    let (mut app, mut rx) = demo_app(Some(dir.path().join("config.toml")));
    pump(&mut app, &mut rx).await;
    app.pick_avatar();
    let Overlay::Files(f) = &mut app.overlay else { panic!("file picker") };
    assert_eq!(f.purpose, crate::app::PickFor::Avatar);
    f.dir = dir.path().to_path_buf();
    f.entries = crate::app::list_dir(dir.path());
    f.sel = 0;
    screen(&app, 160, 45);
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.cfg.avatar_path, pic.display().to_string());
    assert!(matches!(&app.overlay, Overlay::Settings(s) if s.tab == App::TAB_AVATAR));
    screen(&app, 160, 45);
    wait(&mut app, &mut rx, 300).await;
    assert!(app.avatar_image().is_some(), "local avatar loaded");
    for style in ["photo", "pixel", "ascii", "initials"] {
        app.apply_setting("avatar_style", style).unwrap();
        let s = screen(&app, 160, 45);
        assert!(s.contains(&format!("preview · {style}")), "{style}:\n{s}");
    }
    app.apply_setting("avatar_style", "pixel").unwrap();
    assert!(screen(&app, 160, 45).contains('▀'), "pixel avatar drawn with half-blocks");
    app.overlay = Overlay::Settings(crate::app::Settings { tab: App::TAB_AVATAR, item: 1, editing: None });
    app.on_key(key(KeyCode::Enter)); // upload
    wait(&mut app, &mut rx, 300).await;
    assert_eq!(app.st.me.as_ref().and_then(|u| u.avatar.clone()).as_deref(), Some("demoavatar"));
    assert!(app.notices.iter().any(|n| n.text.contains("avatar updated")));
    // shown on the account card too
    app.overlay = Overlay::Accounts(0);
    assert!(screen(&app, 160, 45).contains("you"));
}

#[tokio::test]
async fn real_terminal_graphics_path_is_used_when_supported() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    screen(&app, 160, 45);
    wait(&mut app, &mut rx, 300).await;
    assert!(!app.graphics(), "no picker → colour half-blocks");
    let mut picker = ratatui_image::picker::Picker::halfblocks();
    picker.set_protocol_type(ratatui_image::picker::ProtocolType::Kitty);
    app.picker = Some(picker);
    assert!(app.graphics());
    screen(&app, 160, 45);
    assert!(app.gfx.borrow().keys().any(|k| k.starts_with("chat|")), "inline picture encoded for the terminal");
    let msg = app.messages().iter().find(|m| m.author.username == "bob" && !m.media().is_empty()).cloned().unwrap();
    app.open_media(&msg, 0);
    let s = screen(&app, 160, 45);
    assert!(s.contains("real pixels"), "{s}");
    app.apply_setting("images", "blocks").unwrap();
    assert!(!app.graphics(), "Settings can force half-blocks");
}

#[tokio::test]
async fn voice_server_handshake_and_fallback_without_audio() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cfg = Config { console_mode: "off".into(), voice_input: "none".into(), voice_output: "none".into(), ..Config::default() };
    let mut app = App::new(cfg, HashMap::new(), AccountStore::open(None), LocalState::open(None), tx, None);
    app.st.me = Some(crate::api::models::User { id: "1".into(), username: "me".into(), ..Default::default() });
    let ch = crate::api::models::Channel { id: "555".into(), name: Some("vc".into()), kind: 2, guild_id: Some("100".into()), ..Default::default() };
    app.join_voice(&ch);
    let v = app.voice.clone().unwrap();
    if !crate::voice::audio_built() {
        assert!(matches!(v.link, crate::voice::Link::Monitoring(_)));
        return;
    }
    assert!(!v.self_mute && v.link == crate::voice::Link::Joining, "real voice joins unmuted");
    let gw = |name: &str, d: serde_json::Value| AppEvent::Gw(crate::gateway::GwEvent::Dispatch(name.into(), d));
    app.on_event(gw("VOICE_SERVER_UPDATE", serde_json::json!({"guild_id": "100", "token": "t", "endpoint": "127.0.0.1:9"})));
    assert_eq!(app.voice.as_ref().unwrap().link, crate::voice::Link::Joining, "still needs our session id");
    app.on_event(gw("VOICE_STATE_UPDATE", serde_json::json!({"user_id": "1", "guild_id": "100", "channel_id": "555", "session_id": "sess"})));
    assert_eq!(app.voice.as_ref().unwrap().link, crate::voice::Link::Connecting);
    assert!(app.engine.live());
    // nothing listens on 127.0.0.1:9 → the connection fails → monitoring mode, no crash
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        while let Ok(ev) = rx.try_recv() {
            app.on_event(ev);
        }
        if matches!(app.voice.as_ref().map(|v| &v.link), Some(crate::voice::Link::Monitoring(_))) {
            break;
        }
    }
    let v = app.voice.clone().unwrap();
    assert!(matches!(v.link, crate::voice::Link::Monitoring(_)), "fell back: {:?}", v.link);
    assert!(v.self_mute && v.self_deaf);
    assert!(app.notices.iter().any(|n| n.error && n.text.contains("monitoring mode")));
    app.voice_action("leave");
    assert!(app.voice.is_none() && !app.engine.live());
}

#[tokio::test]
async fn hit_regions_follow_resizes_and_stay_on_screen() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    for (w, h) in [(160, 45), (80, 24), (60, 20), (220, 60), (100, 30)] {
        for ov in 0..4 {
            app.overlay = Overlay::None;
            match ov {
                1 => app.open_settings_at(App::TAB_COLOURS),
                2 => app.voice_menu(),
                3 => app.overlay = Overlay::Help,
                _ => {}
            }
            screen(&app, w, h);
            for (r, hit) in app.hits.borrow().iter() {
                assert!(r.x + r.width <= w && r.y + r.height <= h, "{hit:?} at {r:?} is off a {w}x{h} screen");
            }
        }
        // every visible top-bar tab is clickable at this size and opens its screen
        app.overlay = Overlay::None;
        screen(&app, w, h);
        let tabs: Vec<(u16, u16, usize)> = app.hits.borrow().iter().filter_map(|(r, h)| if let Hit::Tab(i) = h { Some((r.x, r.y, *i)) } else { None }).collect();
        assert!(tabs.len() >= 5, "tabs visible at {w}x{h}");
        for (x, y, i) in tabs {
            app.overlay = Overlay::None;
            screen(&app, w, h);
            mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
            assert_eq!(app.active_tab(), i, "tab {i} at {w}x{h}");
        }
        app.overlay = Overlay::None;
    }
}

#[tokio::test]
async fn wheel_scrolls_whatever_is_under_the_cursor() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    let at = |app: &App, pane: Pane| app.hits.borrow().iter().find(|(_, h)| *h == Hit::Pane(pane)).map(|(r, _)| (r.x + 2, r.y + 2)).unwrap();
    screen(&app, 160, 45);
    let (x, y) = at(&app, Pane::Channels);
    let before = app.chan_sel;
    mouse(&mut app, MouseEventKind::ScrollDown, x, y);
    assert!(app.chan_sel > before && app.focus == Focus::Channels, "channel list scrolled");
    screen(&app, 160, 45);
    let (x, y) = at(&app, Pane::Guilds);
    mouse(&mut app, MouseEventKind::ScrollDown, x, y);
    assert_eq!(app.guild_sel, 2);
    screen(&app, 160, 45);
    let (x, y) = at(&app, Pane::Members);
    mouse(&mut app, MouseEventKind::ScrollDown, x, y);
    assert_eq!(app.members_scroll, 3);
    screen(&app, 160, 45);
    let (x, y) = at(&app, Pane::Chat);
    mouse(&mut app, MouseEventKind::ScrollUp, x, y);
    assert!(app.msg_sel.is_some() && app.focus == Focus::Messages, "chat scrolled up");
    // dialogs: the wheel moves inside them
    app.open_settings();
    screen(&app, 160, 45);
    mouse(&mut app, MouseEventKind::ScrollDown, 50, 10);
    mouse(&mut app, MouseEventKind::ScrollDown, 50, 10);
    assert!(matches!(&app.overlay, Overlay::Settings(s) if s.item == 2));
    app.overlay = Overlay::Help;
    mouse(&mut app, MouseEventKind::ScrollDown, 50, 10);
    assert_eq!(app.help_scroll, 3);
    let top = screen(&app, 100, 24);
    app.help_scroll = 0;
    assert_ne!(screen(&app, 100, 24), top, "help scrolls when it doesn't fit");
}

#[test]
fn tidy_keeps_every_cell_as_wide_as_ratatui_thinks() {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
    buf.set_string(0, 0, "a\u{2764}\u{FE0F}b\u{1F44D}\u{1F3FD}c\u{1F468}\u{200D}\u{1F469}d", ratatui::style::Style::new());
    crate::ui::draw::tidy(&mut buf);
    let cells: Vec<&str> = (0..20).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(cells.iter().all(|c| !c.contains(['\u{FE0F}', '\u{200D}', '\u{1F3FD}'])), "{cells:?}");
    assert_eq!(&cells[..4], &["a", "\u{2764}", " ", "b"], "heart: base char + the freed cell is blanked");
    assert!(cells.contains(&"\u{1F44D}") && cells.contains(&"\u{1F468}"));
}

#[tokio::test]
async fn login_fits_small_windows_and_palette_is_static() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let cfg = Config { console_mode: "off".into(), ..Config::default() };
    let mut app = App::new(cfg, HashMap::new(), AccountStore::open(None), LocalState::open(None), tx, None);
    app.show_login("bad token");
    for (w, h) in [(60, 20), (80, 24), (120, 40)] {
        let s = screen(&app, w, h);
        assert!(s.contains("automates nothing"), "the ToS warning is complete at {w}x{h}:\n{s}");
        assert!(s.contains("bad token"), "the status/error stays visible at {w}x{h}:\n{s}");
    }
    let p0 = app.palette();
    app.tick = 7;
    assert_eq!(app.palette(), p0, "no animated colours");
}

// ----------------------------------------------------------------------------- screenshots
fn hex(c: ratatui::style::Color, default: &str) -> String {
    use ratatui::style::Color::*;
    match c {
        Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Black => "#000000".into(),
        Red | LightRed => "#ff5555".into(),
        Green | LightGreen => "#50fa7b".into(),
        Yellow | LightYellow => "#f1fa8c".into(),
        Blue | LightBlue => "#6272a4".into(),
        Magenta | LightMagenta => "#ff79c6".into(),
        Cyan | LightCyan => "#8be9fd".into(),
        Gray | DarkGray => "#888888".into(),
        White => "#ffffff".into(),
        _ => default.into(),
    }
}

fn svg(app: &App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| crate::ui::draw::draw(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    let (cw, ch) = (8.4f64, 17.0f64);
    let mut out = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{}' height='{}' font-family='Menlo,Consolas,DejaVu Sans Mono,monospace' font-size='14'><rect width='100%' height='100%' fill='#000000'/>",
        (w as f64 * cw) as u32, (h as f64 * ch) as u32
    );
    for y in 0..h {
        let mut x = 0;
        while x < w {
            let bg = hex(buf[(x, y)].bg, "#000000");
            let start = x;
            while x < w && hex(buf[(x, y)].bg, "#000000") == bg {
                x += 1;
            }
            if bg != "#000000" {
                out.push_str(&format!("<rect x='{:.1}' y='{:.1}' width='{:.1}' height='{ch}' fill='{bg}'/>", start as f64 * cw, y as f64 * ch, (x - start) as f64 * cw + 0.3));
            }
        }
        for x in 0..w {
            let c = &buf[(x, y)];
            let sym = c.symbol();
            if sym.trim().is_empty() {
                continue;
            }
            let esc = sym.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let bold = if c.modifier.contains(ratatui::style::Modifier::BOLD) { " font-weight='bold'" } else { "" };
            out.push_str(&format!("<text x='{:.1}' y='{:.1}' fill='{}'{bold}>{esc}</text>", x as f64 * cw, y as f64 * ch + 13.0, hex(c.fg, "#dddddd")));
        }
    }
    out.push_str("</svg>");
    out
}

/// `cargo test screenshots -- --ignored` regenerates docs/*.svg
#[tokio::test]
#[ignore]
async fn screenshots() {
    std::fs::create_dir_all("docs").unwrap();
    let shots: [(&str, &str, &str); 3] = [("theme-black", "black", "default"), ("theme-blue", "blue", "default"), ("theme-green", "green", "default")];
    for (name, theme, font) in shots {
        let (mut app, mut rx) = demo_app(None);
        app.cfg.theme = theme.into();
        app.cfg.font_style = font.into();
        pump(&mut app, &mut rx).await;
        screen(&app, 150, 42);
        wait(&mut app, &mut rx, 300).await;
        std::fs::write(format!("docs/{name}.svg"), svg(&app, 150, 42)).unwrap();
    }
    let (mut app, mut rx) = demo_app(None);
    app.cfg.theme = "blue".into();
    app.cfg.custom_status = ":coffee: hacking".into();
    pump(&mut app, &mut rx).await;
    screen(&app, 160, 46);
    wait(&mut app, &mut rx, 300).await;
    let lounge = app.st.channel("112").cloned().unwrap();
    app.open_channel(&lounge);
    app.command("reply 2 nice one :fire:");
    app.command("rot13 секретная шутка");
    wait(&mut app, &mut rx, 700).await;
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Up));
    app.on_key(key(KeyCode::Up));
    std::fs::write("docs/features.svg", svg(&app, 160, 46)).unwrap();
    app.open_settings();
    std::fs::write("docs/settings.svg", svg(&app, 160, 46)).unwrap();
    app.overlay = Overlay::Help;
    std::fs::write("docs/help.svg", svg(&app, 160, 46)).unwrap();
    app.cfg.accent_color = "magenta".into();
    app.open_settings_at(App::TAB_COLOURS);
    std::fs::write("docs/colours.svg", svg(&app, 160, 46)).unwrap();
    app.cfg.accent_color = "theme".into();
    app.open_settings_at(App::TAB_AVATAR);
    app.cfg.avatar_style = "pixel".into();
    std::fs::write("docs/avatar.svg", svg(&app, 160, 46)).unwrap();
    app.overlay = Overlay::None;
    app.voice_menu();
    app.tick = 0;
    app.on_tick();
    std::fs::write("docs/voice.svg", svg(&app, 160, 46)).unwrap();
    app.overlay = Overlay::None;
    let msg = app.messages().iter().find(|m| m.author.username == "carol").cloned().unwrap();
    app.open_media(&msg, 0);
    std::fs::write("docs/viewer.svg", svg(&app, 160, 46)).unwrap();
    for (name, font) in [("font-retro-ascii", "retro-ascii"), ("font-bold-headers", "bold-headers")] {
        let (mut app, mut rx) = demo_app(None);
        app.cfg.font_style = font.into();
        app.cfg.theme = if font == "retro-ascii" { "green".into() } else { "black".into() };
        pump(&mut app, &mut rx).await;
        std::fs::write(format!("docs/{name}.svg"), svg(&app, 150, 40)).unwrap();
    }
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut store = AccountStore::open(None);
    store.remember("1", "kaori", "Kaori", "0", "user.token-aaaaaaaaaaaaaaaaaaaa");
    store.remember("7", "alt", "Alt Account", "0", "user.token-bbbbbbbbbbbbbbbbbbbb");
    let cfg = Config { console_mode: "off".into(), font_style: "bold-headers".into(), ..Config::default() };
    let mut app = App::new(cfg, HashMap::new(), store, LocalState::open(None), tx, None);
    app.show_login("log in to your Discord account");
    std::fs::write("docs/login.svg", svg(&app, 130, 46)).unwrap();
}

/// `XXK_DUMP=dir cargo test dump_screens -- --ignored` writes text dumps of every screen/size.
#[tokio::test]
#[ignore]
async fn dump_screens() {
    let dir = std::env::var("XXK_DUMP").unwrap_or_else(|_| "target/screens".into());
    std::fs::create_dir_all(&dir).unwrap();
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    screen(&app, 160, 45);
    wait(&mut app, &mut rx, 300).await;
    let lounge = app.st.channel("112").cloned().unwrap();
    app.open_channel(&lounge);
    pump(&mut app, &mut rx).await;
    let msg = app.messages().iter().find(|m| m.author.username == "carol").cloned().unwrap();
    for (w, h) in [(60, 20), (80, 24), (100, 30), (120, 40), (220, 60)] {
        for ov in 0..11 {
            app.overlay = Overlay::None;
            match ov {
                1 => app.overlay = Overlay::Help,
                2 => app.overlay = Overlay::Accounts(0),
                3..=8 => app.open_settings_at(ov - 3),
                9 => app.voice_menu(),
                10 => app.open_media(&msg, 0),
                _ => {}
            }
            std::fs::write(format!("{dir}/{w}x{h}-{ov}.txt"), screen(&app, w, h)).unwrap();
        }
    }
    app.overlay = Overlay::None;
    app.show_login("log in");
    for (w, h) in [(60, 20), (80, 24), (120, 40)] {
        std::fs::write(format!("{dir}/{w}x{h}-login.txt"), screen(&app, w, h)).unwrap();
    }
}
