//! End-to-end UI tests: render into ratatui's TestBackend, press keys, pump backend events.

use std::collections::HashMap;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::accounts::AccountStore;
use crate::app::{App, Focus, Overlay};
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
    assert!(labels.contains(&"↩ Reply") && labels.iter().any(|l| l.starts_with("🖼 Open image")) && labels.contains(&"★ Bookmark"));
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
    app.on_key(key(KeyCode::Right)); // Chat & media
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
    app.on_key(key(KeyCode::Right));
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
async fn voice_monitoring_controls() {
    let (mut app, mut rx) = demo_app(None);
    pump(&mut app, &mut rx).await;
    let lounge = app.st.channel("112").cloned().unwrap();
    app.open_channel(&lounge);
    pump(&mut app, &mut rx).await;
    assert!(app.voice.is_some());
    assert_eq!(app.st.roster.in_channel("112").len(), 3, "you joined");
    let s = screen(&app, 160, 45);
    assert!(s.contains("VOICE") && s.contains("Mic: off") && s.contains("monitoring mode"));
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Char('m')));
    pump(&mut app, &mut rx).await;
    let v = app.voice.clone().unwrap();
    assert!(!v.self_mute && !v.self_deaf);
    assert!(app.st.roster.in_channel("112").iter().any(|s| s.user_id == "1" && !s.self_mute));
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
