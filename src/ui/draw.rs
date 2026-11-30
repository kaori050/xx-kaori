//! Rendering. Only the visible part of the chat is laid out each frame.
//!
//! Every interactive thing that gets drawn also registers a mouse region in `app.hits`
//! (later regions sit on top), so hit-testing always matches exactly what's on screen.

use crossterm::event::KeyCode;
use crossterm::event::KeyCode as K;
use image::{DynamicImage, RgbImage};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Margin, Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui_image::{Image, Resize};
use unicode_width::UnicodeWidthStr;

use crate::api::models::{DM_GUILD, Message};
use crate::app::{App, Focus, HELP_KEYS, Hit, Overlay, Pane, SettingKind, TABS};
use crate::extras;
use crate::media;
use crate::ui::fonts::{self, FontStyle};
use crate::ui::theme::{self, Palette, status_color};
use crate::voice::shared::meter;
use crate::voice::{self, Link};

/// The "click outside closes it" region: everything but the top bar, which stays usable.
fn backdrop(app: &App, area: Rect) {
    let r = if app.login.is_none() { Rect { y: area.y + 1, height: area.height.saturating_sub(1), ..area } } else { area };
    hit(app, r, Hit::Backdrop);
}

fn hit(app: &App, r: Rect, h: Hit) {
    if r.width > 0 && r.height > 0 {
        app.hits.borrow_mut().push((r, h));
    }
}

fn block<'a>(p: &Palette, f: &FontStyle, title: String, focused: bool) -> Block<'a> {
    let color = if focused { p.border_focus } else { p.border };
    let mut title_style = Style::new().fg(if focused { p.accent } else { p.muted });
    if f.bold || focused {
        title_style = title_style.add_modifier(Modifier::BOLD);
    }
    Block::new()
        .borders(Borders::ALL)
        .border_set(f.border)
        .border_style(Style::new().fg(color))
        .title(Span::styled(format!(" {} ", f.title(&title)), title_style))
        .style(Style::new().bg(p.surface).fg(p.text))
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2)).max(10);
    let h = h.min(area.height.saturating_sub(2)).max(5);
    Rect { x: area.x + (area.width.saturating_sub(w)) / 2, y: area.y + (area.height.saturating_sub(h)) / 2, width: w, height: h }
}

/// One row of spans, each optionally clickable. Returns the x after the last span.
fn row(f: &mut Frame, app: &App, area: Rect, items: Vec<(Span<'static>, Option<Hit>)>) -> u16 {
    let mut x = area.x;
    let end = area.x + area.width;
    let mut spans = vec![];
    for (s, h) in items {
        let w = (s.width() as u16).min(end.saturating_sub(x));
        if w == 0 {
            break;
        }
        if let Some(h) = h {
            hit(app, Rect { x, y: area.y, width: w, height: 1 }, h);
        }
        x += w;
        spans.push(s);
    }
    f.render_widget(Paragraph::new(Line::from(spans)), Rect { height: 1, ..area });
    x
}

/// Wrap styled spans to `width` cells (char-level, word-aware where possible).
pub fn wrap(spans: Vec<Span<'static>>, width: usize, indent: usize) -> Vec<Line<'static>> {
    let width = width.max(4);
    let mut lines: Vec<Vec<Span<'static>>> = vec![vec![]];
    let mut col = 0usize;
    for span in spans {
        let style = span.style;
        let mut buf = String::new();
        for ch in span.content.chars().flat_map(|c| if c == '\t' { vec![' '; 4] } else { vec![c] }) {
            if ch == '\n' {
                if !buf.is_empty()
                    && let Some(l) = lines.last_mut() {
                        l.push(Span::styled(std::mem::take(&mut buf), style));
                    }
                lines.push(vec![Span::raw(" ".repeat(indent))]);
                col = indent;
                continue;
            }
            let w = UnicodeWidthStr::width(ch.to_string().as_str());
            if col + w > width {
                let cut = buf.rfind(' ').filter(|i| *i > 0 && buf.len() - i < 20);
                let carry = match cut {
                    Some(i) => {
                        let rest = buf[i + 1..].to_string();
                        buf.truncate(i);
                        rest
                    }
                    None => String::new(),
                };
                if let Some(l) = lines.last_mut() {
                    l.push(Span::styled(std::mem::take(&mut buf), style));
                }
                lines.push(vec![Span::raw(" ".repeat(indent))]);
                col = indent + UnicodeWidthStr::width(carry.as_str());
                buf = carry;
            }
            buf.push(ch);
            col += w;
        }
        if !buf.is_empty()
            && let Some(l) = lines.last_mut() {
                l.push(Span::styled(buf, style));
            }
    }
    lines.into_iter().map(Line::from).collect()
}

fn badge_spans(app: &App, p: &Palette) -> Vec<Span<'static>> {
    let mut out = vec![];
    for (i, b) in app.cfg.badges.iter().enumerate() {
        let label = if app.ascii() { format!("[{b}]") } else { format!(" {b} ") };
        // static colours (no per-frame animation - it only made the screen flicker)
        let style = match extras::badge_style(b) {
            "rainbow" if !app.console => {
                let (r, g, bl) = extras::hsv(0.08 + i as f64 * 0.3, 0.55, 0.95);
                Style::new().fg(Color::Black).bg(Color::Rgb(r, g, bl)).add_modifier(Modifier::BOLD)
            }
            "pulse" if !app.console => Style::new().fg(p.bg).bg(p.accent2).add_modifier(Modifier::BOLD),
            _ => Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD),
        };
        out.push(Span::raw(" "));
        out.push(Span::styled(label, style));
    }
    out
}

// ----------------------------------------------------------------------------- pictures
/// Draw a real picture with the terminal's graphics protocol (Kitty / Sixel / iTerm2).
/// Returns false when there's no graphics support, so callers fall back to half-blocks.
fn picture(f: &mut Frame, app: &App, area: Rect, key: &str, img: &RgbImage) -> bool {
    let Some(picker) = app.picker.as_ref().filter(|_| app.graphics()) else { return false };
    if area.width == 0 || area.height == 0 {
        return false;
    }
    let key = format!("{key}|{}x{}", area.width, area.height);
    let mut cache = app.gfx.borrow_mut();
    if !cache.contains_key(&key) {
        if cache.len() >= 32 {
            cache.clear();
        }
        match picker.new_protocol(DynamicImage::ImageRgb8(img.clone()), Size::new(area.width, area.height), Resize::Fit(None)) {
            Ok(p) => {
                cache.insert(key.clone(), p);
            }
            Err(_) => return false,
        }
    }
    match cache.get(&key) {
        Some(p) => {
            let sz = p.size();
            // centre inside the area; clear the cells underneath first
            let r = Rect { x: area.x + area.width.saturating_sub(sz.width) / 2, y: area.y, width: sz.width.min(area.width), height: sz.height.min(area.height) };
            f.render_widget(Clear, area);
            f.render_widget(Image::new(p), r);
            true
        }
        None => false,
    }
}

/// Half-block (or ASCII) lines for an image, fitting `cols`×`rows` cells.
fn blocks(app: &App, img: &RgbImage, cols: u16, rows: u16) -> Vec<Line<'static>> {
    if app.cfg.images == "ascii" || app.console {
        let p = app.palette();
        media::ascii(img, cols, rows).into_iter().map(|s| Line::from(Span::styled(s, Style::new().fg(p.text)))).collect()
    } else {
        media::halfblock(img, cols, rows)
    }
}

/// My avatar as an image: local file / Discord avatar, else a pixel identicon.
fn avatar_rgb(app: &App, px: u32) -> RgbImage {
    let p = app.palette();
    if app.cfg.avatar_style != "initials"
        && let Some(d) = app.avatar_image() {
            let img = media::square_png(&d.frames[0], 256).ok().and_then(|b| image::load_from_memory(&b).ok()).map(|i| i.to_rgb8()).unwrap_or_else(|| d.frames[0].clone());
            if app.cfg.avatar_style == "pixel" {
                let small = image::imageops::resize(&img, 12, 12, image::imageops::FilterType::Triangle);
                return image::imageops::resize(&small, px, px, image::imageops::FilterType::Nearest);
            }
            return img;
        }
    let id = app.st.me_id();
    media::identicon(if id.is_empty() { "xx" } else { &id }, theme::to_rgb(app.nick(&id)), theme::to_rgb(p.panel), px)
}

fn frame_colour(app: &App) -> Color {
    let p = app.palette();
    if app.cfg.avatar_frame == "accent" { p.accent } else { theme::parse_color(&app.cfg.avatar_frame).unwrap_or(p.accent) }
}

/// A framed avatar card in `area` (style: photo / pixel / ascii / initials).
fn draw_avatar(f: &mut Frame, app: &App, area: Rect, title: &str) {
    let p = app.palette();
    let b = Block::new().borders(Borders::ALL).border_set(app.font().border).border_style(Style::new().fg(frame_colour(app))).title(Span::styled(format!(" {title} "), Style::new().fg(frame_colour(app)).add_modifier(Modifier::BOLD))).style(Style::new().bg(p.panel));
    let inner = b.inner(area);
    f.render_widget(b, area);
    if inner.width < 2 || inner.height < 1 {
        return;
    }
    if app.cfg.avatar_style == "initials" {
        let me = app.st.me.as_ref().map(|u| u.display().to_string()).unwrap_or_else(|| "?".into());
        let ini: String = me.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase();
        let y = inner.y + inner.height / 2;
        f.render_widget(Paragraph::new(Span::styled(format!(" {ini} "), Style::new().fg(p.bg).bg(frame_colour(app)).add_modifier(Modifier::BOLD))).alignment(Alignment::Center), Rect { y, height: 1, ..inner });
        return;
    }
    let img = avatar_rgb(app, 96);
    let key = format!("avatar|{}|{}|{}", app.cfg.avatar_path, app.cfg.avatar_style, app.st.me.as_ref().and_then(|u| u.avatar.clone()).unwrap_or_default());
    if app.cfg.avatar_style == "photo" && picture(f, app, inner, &key, &img) {
        return;
    }
    let lines = if app.cfg.avatar_style == "ascii" {
        media::ascii(&img, inner.width, inner.height).into_iter().map(|s| Line::from(Span::styled(s, Style::new().fg(frame_colour(app))))).collect()
    } else {
        media::halfblock(&img, inner.width, inner.height)
    };
    let w = lines.first().map(|l| l.width()).unwrap_or(0) as u16;
    f.render_widget(Paragraph::new(lines), Rect { x: inner.x + inner.width.saturating_sub(w) / 2, width: w.min(inner.width), ..inner });
}

// ----------------------------------------------------------------------------- main
pub fn draw(f: &mut Frame, app: &App) {
    app.hits.borrow_mut().clear();
    let p = app.palette();
    let area = f.area();
    f.render_widget(Block::new().style(Style::new().bg(p.bg).fg(p.text)), area);
    if let Some(l) = &app.login {
        draw_login(f, app, l, area);
        draw_overlay(f, app, area);
        tidy(f.buffer_mut());
        return;
    }
    let dock_h = if app.voice.is_some() { 3 } else { 2 };
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(5), Constraint::Length(dock_h)]).split(area);
    draw_topbar(f, app, rows[0]);
    let w = area.width;
    let mut cons = vec![];
    let show_guilds = w >= 100;
    let show_channels = w >= 70;
    let show_members = app.show_members && w >= 130;
    if show_guilds {
        cons.push(Constraint::Length(22));
    }
    if show_channels {
        cons.push(Constraint::Length(28));
    }
    cons.push(Constraint::Min(30));
    if show_members {
        cons.push(Constraint::Length(26));
    }
    let cols = Layout::horizontal(cons).split(rows[1]);
    let mut i = 0;
    if show_guilds {
        draw_guilds(f, app, cols[i]);
        i += 1;
    }
    if show_channels {
        draw_channels(f, app, cols[i]);
        i += 1;
    }
    draw_chat(f, app, cols[i]);
    i += 1;
    if show_members {
        draw_members(f, app, cols[i]);
    }
    draw_dock(f, app, rows[2]);
    draw_overlay(f, app, area);
    tidy(f.buffer_mut());
}

/// Characters that make terminals and ratatui disagree about how wide a cell is:
/// emoji variation selectors, zero-width joiners, keycaps, skin tones, tag sequences.
fn is_width_modifier(c: char) -> bool {
    matches!(c, '\u{FE0E}' | '\u{FE0F}' | '\u{200D}' | '\u{20E3}' | '\u{1F3FB}'..='\u{1F3FF}' | '\u{E0020}'..='\u{E007F}')
}

/// Last pass over the frame: reduce such clusters to their base character, so every cell is
/// exactly as wide as ratatui thinks. Otherwise one emoji shifts the rest of the line and
/// leaves stale text behind after the next redraw.
pub fn tidy(buf: &mut Buffer) {
    let area = buf.area;
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let sym = buf[(x, y)].symbol();
            if sym.chars().count() < 2 || !sym.chars().any(is_width_modifier) {
                continue;
            }
            let old_w = UnicodeWidthStr::width(sym);
            let base: String = sym.chars().take(1).collect();
            let new_w = UnicodeWidthStr::width(base.as_str());
            buf[(x, y)].set_symbol(&base);
            if old_w > new_w && x + 1 < area.right() {
                buf[(x + 1, y)].set_symbol(" ");
            }
        }
    }
}

/// Logo · account chip · tabs · live status. Every part is clickable.
fn draw_topbar(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let font = app.font();
    f.render_widget(Block::new().style(Style::new().bg(p.panel)), area);
    let narrow = area.width < 120;
    let mut items: Vec<(Span<'static>, Option<Hit>)> = vec![];
    let logo = if app.ascii() { " XX KAORI " } else { " ◆ XX KAORI " };
    items.push((Span::styled(logo, Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD)), Some(Hit::Tab(0))));
    items.push((Span::raw(" "), None));
    // account chip: avatar dot · name · presence · swap
    let me = app.st.me.as_ref().map(|u| u.display().to_string()).unwrap_or_else(|| "...".into());
    let online = app.status == "online" || app.status.starts_with("demo");
    let dot_color = if online { status_color(&p, &app.presence) } else { p.warning };
    let ini: String = me.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase();
    let chip_bg = theme::mix(p.panel, frame_colour(app), 0.85);
    items.push((Span::styled(format!(" {} ", if ini.is_empty() { "?".into() } else { ini }), Style::new().fg(p.bg).bg(chip_bg).add_modifier(Modifier::BOLD)), Some(Hit::AccountChip)));
    items.push((Span::styled(format!(" {} ", font.symbols.online), Style::new().fg(dot_color).bg(p.panel)), Some(Hit::AccountChip)));
    items.push((Span::styled(me, Style::new().fg(p.text).add_modifier(Modifier::BOLD)), Some(Hit::AccountChip)));
    let n = app.accounts.accounts.len();
    let swap = if app.ascii() { " <> " } else { " ⇄ " };
    items.push((Span::styled(if n > 1 { format!("{swap}{n} ") } else { swap.into() }, Style::new().fg(p.accent2)), Some(Hit::AccountChip)));
    items.push((Span::styled("│", Style::new().fg(p.border)), None));
    // tabs
    let active = app.active_tab();
    for (i, (label, short)) in TABS.iter().enumerate() {
        let text = if narrow { format!(" {} {short} ", i + 1) } else { format!(" {} {label} ", i + 1) };
        let mut st = Style::new().fg(p.muted);
        if i == active {
            st = Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD);
        } else if app.focus == Focus::Bar && i == app.bar_sel {
            st = Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        }
        if i == 1 && app.voice.is_some() && i != active {
            st = st.fg(p.success).add_modifier(Modifier::BOLD);
        }
        items.push((Span::styled(text, st), Some(Hit::Tab(i))));
    }
    let x = row(f, app, area, items);
    // right side: voice + connection
    let mut right: Vec<(Span<'static>, Option<Hit>)> = vec![];
    if let Some(v) = &app.voice {
        let speaking = app.engine.shared.transmitting();
        let icon = if app.ascii() { "VC" } else if speaking { "◉" } else { "♪" };
        right.push((Span::styled(format!(" {icon} {} ", v.channel_name), Style::new().fg(if speaking { p.bg } else { p.success }).bg(if speaking { p.success } else { p.panel }).add_modifier(Modifier::BOLD)), Some(Hit::Tab(1))));
    }
    if area.width >= 150 {
        right.extend(badge_spans(app, &p).into_iter().map(|s| (s, None)));
        if !app.cfg.custom_status.is_empty() {
            right.push((Span::styled(format!("  '{}'", extras::expand(&app.cfg.custom_status, app.ascii())), Style::new().fg(p.muted).add_modifier(Modifier::ITALIC)), None));
        }
    }
    let place = match (&app.active_guild, &app.active_channel) {
        (Some(g), Some(c)) if !narrow => format!(" {} › {} ", app.guild_name(g), app.st.channel(c).map(|c| c.label()).unwrap_or_default()),
        _ => String::new(),
    };
    right.push((Span::styled(place, Style::new().fg(p.muted)), None));
    right.push((Span::styled(format!(" {} ", app.status), Style::new().fg(if online { p.success } else { p.warning })), None));
    let rw: u16 = right.iter().map(|(s, _)| s.width() as u16).sum();
    let rx = (area.x + area.width).saturating_sub(rw);
    if rx > x + 1 {
        row(f, app, Rect { x: rx, width: rw, ..area }, right);
    }
}

fn draw_guilds(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let font = app.font();
    hit(app, area, Hit::Pane(Pane::Guilds));
    let b = block(&p, &font, "Servers".into(), app.focus == Focus::Guilds);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let hot: Vec<String> = app.st.mentions.iter().filter_map(|c| app.st.channel(c)).map(|c| c.guild()).collect();
    let unread: Vec<String> = app.st.unread.iter().filter_map(|c| app.st.channel(c)).map(|c| c.guild()).collect();
    let ids = app.guild_ids();
    let skip = app.guild_sel.saturating_sub(inner.height.saturating_sub(1) as usize);
    let mut lines = vec![];
    for (i, g) in ids.iter().enumerate().skip(skip).take(inner.height as usize) {
        let icon = if g == DM_GUILD { font.symbols.dm } else { font.symbols.guild };
        let active = app.active_guild.as_deref() == Some(g.as_str());
        let mut name = format!("{} {icon} {}", if active { "▌" } else { " " }, app.guild_name(g));
        if hot.contains(g) {
            name.push_str(" (!)");
        } else if unread.contains(g) {
            name.push_str(&format!(" {}", font.symbols.unread));
        }
        let mut st = Style::new().fg(if active || unread.contains(g) { p.text } else { p.muted });
        if active {
            st = st.add_modifier(Modifier::BOLD).fg(p.accent);
        }
        if hot.contains(g) {
            st = st.fg(p.mention);
        }
        if i == app.guild_sel && app.focus == Focus::Guilds {
            st = st.bg(p.select_bg).fg(p.select_fg);
        }
        hit(app, Rect { x: inner.x, y: inner.y + (i - skip) as u16, width: inner.width, height: 1 }, Hit::Guild(i));
        lines.push(Line::from(Span::styled(name, st)));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_channels(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let font = app.font();
    hit(app, area, Hit::Pane(Pane::Channels));
    let title = app.active_guild.as_ref().map(|g| app.guild_name(g)).unwrap_or_else(|| "Channels".into());
    let b = block(&p, &font, title, app.focus == Focus::Channels);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let sy = &font.symbols;
    let mut lines: Vec<(Line, Option<usize>)> = vec![];
    let mut sel_line = 0;
    for (i, c) in app.chan_list.iter().enumerate() {
        if i == app.chan_sel {
            sel_line = lines.len();
        }
        if c.is_category() {
            lines.push((Line::from(Span::styled(format!("{} {}", sy.category, c.label().to_uppercase()), Style::new().fg(p.muted).add_modifier(Modifier::ITALIC))), None));
            continue;
        }
        let prefix = if c.is_voice() { sy.voice } else if c.is_thread() { sy.thread } else if c.is_group_dm() { sy.group } else if c.is_dm() { sy.dm } else { sy.text };
        let indent = if c.is_thread() { "    " } else if c.parent_id.is_some() { "  " } else { "" };
        let unread = app.st.unread.contains(&c.id);
        let mention = app.st.mentions.contains(&c.id);
        let active = app.active_channel.as_deref() == Some(c.id.as_str()) || app.voice.as_ref().is_some_and(|v| v.channel_id == c.id);
        let roster = app.st.roster.in_channel(&c.id);
        let mut label = format!("{indent}{prefix} {}", c.label());
        if !roster.is_empty() {
            label.push_str(&format!(" ({})", roster.len()));
        }
        if mention {
            label.push_str(" (!)");
        } else if unread {
            label.push_str(&format!(" {}", sy.unread));
        }
        let mut st = Style::new().fg(if active || unread { p.text } else { p.muted });
        if active || unread {
            st = st.add_modifier(Modifier::BOLD);
        }
        if mention {
            st = st.fg(p.mention);
        }
        if active {
            st = st.fg(p.accent);
        }
        if i == app.chan_sel && app.focus == Focus::Channels {
            st = st.bg(p.select_bg).fg(p.select_fg);
        }
        lines.push((Line::from(Span::styled(label, st)), Some(i)));
        for v in roster {
            let speaking = app.engine.shared.is_speaking(&v.user_id) || (v.user_id == app.st.me_id() && app.engine.shared.transmitting());
            let flags = v.flags();
            let flags = if app.ascii() { flags.replace("deafened", "deaf").replace("camera", "cam") } else { flags };
            let ring = if speaking { if app.ascii() { "(o)" } else { "◉" } } else if app.ascii() { "." } else { "○" };
            lines.push((
                Line::from(vec![
                    Span::raw(format!("{indent}    ")),
                    Span::styled(format!("{ring} "), Style::new().fg(if speaking { p.success } else { p.muted }).add_modifier(Modifier::BOLD)),
                    Span::styled(v.name.clone(), if speaking { Style::new().fg(p.success).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) }),
                    Span::styled(format!(" {flags}"), Style::new().fg(p.muted)),
                ]),
                Some(i),
            ));
        }
    }
    let h = inner.height as usize;
    let skip = sel_line.saturating_sub(h.saturating_sub(2));
    let mut out = vec![];
    for (n, (l, idx)) in lines.into_iter().skip(skip).take(h).enumerate() {
        if let Some(i) = idx {
            hit(app, Rect { x: inner.x, y: inner.y + n as u16, width: inner.width, height: 1 }, Hit::Channel(i));
        }
        out.push(l);
    }
    f.render_widget(Paragraph::new(out), inner);
}

/// An inline image inside a message: (line offset, media index, cols, rows, url).
type Anchor = (usize, usize, u16, u16, String);

/// Lines for one message (without selection highlight) + where its pictures are.
fn message_lines(app: &App, m: &Message, width: usize, prev: Option<&Message>) -> (Vec<Line<'static>>, Vec<Anchor>) {
    let p = app.palette();
    let font = app.font();
    let compact = app.cfg.density == "compact";
    let me = app.st.me_id();
    let mut out: Vec<Line<'static>> = vec![];
    let mut anchors = vec![];
    let local = m.time().with_timezone(&chrono::Local);
    if prev.is_none_or(|pm| pm.time().with_timezone(&chrono::Local).date_naive() != local.date_naive()) && !compact {
        let label = format!(" {} ", font.title(&local.format("%d %b %Y").to_string()));
        let side = width.saturating_sub(label.width()) / 2;
        let ch = if font.name == "retro-ascii" { "=" } else if font.name == "bold-headers" { "━" } else { "─" };
        out.push(Line::from(vec![
            Span::styled(ch.repeat(side), Style::new().fg(p.border)),
            Span::styled(label, Style::new().fg(p.muted).add_modifier(Modifier::BOLD)),
            Span::styled(ch.repeat(side), Style::new().fg(p.border)),
        ]));
    } else if !compact && prev.is_some_and(|pm| pm.author.id != m.author.id) {
        out.push(Line::default());
    }
    if let Some(r) = &m.referenced_message {
        let snippet: String = r.content.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(70).collect();
        out.push(Line::from(vec![
            Span::styled(format!("      {} ", font.symbols.reply), Style::new().fg(p.muted)),
            Span::styled(r.author.display().to_string(), Style::new().fg(app.nick(&r.author.id)).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {snippet}"), Style::new().fg(p.muted).add_modifier(Modifier::ITALIC)),
        ]));
    }
    let mut spans = vec![Span::styled(local.format("%H:%M ").to_string(), Style::new().fg(p.muted))];
    let mine = m.author.id == me;
    if mine {
        spans.push(Span::styled("» ", Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
    }
    spans.push(Span::styled(m.author.display().to_string(), Style::new().fg(if mine { p.accent2 } else { app.nick(&m.author.id) }).add_modifier(Modifier::BOLD)));
    if m.author.bot {
        spans.push(Span::styled(" BOT", Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD)));
    }
    if mine && !app.cfg.badges.is_empty() && !compact {
        for b in app.cfg.badges.iter().take(2) {
            spans.push(Span::styled(format!(" {b}"), Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
        }
    }
    spans.push(Span::raw("  "));
    let mentioned = m.mentions_user(&me);
    let body_style = if mentioned { Style::new().fg(p.mention).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) };
    match app.cipher.incoming(&m.content) {
        Some(d) => {
            if !d.prefix.is_empty() {
                spans.push(Span::styled(d.prefix.clone(), body_style));
            }
            spans.push(Span::styled(format!("{}[{}]", font.symbols.lock, d.tag), Style::new().fg(if d.ok { p.success } else { p.warning }).add_modifier(Modifier::BOLD)));
            spans.push(Span::raw(" "));
            spans.push(Span::styled(if d.ok { extras::expand(&d.text, app.ascii()) } else { d.text.clone() }, if d.ok { body_style.add_modifier(Modifier::ITALIC) } else { Style::new().fg(p.muted) }));
            spans.push(Span::styled(format!("  ({})", d.note), Style::new().fg(p.muted)));
        }
        None => spans.push(Span::styled(render_mentions(app, &extras::expand(&m.body(), app.ascii())), body_style)),
    }
    let media_list = m.media();
    for a in m.attachments.iter().filter(|a| !a.is_image()) {
        spans.push(Span::styled(format!("  {}{} ", font.symbols.file, a.filename), Style::new().fg(p.accent)));
    }
    if m.edited() {
        spans.push(Span::styled(" (edited)", Style::new().fg(p.muted)));
    }
    if app.local.is_saved(&m.id) {
        spans.push(Span::styled(format!(" {}", font.symbols.saved), Style::new().fg(p.warning).add_modifier(Modifier::BOLD)));
    }
    out.extend(wrap(spans, width, 6));
    for (k, md) in media_list.iter().take(2).enumerate() {
        let kind = if md.animated { "GIF" } else { "image" };
        if app.cfg.images == "hide" {
            out.push(Line::from(Span::styled(format!("      [{kind} hidden - click or O opens it]"), Style::new().fg(p.muted))));
            continue;
        }
        match app.media.get(&md.fetch_url) {
            Some(d) => {
                let graphics = app.graphics();
                let cols = (width.saturating_sub(8)).min(if graphics { 56 } else { 44 }) as u16;
                let rows = if compact { 5 } else if graphics { 12 } else { 8 };
                let key = (format!("{}|{}", md.fetch_url, app.cfg.images), cols, rows);
                let cached = app.render_cache.borrow().get(&key).cloned();
                let lines = cached.unwrap_or_else(|| {
                    let l = blocks(app, &d.frames[0], cols, rows);
                    app.render_cache.borrow_mut().insert(key, l.clone());
                    l
                });
                anchors.push((out.len(), k, cols, lines.len() as u16, md.fetch_url.clone()));
                for l in lines {
                    let mut spans = vec![Span::raw("      ")];
                    spans.extend(l.spans);
                    out.push(Line::from(spans));
                }
                out.push(Line::from(Span::styled(
                    format!("      {kind} {} · {}×{}  {}", md.filename, d.width, d.height, if d.animated() { "▶ click to play" } else { "click to zoom" }),
                    Style::new().fg(p.muted),
                )));
            }
            None => {
                let text = match app.media.error(&md.fetch_url) {
                    Some(e) => format!("      [{kind} unavailable: {} - click opens the link]", e.chars().take(50).collect::<String>()),
                    None => {
                        app.wanted_media.borrow_mut().push(md.fetch_url.clone());
                        format!("      ... loading {kind}")
                    }
                };
                out.push(Line::from(Span::styled(text, Style::new().fg(p.muted))));
            }
        }
    }
    if !m.reactions.is_empty() {
        let mut spans = vec![Span::raw("      ")];
        for r in &m.reactions {
            let st = if r.me { Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text).bg(p.panel) };
            spans.push(Span::styled(format!(" {} {} ", extras::expand(&r.label(), app.ascii()), r.count), st));
            spans.push(Span::raw(" "));
        }
        out.push(Line::from(spans));
    }
    (out, anchors)
}

fn render_mentions(app: &App, text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if let Some(end) = tail.find('>') {
            let inner = &tail[1..end];
            let repl = if let Some(id) = inner.strip_prefix("@!").or_else(|| inner.strip_prefix('@')).filter(|s| s.chars().all(|c| c.is_ascii_digit()) && !s.is_empty()) {
                Some(format!("@{}", app.st.users.get(id).map(|u| u.display().to_string()).unwrap_or_else(|| id.into())))
            } else if let Some(id) = inner.strip_prefix('#').filter(|s| s.chars().all(|c| c.is_ascii_digit()) && !s.is_empty()) {
                Some(format!("#{}", app.st.channel(id).map(|c| c.label()).unwrap_or_else(|| id.into())))
            } else if inner.starts_with(':') || inner.starts_with("a:") {
                inner.split(':').nth(1).map(|n| format!(":{n}:"))
            } else {
                None
            };
            if let Some(r) = repl {
                out.push_str(&r);
                rest = &tail[end + 1..];
                continue;
            }
        }
        out.push('<');
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

fn draw_chat(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let font = app.font();
    hit(app, area, Hit::Pane(Pane::Chat));
    let title = match app.active_channel.as_ref().and_then(|c| app.st.channel(c)) {
        Some(c) => format!("{} {}", if c.is_dm() { font.symbols.dm } else if c.is_thread() { font.symbols.thread } else { font.symbols.text }, c.label()),
        None => "Messages".into(),
    };
    let b = block(&p, &font, title, app.focus == Focus::Messages);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let parts = Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(3)]).split(inner);
    // ---- messages (bottom-up, only what fits)
    let msgs = app.messages();
    let width = parts[0].width.saturating_sub(1) as usize;
    let h = parts[0].height as usize;
    // (line, message index) + picture anchors as absolute line numbers
    let mut lines: Vec<(Line, Option<usize>)> = vec![];
    let mut pics: Vec<(usize, usize, usize, u16, u16, String)> = vec![];
    if msgs.is_empty() {
        let hint = if app.active_channel.is_none() { "pick a channel - click it, or Tab → channels, Enter" } else { "no messages yet - say hi!" };
        lines.push((Line::from(Span::styled(hint, Style::new().fg(p.muted))), None));
    } else {
        let sel = app.msg_sel.unwrap_or(msgs.len() - 1);
        let anchor = if app.msg_sel.is_some() { (sel + 3).min(msgs.len() - 1) } else { msgs.len() - 1 };
        let mut i = anchor as isize;
        let mut stack: Vec<(usize, Vec<Line>, Vec<Anchor>)> = vec![];
        let mut used = 0;
        while i >= 0 && used < h + 2 {
            let idx = i as usize;
            let prev = if idx > 0 { msgs.get(idx - 1) } else { None };
            let (mut ml, an) = message_lines(app, &msgs[idx], width, prev);
            if app.msg_sel == Some(idx) || (app.focus == Focus::Messages && app.msg_sel.is_none() && idx == msgs.len() - 1) {
                let pic_rows: Vec<usize> = an.iter().flat_map(|(o, _, _, r, _)| *o..*o + *r as usize).collect();
                for (n, l) in ml.iter_mut().enumerate() {
                    if !pic_rows.contains(&n) {
                        *l = l.clone().patch_style(Style::new().bg(p.select_bg));
                    }
                }
                if let Some(first) = ml.iter_mut().find(|l| l.width() > 0) {
                    first.spans.insert(0, Span::styled("▌", Style::new().fg(p.accent)));
                    if let Some(s) = first.spans.get_mut(1)
                        && s.content.starts_with(' ') {
                            s.content = s.content[1..].to_string().into();
                        }
                }
            }
            used += ml.len();
            stack.push((idx, ml, an));
            i -= 1;
        }
        if i < 0 && app.st.history_done.contains(app.active_channel.as_deref().unwrap_or("")) {
            lines.push((Line::from(Span::styled("- beginning of the conversation -", Style::new().fg(p.muted))), None));
        } else if i < 0 {
            lines.push((Line::from(Span::styled("↑ scroll up / ↑ at the top loads older messages", Style::new().fg(p.muted))), None));
        }
        for (idx, ml, an) in stack.into_iter().rev() {
            let base = lines.len();
            for (o, k, c, r, url) in an {
                pics.push((base + o, idx, k, c, r, url));
            }
            lines.extend(ml.into_iter().map(|l| (l, Some(idx))));
        }
    }
    let skip = lines.len().saturating_sub(h);
    let top = parts[0].y;
    let mut out = vec![];
    for (n, (l, idx)) in lines.into_iter().skip(skip).enumerate() {
        if let Some(i) = idx {
            hit(app, Rect { x: parts[0].x, y: top + n as u16, width: parts[0].width, height: 1 }, Hit::Message(i));
        }
        out.push(l);
    }
    f.render_widget(Paragraph::new(out), parts[0]);
    // ---- pictures: clickable, and real pixels when the terminal supports graphics
    for (line, idx, k, cols, rows, url) in pics {
        if line + rows as usize <= skip {
            continue;
        }
        let first_visible = line.max(skip);
        let y = top + (first_visible - skip) as u16;
        let vis_rows = (line + rows as usize).min(skip + h) - first_visible;
        let r = Rect { x: parts[0].x + 6, y, width: cols.min(parts[0].width.saturating_sub(6)), height: vis_rows as u16 };
        hit(app, r, Hit::Media(idx, k));
        if line >= skip && vis_rows == rows as usize
            && let Some(d) = app.media.get(&url) {
                picture(f, app, r, &format!("chat|{url}"), &d.frames[0]);
            }
    }
    // ---- typing line
    let typing = app.active_channel.as_ref().map(|c| app.st.typing_names(c)).unwrap_or_default();
    let typing_text = match typing.len() {
        0 => String::new(),
        1 => format!("{} is typing...", typing[0]),
        2 | 3 => format!("{} are typing...", typing.join(", ")),
        _ => "several people are typing...".into(),
    };
    f.render_widget(Paragraph::new(Span::styled(typing_text, Style::new().fg(p.muted).add_modifier(Modifier::ITALIC))), parts[1]);
    // ---- input
    hit(app, parts[2], Hit::Input);
    let mut tags = vec![];
    if app.editing.is_some() {
        tags.push("✎ editing - Enter saves, Esc cancels".to_string());
    } else if let Some(r) = &app.reply_to {
        tags.push(format!("{} replying to {} - Esc cancels", font.symbols.reply, r.author.display()));
    }
    if let Some(s) = app.cipher.status() {
        tags.push(format!("{} {s}", font.symbols.lock));
    }
    let title = if tags.is_empty() { "Message".to_string() } else { tags.join(" · ") };
    let ib = block(&p, &font, title, app.focus == Focus::Input);
    let iarea = ib.inner(parts[2]);
    f.render_widget(ib, parts[2]);
    let (text, cur) = app.input.view(iarea.width as usize, false);
    if app.input.text.is_empty() && app.focus != Focus::Input {
        let ch = app.active_channel.as_ref().and_then(|c| app.st.channel(c)).map(|c| c.label()).unwrap_or_default();
        f.render_widget(Paragraph::new(Span::styled(format!("Message #{ch}... (click or I to type · F5 image · F6 GIF)"), Style::new().fg(p.muted))), iarea);
    } else {
        f.render_widget(Paragraph::new(text.clone()), iarea);
    }
    if app.focus == Focus::Input && matches!(app.overlay, Overlay::None) {
        let x: usize = text.chars().take(cur).map(|c| UnicodeWidthStr::width(c.to_string().as_str())).sum();
        f.set_cursor_position((iarea.x + x as u16, iarea.y));
    }
}

fn draw_members(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let font = app.font();
    hit(app, area, Hit::Pane(Pane::Members));
    let members = app.active_channel.as_ref().and_then(|c| app.st.channel(c)).map(|c| app.st.members_for(c)).unwrap_or_default();
    let online = members.iter().filter(|m| m.status != "offline").count();
    let b = block(&p, &font, format!("Members {online}/{}", members.len()), false);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let mut lines: Vec<(Line, Option<String>)> = vec![];
    let mut group = String::new();
    for m in &members {
        if m.group != group {
            group = m.group.clone();
            let count = members.iter().filter(|x| x.group == group).count();
            if !lines.is_empty() {
                lines.push((Line::default(), None));
            }
            lines.push((Line::from(Span::styled(format!("{} - {count}", group.to_uppercase()), Style::new().fg(p.muted).add_modifier(Modifier::BOLD))), None));
        }
        let dot = if m.status == "offline" { font.symbols.offline } else { font.symbols.online };
        let speaking = app.engine.shared.is_speaking(&m.user.id);
        let mut s = vec![
            Span::styled(format!("{dot} "), Style::new().fg(status_color(&p, &m.status))),
            Span::styled(m.display(), Style::new().fg(if m.status == "offline" { p.muted } else { app.nick(&m.user.id) })),
        ];
        if m.user.bot {
            s.push(Span::styled(" BOT", Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
        }
        if speaking {
            s.push(Span::styled(if app.ascii() { " (talking)" } else { " ◉" }, Style::new().fg(p.success)));
        }
        if m.status == "idle" || m.status == "dnd" {
            s.push(Span::styled(format!(" ({})", m.status), Style::new().fg(p.muted)));
        }
        lines.push((Line::from(s), Some(m.user.id.clone())));
    }
    if members.is_empty() {
        lines.push((Line::from(Span::styled("no member list here", Style::new().fg(p.muted))), None));
    }
    let skip = app.members_scroll.min(lines.len().saturating_sub(inner.height as usize));
    let mut out = vec![];
    for (n, (l, id)) in lines.into_iter().skip(skip).take(inner.height as usize).enumerate() {
        if let Some(id) = id {
            hit(app, Rect { x: inner.x, y: inner.y + n as u16, width: inner.width, height: 1 }, Hit::Member(id));
        }
        out.push(l);
    }
    f.render_widget(Paragraph::new(out), inner);
}

/// Clickable key hints: `[K] label`.
fn hint_items(p: &Palette, hints: &[(&str, &str, Option<KeyCode>)]) -> Vec<(Span<'static>, Option<Hit>)> {
    let mut v = vec![];
    for (k, l, code) in hints {
        let h = code.map(Hit::Key);
        v.push((Span::styled(format!("[{k}]"), Style::new().fg(p.accent).add_modifier(Modifier::BOLD)), h.clone()));
        v.push((Span::styled(format!(" {l}  "), Style::new().fg(p.text)), h));
    }
    v
}

fn hint_spans(p: &Palette, hints: &[(&str, &str)]) -> Vec<Span<'static>> {
    let mut v = vec![];
    for (k, l) in hints {
        v.push(Span::styled(format!("[{k}]"), Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
        v.push(Span::styled(format!(" {l}  "), Style::new().fg(p.text)));
    }
    v
}

/// Voice controls as clickable buttons + live meters.
fn voice_controls(app: &App, p: &Palette) -> Vec<(Span<'static>, Option<Hit>)> {
    let Some(v) = &app.voice else { return vec![] };
    let sh = &app.engine.shared;
    let btn = |label: String, on: bool, h: Hit| -> (Span<'static>, Option<Hit>) {
        (Span::styled(format!(" {label} "), Style::new().fg(if on { p.bg } else { p.text }).bg(if on { p.success } else { p.select_bg }).add_modifier(Modifier::BOLD)), Some(h))
    };
    let ascii = app.ascii();
    let mut out = vec![
        (Span::styled(" VOICE ", Style::new().fg(p.bg).bg(if v.link == Link::Connected { p.success } else { p.warning }).add_modifier(Modifier::BOLD)), Some(Hit::Tab(1))),
        (Span::styled(format!(" {} ", v.channel_name), Style::new().fg(p.text).add_modifier(Modifier::BOLD)), Some(Hit::Tab(1))),
        btn(format!("Mic {}", if v.self_mute { "off" } else { "on" }), !v.self_mute, Hit::VoiceBtn("mute")),
        (Span::raw(" "), None),
        btn(format!("Sound {}", if v.self_deaf { "off" } else { "on" }), !v.self_deaf, Hit::VoiceBtn("deaf")),
        (Span::raw(" "), None),
        btn(if v.ptt { "Push-to-talk (T)".into() } else { "Voice activity".to_string() }, false, Hit::VoiceBtn("ptt")),
        (Span::raw(" "), None),
        (Span::styled(" × Leave ", Style::new().fg(p.bg).bg(p.error).add_modifier(Modifier::BOLD)), Some(Hit::VoiceBtn("leave"))),
    ];
    let talking = sh.transmitting();
    out.push((Span::styled(format!("  mic {} ", meter(sh.mic_level(), 10, ascii)), Style::new().fg(if talking { p.success } else { p.muted })), None));
    if talking {
        out.push((Span::styled("TALKING ", Style::new().fg(p.success).add_modifier(Modifier::BOLD)), None));
    }
    let speakers: Vec<String> = app.st.roster.in_channel(&v.channel_id).iter().filter(|s| sh.is_speaking(&s.user_id)).map(|s| s.name.clone()).collect();
    if !speakers.is_empty() {
        out.push((Span::styled(format!(" ◉ {}", speakers.join(", ")), Style::new().fg(p.success)), None));
    } else {
        out.push((Span::styled(format!(" {}", v.status()), Style::new().fg(p.muted)), None));
    }
    out
}

fn draw_dock(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    f.render_widget(Block::new().style(Style::new().bg(p.panel)), area);
    let mut y = area.y;
    if app.voice.is_some() {
        row(f, app, Rect { y, height: 1, ..area }, voice_controls(app, &p));
        y += 1;
    }
    let hints: Vec<(&str, &str, Option<KeyCode>)> = match app.focus {
        Focus::Input => vec![("Enter", "Send", Some(K::Enter)), ("Esc", "Messages", Some(K::Esc)), ("F5", "Image", Some(K::F(5))), ("F6", "GIF", Some(K::F(6))), ("↑", "History", None), ("Tab", "Panels", Some(K::Tab)), ("F1", "Help", Some(K::F(1)))],
        Focus::Messages => vec![("↑↓/wheel", "Scroll", None), ("Enter", "Actions", Some(K::Enter)), ("R", "Reply", Some(K::Char('r'))), ("E", "Edit", Some(K::Char('e'))), ("O", "Open media", Some(K::Char('o'))), ("I", "Write", Some(K::Char('i'))), ("V", "Voice", Some(K::Char('v'))), ("F", "Find", Some(K::Char('f'))), ("?", "Help", Some(K::Char('?')))],
        Focus::Channels => vec![("↑↓", "Move", None), ("Enter", "Open / join voice", Some(K::Enter)), ("R", "Mark read", Some(K::Char('r'))), ("Tab", "Panels", Some(K::Tab)), ("V", "Voice", Some(K::Char('v'))), ("?", "Help", Some(K::Char('?')))],
        Focus::Guilds => vec![("↑↓", "Move", None), ("Enter", "Open", Some(K::Enter)), ("Tab", "Panels", Some(K::Tab)), ("V", "Voice", Some(K::Char('v'))), ("F", "Find", Some(K::Char('f'))), ("?", "Help", Some(K::Char('?')))],
        Focus::Bar => vec![("←→", "Tab", None), ("Enter", "Open", Some(K::Enter)), ("1-7", "Jump", None), ("↓", "Panels", Some(K::Down))],
    };
    let mut h = hint_items(&p, &hints);
    if app.voice.is_some() && app.focus != Focus::Input {
        h.extend(hint_items(&p, &[("M", "Mic", Some(K::Char('m'))), ("D", "Sound", Some(K::Char('d'))), ("T", "Talk", None)]));
    }
    h.push((Span::styled("· mouse: click / wheel / right-click", Style::new().fg(p.muted)), None));
    row(f, app, Rect { y, height: 1, ..area }, h);
    y += 1;
    let mut s = vec![
        Span::styled(" telemetry: OFF ", Style::new().fg(p.success).add_modifier(Modifier::BOLD)),
        Span::styled(if app.cfg.strict_api_only { "· strict " } else { "· strict: OFF " }, Style::new().fg(if app.cfg.strict_api_only { p.success } else { p.warning })),
        Span::styled(format!("· net: {} ", if app.demo { "none (demo)".into() } else { app.cfg.allowed_hosts().join(", ") }), Style::new().fg(p.muted)),
    ];
    if app.graphics() {
        s.push(Span::styled("· images: real pixels ", Style::new().fg(p.muted)));
    }
    if let Some(n) = app.current_notice() {
        s.push(Span::styled("│ ", Style::new().fg(p.border)));
        s.push(Span::styled(n.text.clone(), Style::new().fg(if n.error { p.error } else { p.accent2 })));
    }
    f.render_widget(Paragraph::new(Line::from(s)), Rect { y, height: 1, ..area });
}

// ----------------------------------------------------------------------------- login
fn field<'a>(p: &Palette, label: &str, value: (String, usize), focused: bool) -> (Paragraph<'a>, Option<u16>) {
    let style = if focused { Style::new().fg(p.select_fg).bg(p.select_bg) } else { Style::new().fg(p.text).bg(p.panel) };
    let text = if value.0.is_empty() && !focused { label.to_string() } else { value.0.clone() };
    let st = if value.0.is_empty() && !focused { Style::new().fg(p.muted).bg(p.panel) } else { style };
    (Paragraph::new(Span::styled(text, st)).style(st), focused.then_some(value.1 as u16))
}

fn draw_login(f: &mut Frame, app: &App, l: &crate::app::Login, area: Rect) {
    let p = app.palette();
    let font = app.font();
    let saved = &app.accounts.accounts;
    if let Some(big) = banner_lines("XX KAORI", &font, area.width as usize) {
        let y = area.y + 1;
        let lines: Vec<Line> = big.into_iter().map(|l| Line::from(Span::styled(l, Style::new().fg(p.accent).add_modifier(Modifier::BOLD)))).collect();
        if area.height > 40 {
            f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), Rect { x: area.x, y, width: area.width, height: 5 });
        }
    }
    let h = 22 + saved.len().min(6) as u16 + if area.width < 90 { 2 } else { 0 };
    let r = centered(area, 92, h);
    let b = block(&p, &font, "XX Kaori - log in to your Discord account".into(), true);
    let inner = b.inner(r).inner(Margin::new(2, 1));
    f.render_widget(Clear, r);
    f.render_widget(b, r);
    let mut y = inner.y;
    let bottom = inner.y + inner.height;
    // never draw below the dialog's frame, however small the window is
    let line = |f: &mut Frame, y: &mut u16, text: Line| {
        if *y < bottom {
            f.render_widget(Paragraph::new(text), Rect { x: inner.x, y: *y, width: inner.width, height: 1 });
        }
        *y += 1;
    };
    line(f, &mut y, Line::from(Span::styled(format!("API: {}", app.cfg.api_base_url), Style::new().fg(p.muted))));
    let warn = "! Third-party clients for user accounts are against Discord's Terms of Service; Discord may lock or terminate the account. XX Kaori doesn't disguise itself and automates nothing.";
    // as many rows as the warning needs at this width - it must never be cut off
    let warn_lines = wrap(vec![Span::styled(warn, Style::new().fg(p.warning))], inner.width as usize, 0);
    let wh = warn_lines.len() as u16;
    if y + wh <= bottom {
        f.render_widget(Paragraph::new(warn_lines), Rect { x: inner.x, y, width: inner.width, height: wh });
    }
    y += wh + 1;
    if !saved.is_empty() {
        line(f, &mut y, Line::from(Span::styled("Saved accounts - Enter to continue", Style::new().fg(p.text).add_modifier(Modifier::BOLD))));
        for (i, a) in saved.iter().take(6).enumerate() {
            let sel = l.field == 0 && i == l.saved;
            let st = if sel { Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) };
            line(f, &mut y, Line::from(vec![
                Span::styled(format!(" {:<2} ", a.initials()), Style::new().fg(Color::Black).bg(theme::nick_color(&a.user_id)).add_modifier(Modifier::BOLD)),
                Span::styled(format!(" {}  {}  id {}  token {}", a.display, a.handle(), a.user_id, a.masked_token()), st),
            ]));
        }
        y += 1;
    }
    let w = inner.width;
    let mut cursor: Option<(u16, u16)> = None;
    let mut put = |f: &mut Frame, y: &mut u16, label: &str, title: &str, e: &crate::ui::input::LineEdit, focused: bool, mask: bool| {
        line(f, y, Line::from(Span::styled(title.to_string(), Style::new().fg(p.text).add_modifier(Modifier::BOLD))));
        let (para, cur) = field(&p, label, e.view((w as usize).saturating_sub(2), mask), focused);
        let rect = Rect { x: inner.x, y: *y, width: w, height: 1 };
        if *y < bottom {
            f.render_widget(para, rect);
            if let Some(c) = cur {
                cursor = Some((rect.x + c, rect.y));
            }
        }
        *y += 2;
    };
    put(f, &mut y, "paste your account token (hidden) - Enter", "1) Account token", &l.token, l.field == 1, true);
    put(f, &mut y, "email or phone", "2) Email / phone + password", &l.login, l.field == 2, false);
    y -= 1;
    put(f, &mut y, "password (hidden) - Enter logs in", "", &l.password, l.field == 3, true);
    if l.ticket.is_some() {
        put(f, &mut y, "6-digit code or 8-char backup code - Enter", "2FA code", &l.mfa, l.field == 4, false);
    }
    let st = if l.error { Style::new().fg(p.error).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.accent2) };
    // status (errors!) beats the key hints when the window is too short for both
    let hint_y = (r.y + r.height).saturating_sub(2);
    let status = Span::styled(if l.busy { format!("... {}", l.status) } else { l.status.clone() }, st);
    if y < hint_y {
        let h = (hint_y - y).min(2);
        f.render_widget(Paragraph::new(status).wrap(Wrap { trim: true }), Rect { x: inner.x, y, width: w, height: h });
        let hint = Line::from(hint_spans(&p, &[("Tab/↑↓", "Field"), ("Enter", "Submit"), ("F2", "Theme"), ("Ctrl+Q", "Quit")]));
        f.render_widget(Paragraph::new(hint), Rect { x: inner.x, y: hint_y, width: w, height: 1 });
    } else {
        f.render_widget(Paragraph::new(status), Rect { x: inner.x, y: hint_y, width: w, height: 1 });
    }
    if let Some(c) = cursor
        && matches!(app.overlay, Overlay::None) {
            f.set_cursor_position(c);
        }
}

// ----------------------------------------------------------------------------- overlays
/// A dialog: clicks outside close it, clicks inside never fall through.
fn popup(f: &mut Frame, app: &App, area: Rect, w: u16, h: u16, title: String) -> Rect {
    let p = app.palette();
    let r = centered(area, w, h);
    backdrop(app, area);
    hit(app, r, Hit::Pane(Pane::Overlay));
    f.render_widget(Clear, r);
    let b = block(&p, &app.font(), title, true).style(Style::new().bg(p.panel).fg(p.text));
    let inner = b.inner(r);
    f.render_widget(b, r);
    inner.inner(Margin::new(1, 0))
}

fn list(f: &mut Frame, app: &App, area: Rect, items: &[String], sel: usize) {
    let p = app.palette();
    let h = area.height as usize;
    let skip = sel.saturating_sub(h.saturating_sub(1));
    let mut lines = vec![];
    for (n, (i, t)) in items.iter().enumerate().skip(skip).take(h).enumerate() {
        let st = if i == sel { Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) };
        hit(app, Rect { x: area.x, y: area.y + n as u16, width: area.width, height: 1 }, Hit::Row(i));
        lines.push(Line::from(Span::styled(format!("{} {t}", if i == sel { "▸" } else { " " }), st)));
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn draw_overlay(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    match &app.overlay {
        Overlay::None => {}
        Overlay::Help => {
            let extra = [
                ("Top bar", "click a tab · Alt+1...7 or 1...7 · Tab reaches it, ←→ + Enter"),
                ("Mouse", "click servers/channels/messages/members · right-click a message for actions · wheel scrolls / zooms images"),
                ("Push-to-talk", "hold T (Ctrl+Space while typing) · Settings → Voice picks devices"),
            ];
            let inner = popup(f, app, area, 110, (HELP_KEYS.len() + extra.len()) as u16 + 6, "Help - keys, mouse & commands (wheel/↑↓ scroll · Esc closes)".into());
            let kw = (inner.width as usize / 3).clamp(12, 30);
            let mut lines: Vec<Line> = extra
                .iter()
                .chain(HELP_KEYS.iter())
                .flat_map(|(k, d)| {
                    // key column on the left, description wrapped under it with an indent
                    let key: String = k.chars().take(kw).collect();
                    let mut l = wrap(vec![Span::styled(format!("{key:<kw$} "), Style::new().fg(p.accent).add_modifier(Modifier::BOLD)), Span::styled(d.to_string(), Style::new().fg(p.text))], inner.width as usize, kw + 1);
                    l.truncate(3);
                    l
                })
                .collect();
            lines.push(Line::default());
            lines.push(Line::from(Span::styled("Local perks (badges, status, bookmarks) are cosmetic and only visible to you.", Style::new().fg(p.muted))));
            let skip = app.help_scroll.min(lines.len().saturating_sub(inner.height as usize));
            f.render_widget(Paragraph::new(lines.into_iter().skip(skip).collect::<Vec<_>>()), inner);
        }
        Overlay::Menu(m) => {
            let inner = popup(f, app, area, 84, m.items.len().min(18) as u16 + 4, m.title.clone());
            let items: Vec<String> = m.items.iter().map(|(t, _)| t.clone()).collect();
            let rows = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
            list(f, app, rows[0], &items, m.sel);
            f.render_widget(Paragraph::new(Line::from(hint_spans(&p, &[("↑↓/wheel", "Move"), ("Enter/click", "Choose"), ("Esc", "Cancel")]))), rows[1]);
        }
        Overlay::Accounts(sel) => draw_accounts(f, app, area, *sel),
        Overlay::Settings(s) => draw_settings(f, app, area, s),
        Overlay::Voice(sel) => draw_voice_panel(f, app, area, *sel),
        Overlay::Captcha(c) => {
            let inner = popup(f, app, area, 100, 16, format!("Discord wants a CAPTCHA to {}", c.action));
            let mut lines = vec![];
            if c.challenge.previous_rejected() {
                lines.push(Line::from(Span::styled("The previous answer was rejected or expired - solve it again.", Style::new().fg(p.error).add_modifier(Modifier::BOLD))));
            }
            lines.push(Line::from(Span::styled(format!("You solve it (XX Kaori never solves CAPTCHAs itself); then the same action is retried.  {}", c.challenge.describe()), Style::new().fg(p.muted))));
            lines.push(Line::default());
            lines.push(Line::from(Span::styled(format!("Link: {}", if c.url.is_empty() { "(no helper page)".into() } else { c.url.clone() }), Style::new().fg(p.accent).add_modifier(Modifier::BOLD))));
            lines.push(Line::from(Span::styled(c.status.clone(), Style::new().fg(p.text))));
            lines.push(Line::default());
            lines.push(Line::from(Span::styled("...or paste the solved token:", Style::new().fg(p.text))));
            let (t, cur) = c.token.view(inner.width as usize - 2, false);
            lines.push(Line::from(Span::styled(format!(" {t} "), Style::new().fg(p.select_fg).bg(p.select_bg))));
            lines.push(Line::default());
            let y_input = (inner.y + lines.len() as u16).saturating_sub(2);
            f.render_widget(Paragraph::new(lines.clone()).wrap(Wrap { trim: false }), inner);
            row(f, app, Rect { y: inner.y + inner.height.saturating_sub(1), height: 1, ..inner }, hint_items(&p, &[("Enter", "Submit token", Some(K::Enter)), ("F3", "Open in browser", Some(K::F(3))), ("F4", "Copy link", Some(K::F(4))), ("Esc", "Cancel action", Some(K::Esc))]));
            if y_input < inner.y + inner.height.saturating_sub(1) {
                f.set_cursor_position((inner.x + 1 + cur as u16, y_input));
            }
        }
        Overlay::Viewer(v) => draw_viewer(f, app, area, v),
        Overlay::Files(fp) => {
            let title = if fp.purpose == crate::app::PickFor::Avatar { format!("Choose an avatar - {}", fp.dir.display()) } else { format!("Attach an image - {}", fp.dir.display()) };
            let inner = popup(f, app, area, 96, 26, title);
            let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1), Constraint::Length(1)]).split(inner);
            let (t, _) = fp.path.view(rows[0].width as usize, false);
            f.render_widget(Paragraph::new(Span::styled(if fp.typing { format!("path: {t}") } else { "P or / types a path · ← parent folder · click twice opens".into() }, Style::new().fg(if fp.typing { p.select_fg } else { p.muted }).bg(if fp.typing { p.select_bg } else { p.panel }))), rows[0]);
            let cols = Layout::horizontal([Constraint::Min(30), Constraint::Length(34)]).split(rows[1]);
            let items: Vec<String> = fp.entries.iter().map(|(n, d)| if *d { format!("▸ {n}/") } else { format!("  {n}") }).collect();
            if items.is_empty() {
                f.render_widget(Paragraph::new(Span::styled("no images or folders here", Style::new().fg(p.muted))), cols[0]);
            } else {
                list(f, app, cols[0], &items, fp.sel);
            }
            // live preview of the highlighted picture
            if let Some((name, false)) = fp.entries.get(fp.sel) {
                let key = format!("file://{}", fp.dir.join(name).display());
                match app.media.get(&key) {
                    Some(d) => {
                        let r = cols[1].inner(Margin::new(1, 0));
                        if !picture(f, app, r, &format!("pick|{key}"), &d.frames[0]) {
                            f.render_widget(Paragraph::new(blocks(app, &d.frames[0], r.width, r.height)), r);
                        }
                    }
                    None => {
                        if app.media.error(&key).is_none() {
                            app.wanted_media.borrow_mut().push(key);
                        }
                        f.render_widget(Paragraph::new(Span::styled("  ... preview", Style::new().fg(p.muted))), cols[1]);
                    }
                }
            }
            f.render_widget(Paragraph::new(Span::styled(fp.error.clone(), Style::new().fg(p.error))), rows[2]);
            row(f, app, rows[3], hint_items(&p, &[("↑↓", "Move", None), ("Enter", if fp.purpose == crate::app::PickFor::Avatar { "Use as avatar" } else { "Open / send" }, Some(K::Enter)), ("←", "Up", Some(K::Left)), ("P", "Type path", Some(K::Char('p'))), ("Esc", "Cancel", Some(K::Esc))]));
        }
        Overlay::Gifs(g) => {
            let inner = popup(f, app, area, 96, 22, "Send a GIF".into());
            let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1), Constraint::Length(1)]).split(inner);
            let (t, cur) = g.query.view(rows[0].width as usize - 10, false);
            f.render_widget(Paragraph::new(Span::styled(format!("search: {t}"), Style::new().fg(p.select_fg).bg(p.select_bg))), rows[0]);
            f.set_cursor_position((rows[0].x + 8 + cur as u16, rows[0].y));
            let cols = Layout::horizontal([Constraint::Min(20), Constraint::Length(34)]).split(rows[1]);
            let items: Vec<String> = g.results.iter().map(|(t, _, _)| t.clone()).collect();
            list(f, app, cols[0], &items, g.sel);
            if let Some((_, _, prev)) = g.results.get(g.sel)
                && !prev.is_empty() {
                    match app.media.get(prev) {
                        Some(d) => {
                            if !picture(f, app, cols[1], &format!("gif|{prev}"), &d.frames[0]) {
                                f.render_widget(Paragraph::new(media::halfblock(&d.frames[0], 32, 8)), cols[1]);
                            }
                        }
                        None => {
                            if app.media.error(prev).is_none() {
                                app.wanted_media.borrow_mut().push(prev.clone());
                            }
                            f.render_widget(Paragraph::new(Span::styled("... preview", Style::new().fg(p.muted))), cols[1]);
                        }
                    }
                }
            f.render_widget(Paragraph::new(Span::styled(g.status.clone(), Style::new().fg(p.muted))), rows[2]);
            f.render_widget(Paragraph::new(Line::from(hint_spans(&p, &[("type", "Search"), ("↑↓", "Choose"), ("Enter", "Send"), ("Esc", "Cancel")]))), rows[3]);
        }
        Overlay::Prompt(pr) => {
            let inner = popup(f, app, area, 70, 6, pr.title.clone());
            let (t, cur) = pr.input.view(inner.width as usize - 2, pr.mask);
            f.render_widget(Paragraph::new(vec![Line::from(Span::styled(format!(" {t} "), Style::new().fg(p.select_fg).bg(p.select_bg))), Line::default(), Line::from(hint_spans(&p, &[("Enter", "OK"), ("Esc", "Cancel")]))]), inner);
            f.set_cursor_position((inner.x + 1 + cur as u16, inner.y));
        }
    }
}

fn draw_accounts(f: &mut Frame, app: &App, area: Rect, sel: usize) {
    let p = app.palette();
    let accs = &app.accounts.accounts;
    let inner = popup(f, app, area, 100, accs.len().min(10) as u16 + 14, "Accounts".into());
    let me = app.st.me_id();
    // profile card: avatar + details
    let card = Rect { height: 7.min(inner.height), ..inner };
    let av = Rect { width: 16.min(card.width), ..card };
    draw_avatar(f, app, av, "you");
    let info_x = av.x + av.width + 2;
    let info = Rect { x: info_x, width: (inner.x + inner.width).saturating_sub(info_x), ..card };
    let mut il = vec![];
    if let Some(u) = &app.st.me {
        il.push(Line::from(vec![Span::styled(u.display().to_string(), Style::new().fg(p.text).add_modifier(Modifier::BOLD)), Span::styled(format!("  {}", u.handle()), Style::new().fg(p.muted))]));
        il.push(Line::from(Span::styled(format!("id {} · Discord Nitro: {}", u.id, u.nitro()), Style::new().fg(p.muted))));
    }
    il.push(Line::from(vec![Span::styled("status ", Style::new().fg(p.muted)), Span::styled(app.presence.clone(), Style::new().fg(status_color(&p, &app.presence)).add_modifier(Modifier::BOLD)), Span::styled("  (o online · i idle · d dnd · v invisible)", Style::new().fg(p.muted))]));
    il.push(Line::from(Span::styled(format!("saved in {} (chmod 600)", app.accounts.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "memory (demo)".into())), Style::new().fg(p.muted))));
    il.push(Line::from(Span::styled("Avatar & frame colour: top bar → Avatar", Style::new().fg(p.accent2))));
    f.render_widget(Paragraph::new(il), info);
    let list_area = Rect { y: card.y + card.height + 1, height: inner.height.saturating_sub(card.height + 3), ..inner };
    let mut lines = vec![];
    for (i, a) in accs.iter().enumerate().take(list_area.height as usize) {
        let active = a.user_id == me;
        let status = if active { app.presence.clone() } else { "offline".into() };
        let st = if i == sel { Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) };
        hit(app, Rect { x: list_area.x, y: list_area.y + i as u16, width: list_area.width, height: 1 }, Hit::Row(i));
        lines.push(Line::from(vec![
            Span::styled(format!(" {:<2} ", a.initials()), Style::new().fg(Color::Black).bg(if active { frame_colour(app) } else { theme::nick_color(&a.user_id) }).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {} ", if active { "●" } else { "○" }), Style::new().fg(status_color(&p, &status))),
            Span::styled(format!("{}  {}  id {}{}", a.display, a.handle(), a.user_id, if active { "  ◀ active" } else { "" }), st),
            Span::styled(a.last_channel.as_ref().map(|c| format!("  last: {c}")).unwrap_or_default(), Style::new().fg(p.muted)),
        ]));
    }
    if accs.is_empty() {
        lines.push(Line::from(Span::styled("no saved accounts yet - N adds one", Style::new().fg(p.muted))));
    }
    f.render_widget(Paragraph::new(lines), list_area);
    row(f, app, Rect { y: inner.y + inner.height.saturating_sub(1), height: 1, ..inner }, hint_items(&p, &[("Enter/2×click", "Swap", Some(K::Enter)), ("N", "Add", Some(K::Char('n'))), ("Del", "Remove", Some(K::Delete)), ("L", "Log out", Some(K::Char('l'))), ("Esc", "Close", Some(K::Esc))]));
}

fn draw_voice_panel(f: &mut Frame, app: &App, area: Rect, sel: usize) {
    let p = app.palette();
    let chans = app.voice_channels();
    let inner = popup(f, app, area, 100, chans.len().min(10) as u16 + 16, "Voice".into());
    let sh = &app.engine.shared;
    let mut y = inner.y;
    // leave the last row for the key hints; never draw outside the dialog
    let bottom = (inner.y + inner.height).saturating_sub(1);
    let line = |f: &mut Frame, y: &mut u16, l: Line| {
        if *y < bottom {
            f.render_widget(Paragraph::new(l), Rect { x: inner.x, y: *y, width: inner.width, height: 1 });
        }
        *y += 1;
    };
    match &app.voice {
        Some(v) => {
            let color = match v.link {
                Link::Connected => p.success,
                Link::Monitoring(_) => p.warning,
                _ => p.accent2,
            };
            line(f, &mut y, Line::from(vec![
                Span::styled(format!("{} {}", if app.ascii() { "~" } else { "♪" }, v.channel_name), Style::new().fg(p.text).add_modifier(Modifier::BOLD)),
                Span::styled(format!("  · {}", app.guild_name(&v.guild_id)), Style::new().fg(p.muted)),
            ]));
            line(f, &mut y, Line::from(Span::styled(v.status(), Style::new().fg(color))));
            y += 1;
            let talking = sh.transmitting();
            line(f, &mut y, Line::from(vec![
                Span::styled("you  ", Style::new().fg(p.muted)),
                Span::styled(meter(sh.mic_level(), 24, app.ascii()), Style::new().fg(if talking { p.success } else { p.muted })),
                Span::styled(
                    if v.self_mute { "  muted".to_string() } else if talking { "  talking".into() } else if v.ptt { "  hold T to talk".into() } else { "  silent".into() },
                    Style::new().fg(if talking { p.success } else { p.muted }).add_modifier(Modifier::BOLD),
                ),
            ]));
            line(f, &mut y, Line::from(vec![Span::styled("out  ", Style::new().fg(p.muted)), Span::styled(meter(sh.out_level(), 24, app.ascii()), Style::new().fg(p.accent2))]));
            y += 1;
            if y < bottom {
                row(f, app, Rect { x: inner.x, y, width: inner.width, height: 1 }, voice_controls(app, &p).into_iter().skip(2).take(7).collect());
            }
            y += 2;
            line(f, &mut y, Line::from(Span::styled("In this channel", Style::new().fg(p.muted).add_modifier(Modifier::BOLD))));
            let people = app.st.roster.in_channel(&v.channel_id);
            for s in people.iter().take(6) {
                let speaking = sh.is_speaking(&s.user_id) || (s.user_id == app.st.me_id() && talking);
                line(f, &mut y, Line::from(vec![
                    Span::styled(if speaking { "  ◉ " } else { "  ○ " }, Style::new().fg(if speaking { p.success } else { p.muted }).add_modifier(Modifier::BOLD)),
                    Span::styled(if s.name.is_empty() { s.user_id.clone() } else { s.name.clone() }, Style::new().fg(if speaking { p.success } else { p.text }).add_modifier(Modifier::BOLD)),
                    Span::styled(format!(" {}", s.flags()), Style::new().fg(p.muted)),
                ]));
            }
            y += 1;
        }
        None => {
            line(f, &mut y, Line::from(Span::styled(format!("Not in a voice channel. {}", voice::audio_status()), Style::new().fg(p.muted))));
            y += 1;
        }
    }
    line(f, &mut y, Line::from(Span::styled("Join a voice channel (click or Enter)", Style::new().fg(p.muted).add_modifier(Modifier::BOLD))));
    let items: Vec<String> = chans
        .iter()
        .map(|c| {
            let n = app.st.roster.in_channel(&c.id).len();
            let here = app.voice.as_ref().is_some_and(|v| v.channel_id == c.id);
            format!("♪ {} · {}{}{}", c.label(), app.guild_name(&c.guild()), if n > 0 { format!("  ({n})") } else { String::new() }, if here { "  ◀ you" } else { "" })
        })
        .collect();
    let lh = bottom.saturating_sub(y);
    if items.is_empty() {
        line(f, &mut y, Line::from(Span::styled("  no voice channels on your servers", Style::new().fg(p.muted))));
    } else if lh > 0 {
        list(f, app, Rect { x: inner.x, y, width: inner.width, height: lh }, &items, sel);
    }
    row(f, app, Rect { y: inner.y + inner.height.saturating_sub(1), height: 1, ..inner }, hint_items(&p, &[("M", "Mic", Some(K::Char('m'))), ("D", "Sound", Some(K::Char('d'))), ("P", "VA/PTT", Some(K::Char('p'))), ("T", "Talk", None), ("L", "Leave", Some(K::Char('l'))), ("S", "Devices", Some(K::Char('s'))), ("Esc", "Close", Some(K::Esc))]));
}

fn swatch(c: Color, on: bool, ascii: bool) -> Span<'static> {
    let txt = if ascii { if on { "[#]" } else { " # " } } else if on { "[██]" } else { " ██ " };
    Span::styled(txt, Style::new().fg(c).add_modifier(if on { Modifier::BOLD } else { Modifier::empty() }))
}

fn draw_settings(f: &mut Frame, app: &App, area: Rect, s: &crate::app::Settings) {
    let p = app.palette();
    let r = area.inner(Margin::new(2, 1));
    backdrop(app, area);
    hit(app, r, Hit::Pane(Pane::Overlay));
    f.render_widget(Clear, r);
    let b = block(&p, &app.font(), "Settings - changes apply instantly and are saved · Esc closes".into(), true).style(Style::new().bg(p.panel));
    let inner = b.inner(r).inner(Margin::new(1, 0));
    f.render_widget(b, r);
    let tabs = App::settings_tabs();
    // tab strip
    let mut tl: Vec<(Span<'static>, Option<Hit>)> = vec![];
    for (i, (name, _)) in tabs.iter().enumerate() {
        let st = if i == s.tab { Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text).bg(p.select_bg) };
        tl.push((Span::styled(format!(" {name} "), st), Some(Hit::SettingsTab(i))));
        tl.push((Span::raw(" "), None));
    }
    row(f, app, Rect { height: 1, ..inner }, tl);
    // preview column for Colours / Avatar
    let has_preview = (s.tab == App::TAB_COLOURS || s.tab == App::TAB_AVATAR) && inner.width > 100;
    let body = Rect { y: inner.y + 2, height: inner.height.saturating_sub(4), ..inner };
    let (left, right) = if has_preview {
        let c = Layout::horizontal([Constraint::Min(60), Constraint::Length(38)]).split(body);
        (c[0], Some(c[1]))
    } else {
        (body, None)
    };
    let ascii = app.ascii();
    let label_w = (left.width as usize / 3).clamp(14, 34);
    for (i, it) in tabs[s.tab].1.iter().enumerate() {
        let y = left.y + i as u16 * 2;
        if y >= left.y + left.height {
            break;
        }
        let cur = app.setting_value(it.key);
        let selected = i == s.item;
        let label_st = if selected { Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) };
        let label: String = if it.label.chars().count() > label_w { format!("{}...", it.label.chars().take(label_w.saturating_sub(3)).collect::<String>()) } else { it.label.to_string() };
        let mut items: Vec<(Span<'static>, Option<Hit>)> = vec![(Span::styled(format!("{} {:<w$}", if selected { "▸" } else { " " }, label, w = label_w), label_st), Some(Hit::SettingItem(i)))];
        let opts = it.kind.options(app.audio_devices.as_ref());
        match &it.kind {
            SettingKind::Choice(_) => {
                for (k, (l, v)) in opts.iter().enumerate() {
                    let on = *v == cur;
                    items.push((Span::styled(format!(" {} {l} ", if on { "◉" } else { "○" }), if on { Style::new().fg(p.accent).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.muted) }), Some(Hit::SettingOpt(i, k))));
                }
            }
            SettingKind::Colour(_) => {
                for (k, (_, v)) in opts.iter().enumerate() {
                    let on = *v == cur;
                    let c = match v.as_str() {
                        "theme" => theme::palette(&app.cfg.theme).accent,
                        "accent" => p.accent,
                        other => theme::parse_color(other).unwrap_or(p.muted),
                    };
                    items.push((swatch(c, on, ascii), Some(Hit::SettingOpt(i, k))));
                }
                let name = opts.iter().find(|(_, v)| *v == cur).map(|(l, _)| l.clone()).unwrap_or_else(|| cur.clone());
                items.push((Span::styled(format!("  {name}"), Style::new().fg(p.accent2)), None));
            }
            SettingKind::Device(_) => {
                let k = opts.iter().position(|(_, v)| *v == cur).unwrap_or(0);
                let n = opts.len().max(1);
                items.push((Span::styled(" ◂ ", Style::new().fg(p.accent).add_modifier(Modifier::BOLD)), Some(Hit::SettingOpt(i, (k + n - 1) % n))));
                let name = opts.get(k).map(|(l, _)| l.clone()).unwrap_or_else(|| cur.clone());
                items.push((Span::styled(format!(" {name} "), Style::new().fg(p.text).bg(p.select_bg)), None));
                items.push((Span::styled(" ▸ ", Style::new().fg(p.accent).add_modifier(Modifier::BOLD)), Some(Hit::SettingOpt(i, (k + 1) % n))));
                if app.audio_devices.as_ref().is_some_and(|d| d.0.is_empty() && d.1.is_empty()) {
                    items.push((Span::styled(" (looking for devices...)", Style::new().fg(p.muted)), None));
                }
            }
            SettingKind::Toggle => {
                let on = cur == "true";
                items.push((Span::styled(if on { " [■ on ] " } else { " [  off□] " }, Style::new().fg(if on { p.success } else { p.muted }).add_modifier(Modifier::BOLD)), Some(Hit::SettingItem(i))));
            }
            SettingKind::Text => match (&s.editing, selected) {
                (Some(e), true) => {
                    let (t, _) = e.view(40, it.key == "default_xor_key");
                    items.push((Span::styled(format!(" {t}▏"), Style::new().fg(p.select_fg).bg(p.select_bg)), None));
                }
                _ => items.push((Span::styled(format!(" {}", if cur.is_empty() { "(not set - click or Enter to edit)".into() } else { cur }), Style::new().fg(p.accent2)), Some(Hit::SettingItem(i)))),
            },
            SettingKind::Button => {
                items.push((Span::styled(" ▶ run ", Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD)), Some(Hit::SettingItem(i))));
                items.push((Span::styled(format!("  {cur}"), Style::new().fg(p.muted)), None));
            }
            SettingKind::Meter => {
                let sh = &app.engine.shared;
                let live = app.engine.testing() || app.engine.live();
                items.push((Span::styled(format!(" {} ", meter(sh.mic_level(), 30, ascii)), Style::new().fg(if sh.mic_level() > sh.threshold() { p.success } else { p.muted })), None));
                items.push((Span::styled(if live { "live" } else { "turn on the test above" }, Style::new().fg(p.muted)), None));
            }
            SettingKind::Info => items.push((Span::styled(format!(" {cur}"), Style::new().fg(p.muted).add_modifier(Modifier::ITALIC)), None)),
        }
        row(f, app, Rect { x: left.x, y, width: left.width, height: 1 }, items);
    }
    let note_y = left.y + (tabs[s.tab].1.len() as u16 * 2).min(left.height.saturating_sub(1));
    let note = match s.tab {
        App::TAB_COLOURS => "Colours apply instantly to the whole app - click a swatch, or type any #RRGGBB.",
        App::TAB_AVATAR => "The image is shown in the top bar, account cards and here. Upload changes your real Discord avatar.",
        App::TAB_VOICE => "Voice activity opens the mic when you speak; push-to-talk while T is held. No mic → listen-only.",
        5 => "Your saved login token is sent to API_BASE_URL - only use servers you trust.",
        _ => "",
    };
    if note_y < left.y + left.height {
        f.render_widget(Paragraph::new(Span::styled(note, Style::new().fg(if s.tab == 5 { p.warning } else { p.muted }))).wrap(Wrap { trim: true }), Rect { y: note_y, height: 2.min(left.y + left.height - note_y), ..left });
    }
    if let Some(rp) = right {
        if s.tab == App::TAB_AVATAR {
            let av = Rect { height: 18.min(rp.height), ..rp };
            draw_avatar(f, app, av, &format!("preview · {}", app.cfg.avatar_style));
        } else {
            draw_colour_preview(f, app, rp);
        }
    }
    row(f, app, Rect { x: inner.x, y: inner.y + inner.height.saturating_sub(1), width: inner.width, height: 1 }, hint_items(&p, &[("←→", "Tabs", Some(K::Right)), ("↑↓/wheel", "Move", None), ("Enter/click", "Change", Some(K::Enter)), ("Bksp", "Back", Some(K::Backspace)), ("Esc", "Close", Some(K::Esc))]));
}

/// A mini chat drawn with the current palette - instant preview of colour choices.
fn draw_colour_preview(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let font = app.font();
    let b = block(&p, &font, "preview".into(), true);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let lines = vec![
        Line::from(vec![Span::styled(" ◆ XX KAORI ", Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD)), Span::styled(" 1 Chat ", Style::new().fg(p.bg).bg(p.accent2))]),
        Line::default(),
        Line::from(vec![Span::styled("12:01 ", Style::new().fg(p.muted)), Span::styled("Alice", Style::new().fg(app.nick("3")).add_modifier(Modifier::BOLD)), Span::styled("  hi there!", Style::new().fg(p.text))]),
        Line::from(vec![Span::styled("12:02 ", Style::new().fg(p.muted)), Span::styled("Bob", Style::new().fg(app.nick("4")).add_modifier(Modifier::BOLD)), Span::styled("  @you look", Style::new().fg(p.mention).add_modifier(Modifier::BOLD))]),
        Line::from(vec![Span::styled("12:03 ", Style::new().fg(p.muted)), Span::styled("» ", Style::new().fg(p.accent)), Span::styled("You", Style::new().fg(p.accent2).add_modifier(Modifier::BOLD)), Span::styled("  nice colours", Style::new().fg(p.text))]),
        Line::default(),
        Line::from(Span::styled(" selected line ", Style::new().fg(p.select_fg).bg(p.select_bg))),
        Line::from(vec![Span::styled("● online ", Style::new().fg(p.online)), Span::styled("● idle ", Style::new().fg(p.idle)), Span::styled("● dnd", Style::new().fg(p.dnd))]),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_viewer(f: &mut Frame, app: &App, area: Rect, v: &crate::app::Viewer) {
    let p = app.palette();
    hit(app, area, Hit::Pane(Pane::Overlay));
    f.render_widget(Clear, area);
    f.render_widget(Block::new().style(Style::new().bg(p.bg)), area);
    let rows = Layout::vertical([Constraint::Min(3), Constraint::Length(2)]).split(area);
    let frame = &v.decoded.frames[v.frame % v.decoded.frames.len()];
    let img = if v.zoom > 1.0 { media::zoom_crop(frame, v.zoom, v.pan) } else { frame.clone() };
    let area_img = rows[0].inner(Margin::new(1, 0));
    let playing_gif = v.decoded.animated() && v.playing;
    let key = format!("view|{}|{}|{:.2}|{:.2},{:.2}", v.media.fetch_url, v.frame, v.zoom, v.pan.0, v.pan.1);
    let real = !playing_gif && picture(f, app, area_img, &key, &img);
    if !real {
        let lines = blocks(app, &img, area_img.width, area_img.height);
        let w = lines.first().map(|l| l.width()).unwrap_or(0) as u16;
        let r = Rect { x: area_img.x + area_img.width.saturating_sub(w) / 2, y: area_img.y + area_img.height.saturating_sub(lines.len() as u16) / 2, width: w.min(area_img.width), height: (lines.len() as u16).min(area_img.height) };
        f.render_widget(Paragraph::new(lines), r);
    }
    let d = &v.decoded;
    let state = if d.animated() { format!("  frame {}/{} {}", v.frame + 1, d.frames.len(), if v.playing { "▶ playing" } else { "‖ paused" }) } else { String::new() };
    let mode = if real { "real pixels" } else if app.graphics() && playing_gif { "blocks while playing - pause for full quality" } else { "colour blocks" };
    let info = Line::from(Span::styled(format!("{}  {}×{} {}{state}  ·  zoom {:.1}×  ·  {mode}", v.media.filename, d.width, d.height, d.format.to_uppercase(), v.zoom), Style::new().fg(p.text)));
    f.render_widget(Paragraph::new(info).alignment(Alignment::Center), Rect { height: 1, ..rows[1] });
    let mut hints = vec![("+/-/wheel", "Zoom", Some(K::Char('+'))), ("arrows", "Pan / frame", None), ("Space", "Pause/play", Some(K::Char(' '))), ("O", "Open original", Some(K::Char('o'))), ("Esc", "Back", Some(K::Esc))];
    if media::detect_graphics(&app.env).is_some() && !real {
        hints.insert(3, ("H", "Full quality", Some(K::Char('h'))));
    }
    let items = hint_items(&p, &hints);
    let w: u16 = items.iter().map(|(s, _)| s.width() as u16).sum();
    let r = Rect { x: rows[1].x + rows[1].width.saturating_sub(w) / 2, y: rows[1].y + 1, width: w.min(rows[1].width), height: 1 };
    row(f, app, r, items);
}

pub fn banner_lines(text: &str, font: &FontStyle, width: usize) -> Option<Vec<String>> {
    fonts::pixel_banner(text, font.banner_ink?, width)
}
