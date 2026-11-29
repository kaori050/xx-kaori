//! XX Kaori — your Discord account in the terminal.
#![allow(clippy::result_large_err, clippy::large_enum_variant)]

mod accounts;
mod api;
mod app;
mod captcha;
mod config;
mod crypto;
mod demo;
mod extras;
mod gateway;
mod media;
mod net;
mod state;
mod ui;
mod voice;

use std::collections::HashMap;
use std::io::{Write, stdout};
use std::path::PathBuf;
use std::time::Duration;

use clap::Parser;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event, EventStream, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use futures_util::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::accounts::AccountStore;
use crate::app::{App, Overlay};
use crate::extras::LocalState;
use crate::net::AppEvent;

#[derive(Parser, Debug)]
#[command(name = "xx-kaori", version, about = "XX Kaori — your Discord account in the terminal (no telemetry)")]
struct Cli {
    /// Offline demo: fake servers, DMs, voice, images — zero network access
    #[arg(long)]
    demo: bool,
    /// Print the effective configuration (token redacted) and exit
    #[arg(long)]
    check: bool,
    /// Path to config.toml (default: ./config.toml, then ~/.config/xx-kaori/config.toml)
    #[arg(long)]
    config: Option<PathBuf>,
    /// Path to a .env file (default: ./.env)
    #[arg(long)]
    env_file: Option<PathBuf>,
    /// black | blue | green
    #[arg(long)]
    theme: Option<String>,
    /// default | bold-headers | nerd-icons | retro-ascii
    #[arg(long)]
    font: Option<String>,
    /// Override API_BASE_URL for this run
    #[arg(long)]
    api_url: Option<String>,
    /// Override the gateway URL for this run ("auto" = ask API_BASE_URL)
    #[arg(long)]
    gateway_url: Option<String>,
    /// Print a font config snippet for your terminal (kitty, foot, alacritty, wezterm, ghostty, iterm2, windows-terminal)
    #[arg(long, num_args = 0..=1, default_missing_value = "auto")]
    font_snippet: Option<String>,
    /// Forget all saved accounts on this machine and exit
    #[arg(long)]
    logout: bool,
}

fn restore_terminal() {
    let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
    let _ = disable_raw_mode();
    let _ = execute!(stdout(), LeaveAlternateScreen, DisableBracketedPaste, DisableMouseCapture, crossterm::cursor::Show);
}

fn main() {
    let cli = Cli::parse();
    let env: HashMap<String, String> = std::env::vars().collect();
    let mut cfg = match config::load(cli.config.as_deref(), cli.env_file.as_deref(), &env) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("xx-kaori: config error: {e}");
            std::process::exit(2);
        }
    };
    if let Some(v) = cli.api_url {
        cfg.api_base_url = v.trim_end_matches('/').into();
    }
    if let Some(v) = cli.gateway_url {
        cfg.gateway_url = v;
    }
    if let Some(v) = cli.theme {
        cfg.theme = v;
    }
    if let Some(v) = cli.font {
        cfg.font_style = ui::fonts::style(&v).name.into();
        if ui::fonts::style(&v).name == "default" && v != "default" {
            eprintln!("xx-kaori: unknown font style {v:?}");
            std::process::exit(2);
        }
    }
    if let Err(e) = cfg.validate() {
        eprintln!("xx-kaori: config error: {e}");
        std::process::exit(2);
    }
    let dir = config::config_dir(&env);
    let accounts_path = dir.join("accounts.json");

    if let Some(t) = cli.font_snippet {
        let target = if t == "auto" { ui::fonts::detect_terminal(&env).map(String::from) } else { Some(t) };
        let Some(target) = target else {
            eprintln!("xx-kaori: terminal not detected; pass one of: {}", ui::fonts::TERMINALS.join(", "));
            std::process::exit(2);
        };
        match ui::fonts::snippet(&target, &cfg.terminal_font_family, cfg.terminal_font_size) {
            Ok((name, text, how)) => {
                print!("{text}");
                eprintln!("# → save as {name}: {how}");
                return;
            }
            Err(e) => {
                eprintln!("xx-kaori: {e}");
                std::process::exit(2);
            }
        }
    }
    if cli.logout {
        let mut store = AccountStore::open(Some(accounts_path.clone()));
        let n = store.accounts.len();
        for id in store.accounts.iter().map(|a| a.user_id.clone()).collect::<Vec<_>>() {
            store.forget(&id);
        }
        println!("xx-kaori: forgot {n} saved account(s) in {}", accounts_path.display());
        return;
    }
    if cli.check {
        let store = AccountStore::open(Some(accounts_path.clone()));
        println!("API_BASE_URL       = {}", cfg.api_base_url);
        println!("GATEWAY_URL        = {}{}", cfg.gateway_url, if cfg.gateway_auto() { "  (asked from API_BASE_URL/gateway at login)" } else { "" });
        println!("TELEMETRY_ENABLED  = {}", cfg.telemetry_enabled);
        println!("STRICT_API_ONLY    = {}", cfg.strict_api_only);
        println!("allowed hosts      = {}{}", cfg.api_host(), if cfg.gateway_auto() { " + gateway host announced by it".to_string() } else { format!(", {}", cfg.gateway_host()) });
        println!("media CDN          = {}", if cfg.media_enabled() { cfg.media_hosts.join(", ") } else { "off".into() });
        println!("account            = {}", store.current().map(|a| format!("{} (id {}, token {})", a.handle(), a.user_id, a.masked_token())).unwrap_or_else(|| "not logged in — the login screen will open".into()));
        println!("saved accounts     = {} in {}", store.accounts.len(), accounts_path.display());
        println!("token override     = {}", if cfg.token.is_empty() { "none" } else { "DISCORD_TOKEN set" });
        println!("theme / font       = {} / {}", cfg.theme, cfg.font_style);
        println!("config file        = {}", cfg.config_path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "-".into()));
        return;
    }

    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("xx-kaori: cannot start the runtime: {e}");
            std::process::exit(1);
        }
    };
    let demo = cli.demo;
    let code = rt.block_on(async move {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AccountStore::open(if demo { None } else { Some(accounts_path) });
        if !demo {
            let legacy = env.get("XDG_DATA_HOME").filter(|s| !s.is_empty()).map(PathBuf::from)
                .or_else(|| env.get("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
                .map(|d| d.join("xx-kaori").join("session.json"));
            if let Some(l) = legacy {
                store.import_legacy(&l);
            }
        }
        let local = LocalState::open(if demo { None } else { Some(dir.join("state.json")) });
        let cache = if demo { None } else { Some(config::cache_dir(&env)) };
        let mut app = App::new(cfg, env, store, local, tx, cache);
        app.start(demo);
        run(app, rx).await
    });
    std::process::exit(code);
}

async fn run(mut app: App, mut rx: tokio::sync::mpsc::UnboundedReceiver<AppEvent>) -> i32 {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));
    if let Err(e) = enable_raw_mode().and_then(|_| execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste, EnableMouseCapture)) {
        eprintln!("xx-kaori: this terminal can't run a TUI: {e}");
        return 1;
    }
    let mut terminal = match Terminal::new(CrosstermBackend::new(stdout())) {
        Ok(t) => t,
        Err(e) => {
            restore_terminal();
            eprintln!("xx-kaori: {e}");
            return 1;
        }
    };
    // first frame right away; then ask the terminal what it can do (graphics, key releases)
    let _ = terminal.draw(|f| ui::draw::draw(f, &app));
    // Real graphics (Kitty / Sixel / iTerm2) if the terminal answers the query; else half-blocks.
    // Must run before we start reading terminal events.
    if !app.console && app.cfg.images == "auto" {
        let opts = ratatui_image::picker::cap_parser::QueryStdioOptions { timeout: Duration::from_millis(600), ..Default::default() };
        app.picker = ratatui_image::picker::Picker::from_query_stdio_with_options(opts).ok();
    }
    // Key-release events (true push-to-talk) where the terminal supports them (kitty protocol).
    if crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false)
        && execute!(stdout(), PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::REPORT_EVENT_TYPES | KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)).is_ok() {
            app.key_release = true;
        }
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut dirty = true;
    loop {
        if dirty {
            if terminal.draw(|f| ui::draw::draw(f, &app)).is_err() {
                break;
            }
            dirty = false;
            if app.bell_pending {
                app.bell_pending = false;
                let _ = stdout().write_all(b"\x07").and_then(|_| stdout().flush());
            }
        }
        if app.quit {
            break;
        }
        if let Some((proto, _, _)) = app.hq_request.take() {
            if let Overlay::Viewer(v) = &app.overlay {
                let frame = v.decoded.frames[v.frame % v.decoded.frames.len()].clone();
                let size = terminal.size().unwrap_or_default();
                let esc = media::graphics_escape(&proto, &frame, size.width.saturating_sub(2), size.height.saturating_sub(3));
                let _ = execute!(stdout(), LeaveAlternateScreen);
                let _ = stdout().write_all(format!("\x1b[2J\x1b[H{esc}\r\n\r\n{} — press any key to go back", v.media.filename).as_bytes());
                let _ = stdout().flush();
                while let Some(Ok(ev)) = events.next().await {
                    if matches!(ev, Event::Key(_)) {
                        break;
                    }
                }
                let _ = execute!(stdout(), EnterAlternateScreen);
                let _ = terminal.clear();
                dirty = true;
            }
            continue;
        }
        tokio::select! {
            ev = events.next() => {
                match ev {
                    Some(Ok(Event::Key(k))) => app.on_key_event(k),
                    Some(Ok(Event::Paste(text))) => app.on_paste(&text),
                    Some(Ok(Event::Mouse(m))) => {
                        if matches!(m.kind, crossterm::event::MouseEventKind::Moved | crossterm::event::MouseEventKind::Drag(_)) {
                            continue;
                        }
                        app.on_mouse(m);
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                }
                dirty = true;
            }
            Some(ev) = rx.recv() => {
                if let AppEvent::Captcha(req) = ev {
                    let helper = if app.demo { None } else { captcha::start_helper(req.challenge.clone(), req.action.clone(), app.cfg.captcha_helper_port).await.ok() };
                    app.show_captcha(req, helper);
                } else {
                    app.on_event(ev);
                }
                dirty = true;
            }
            _ = tick.tick() => {
                app.on_tick();
                // animations / typing expiry / clock: redraw a few times per second;
                // live meters (voice, mic test) want ~10 fps
                let live_audio = app.voice.is_some() || app.engine.testing();
                if app.tick.is_multiple_of(3) || live_audio || matches!(app.overlay, Overlay::Viewer(_)) { dirty = true; }
            }
        }
    }
    app.leave_voice_quietly();
    if let Some(n) = app.net.as_mut() {
        n.stop();
    }
    restore_terminal();
    0
}
