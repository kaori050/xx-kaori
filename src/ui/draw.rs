//! Rendering. Only the visible part of the chat is laid out each frame.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::api::models::{DM_GUILD, Message};
use crate::app::{App, Focus, HELP_KEYS, Overlay, SettingKind};
use crate::extras;
use crate::media;
use crate::ui::fonts::{self, FontStyle};
use crate::ui::theme::{Palette, nick_color, status_color};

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

/// Wrap styled spans to `width` cells (char-level, word-aware where possible).
pub fn wrap(spans: Vec<Span<'static>>, width: usize, indent: usize) -> Vec<Line<'static>> {
    let width = width.max(4);
    let mut lines: Vec<Vec<Span<'static>>> = vec![vec![]];
    let mut col = 0usize;
    for span in spans {
        let style = span.style;
        let mut buf = String::new();
        for ch in span.content.chars() {
            if ch == '\n' {
                if !buf.is_empty() {
                    lines.last_mut().unwrap_or(&mut vec![]).push(Span::styled(std::mem::take(&mut buf), style));
                }
                lines.push(vec![Span::raw(" ".repeat(indent))]);
                col = indent;
                continue;
            }
            let w = UnicodeWidthStr::width(ch.to_string().as_str());
            if col + w > width {
                // try to move the last word of `buf` to the next line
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
        let style = match extras::badge_style(b) {
            "rainbow" if !app.console => {
                let (r, g, bl) = extras::hsv(app.tick as f64 * 0.02 + i as f64 * 0.3, 0.55, 0.95);
                Style::new().fg(Color::Black).bg(Color::Rgb(r, g, bl)).add_modifier(Modifier::BOLD)
            }
            "pulse" if !app.console => {
                let on = (app.tick / 5).is_multiple_of(2);
                Style::new().fg(p.bg).bg(if on { p.accent } else { p.accent2 }).add_modifier(Modifier::BOLD)
            }
            _ => Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD),
        };
        out.push(Span::raw(" "));
        out.push(Span::styled(label, style));
    }
    out
}

// ----------------------------------------------------------------------------- main
pub fn draw(f: &mut Frame, app: &App) {
    let p = app.palette();
    let area = f.area();
    f.render_widget(Block::new().style(Style::new().bg(p.bg).fg(p.text)), area);
    if let Some(l) = &app.login {
        draw_login(f, app, l, area);
        draw_overlay(f, app, area);
        return;
    }
    let dock_h = if app.voice.is_some() { 3 } else { 2 };
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(5), Constraint::Length(dock_h)]).split(area);
    draw_header(f, app, rows[0]);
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
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let font = app.font();
    let mut s = vec![Span::styled(format!(" {} ", font.title("XX Kaori")), Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD))];
    let me = app.st.me.as_ref().map(|u| u.display().to_string()).unwrap_or_else(|| "…".into());
    let dot = if app.status == "online" || app.status.starts_with("demo") { font.symbols.online } else { font.symbols.offline };
    let dot_color = if app.status == "online" || app.status.starts_with("demo") { status_color(&p, &app.presence) } else { p.warning };
    s.push(Span::styled(format!("  {dot} "), Style::new().fg(dot_color)));
    s.push(Span::styled(me, Style::new().fg(p.text).add_modifier(Modifier::BOLD)));
    s.extend(badge_spans(app, &p));
    if !app.cfg.custom_status.is_empty() {
        s.push(Span::styled(format!("  “{}”", extras::expand(&app.cfg.custom_status, app.ascii())), Style::new().fg(p.muted).add_modifier(Modifier::ITALIC)));
    }
    let n = app.accounts.accounts.len();
    s.push(Span::styled(format!("  [A] {}", if n > 1 { format!("swap ({n})") } else { "accounts".into() }), Style::new().fg(p.accent2)));
    let place = match (&app.active_guild, &app.active_channel) {
        (Some(g), Some(c)) => format!("   {} › {}", app.guild_name(g), app.st.channel(c).map(|c| c.label()).unwrap_or_default()),
        (Some(g), None) => format!("   {}", app.guild_name(g)),
        _ => String::new(),
    };
    s.push(Span::styled(place, Style::new().fg(p.text)));
    let right = format!("{} · {} · {} ", app.cfg.theme, font.label, app.status);
    let used: usize = s.iter().map(|x| x.width()).sum();
    let pad = (area.width as usize).saturating_sub(used + right.width());
    s.push(Span::raw(" ".repeat(pad)));
    s.push(Span::styled(right, Style::new().fg(p.muted)));
    f.render_widget(Paragraph::new(Line::from(s)).style(Style::new().bg(p.panel)), area);
}

fn draw_guilds(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let font = app.font();
    let b = block(&p, &font, "Servers".into(), app.focus == Focus::Guilds);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let hot: Vec<String> = app.st.mentions.iter().filter_map(|c| app.st.channel(c)).map(|c| c.guild()).collect();
    let unread: Vec<String> = app.st.unread.iter().filter_map(|c| app.st.channel(c)).map(|c| c.guild()).collect();
    let lines: Vec<Line> = app
        .guild_ids()
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let icon = if g == DM_GUILD { font.symbols.dm } else { font.symbols.guild };
            let mut name = format!("{icon} {}", app.guild_name(g));
            if hot.contains(g) {
                name.push_str(" (!)");
            } else if unread.contains(g) {
                name.push_str(&format!(" {}", font.symbols.unread));
            }
            let active = app.active_guild.as_deref() == Some(g.as_str());
            let mut st = Style::new().fg(if active || unread.contains(g) { p.text } else { p.muted });
            if active {
                st = st.add_modifier(Modifier::BOLD);
            }
            if hot.contains(g) {
                st = st.fg(p.mention);
            }
            if i == app.guild_sel && app.focus == Focus::Guilds {
                st = st.bg(p.select_bg).fg(p.select_fg);
            }
            Line::from(Span::styled(name, st))
        })
        .collect();
    let skip = app.guild_sel.saturating_sub(inner.height.saturating_sub(1) as usize);
    f.render_widget(Paragraph::new(lines).scroll((skip as u16, 0)), inner);
}

fn draw_channels(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let font = app.font();
    let title = app.active_guild.as_ref().map(|g| app.guild_name(g)).unwrap_or_else(|| "Channels".into());
    let b = block(&p, &font, title, app.focus == Focus::Channels);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let sy = &font.symbols;
    let mut lines: Vec<Line> = vec![];
    let mut sel_line = 0;
    for (i, c) in app.chan_list.iter().enumerate() {
        if i == app.chan_sel {
            sel_line = lines.len();
        }
        if c.is_category() {
            lines.push(Line::from(Span::styled(format!("{} {}", sy.category, c.label().to_uppercase()), Style::new().fg(p.muted).add_modifier(Modifier::ITALIC))));
            continue;
        }
        let prefix = if c.is_voice() { sy.voice } else if c.is_thread() { sy.thread } else if c.is_group_dm() { sy.group } else if c.is_dm() { sy.dm } else { sy.text };
        let indent = if c.is_thread() { "    " } else if c.parent_id.is_some() { "  " } else { "" };
        let unread = app.st.unread.contains(&c.id);
        let mention = app.st.mentions.contains(&c.id);
        let active = app.active_channel.as_deref() == Some(c.id.as_str());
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
        lines.push(Line::from(Span::styled(label, st)));
        for v in roster {
            let me = app.voice.as_ref().filter(|_| v.user_id == app.st.me_id());
            let flags = v.flags();
            let flags = if app.ascii() { flags.replace("deafened", "deaf").replace("camera", "cam") } else { flags };
            lines.push(Line::from(vec![
                Span::raw(format!("{indent}    ")),
                Span::styled(format!("{} ", if me.is_some() { "▸" } else { "·" }), Style::new().fg(p.success)),
                Span::styled(v.name.clone(), Style::new().fg(p.text)),
                Span::styled(format!(" {flags}"), Style::new().fg(p.muted)),
            ]));
        }
    }
    let h = inner.height as usize;
    let skip = sel_line.saturating_sub(h.saturating_sub(2));
    f.render_widget(Paragraph::new(lines).scroll((skip as u16, 0)), inner);
}

/// Lines for one message (without selection highlight).
fn message_lines(app: &App, m: &Message, width: usize, prev: Option<&Message>) -> Vec<Line<'static>> {
    let p = app.palette();
    let font = app.font();
    let compact = app.cfg.density == "compact";
    let me = app.st.me_id();
    let mut out: Vec<Line<'static>> = vec![];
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
            Span::styled(r.author.display().to_string(), Style::new().fg(nick_color(&r.author.id)).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {snippet}"), Style::new().fg(p.muted).add_modifier(Modifier::ITALIC)),
        ]));
    }
    let mut spans = vec![Span::styled(local.format("%H:%M ").to_string(), Style::new().fg(p.muted))];
    let mine = m.author.id == me;
    if mine {
        spans.push(Span::styled("» ", Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
    }
    spans.push(Span::styled(m.author.display().to_string(), Style::new().fg(if mine { p.accent2 } else { nick_color(&m.author.id) }).add_modifier(Modifier::BOLD)));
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
    for md in media_list.iter().take(2) {
        let kind = if md.animated { "GIF" } else { "image" };
        if app.cfg.images == "hide" {
            out.push(Line::from(Span::styled(format!("      [{kind} hidden — O opens it]"), Style::new().fg(p.muted))));
            continue;
        }
        match app.media.get(&md.fetch_url) {
            Some(d) => {
                let cols = (width.saturating_sub(8)).min(44) as u16;
                let rows = if compact { 5 } else { 8 };
                let key = (format!("{}|{}", md.fetch_url, app.cfg.images), cols, rows);
                let cached = app.render_cache.borrow().get(&key).cloned();
                let lines = cached.unwrap_or_else(|| {
                    let l: Vec<Line<'static>> = if app.cfg.images == "ascii" || app.console {
                        media::ascii(&d.frames[0], cols, rows).into_iter().map(|s| Line::from(Span::styled(s, Style::new().fg(p.text)))).collect()
                    } else {
                        media::halfblock(&d.frames[0], cols, rows)
                    };
                    app.render_cache.borrow_mut().insert(key, l.clone());
                    l
                });
                for l in lines {
                    let mut spans = vec![Span::raw("      ")];
                    spans.extend(l.spans);
                    out.push(Line::from(spans));
                }
                out.push(Line::from(Span::styled(format!("      {kind} {}  {}", md.filename, if d.animated() { "▶ O plays it" } else { "O opens it" }), Style::new().fg(p.muted))));
            }
            None => {
                let text = match app.media.error(&md.fetch_url) {
                    Some(e) => format!("      [{kind} unavailable: {} — O opens the link]", e.chars().take(50).collect::<String>()),
                    None => {
                        app.wanted_media.borrow_mut().push(md.fetch_url.clone());
                        format!("      ⏳ loading {kind}…")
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
    out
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
    let mut lines: Vec<Line> = vec![];
    if msgs.is_empty() {
        let hint = if app.active_channel.is_none() { "pick a channel (Tab → channels, Enter)" } else { "no messages yet — say hi!" };
        lines.push(Line::from(Span::styled(hint, Style::new().fg(p.muted))));
    } else {
        let sel = app.msg_sel.unwrap_or(msgs.len() - 1);
        let anchor = if app.msg_sel.is_some() { (sel + 3).min(msgs.len() - 1) } else { msgs.len() - 1 };
        let mut i = anchor as isize;
        let mut stack: Vec<Vec<Line>> = vec![];
        let mut used = 0;
        while i >= 0 && used < h + 2 {
            let idx = i as usize;
            let prev = if idx > 0 { msgs.get(idx - 1) } else { None };
            let mut ml = message_lines(app, &msgs[idx], width, prev);
            if app.msg_sel == Some(idx) || (app.focus == Focus::Messages && app.msg_sel.is_none() && idx == msgs.len() - 1) {
                for l in ml.iter_mut() {
                    *l = l.clone().patch_style(Style::new().bg(p.select_bg));
                }
            }
            used += ml.len();
            stack.push(ml);
            i -= 1;
        }
        if i < 0 && app.st.history_done.contains(app.active_channel.as_deref().unwrap_or("")) {
            stack.push(vec![Line::from(Span::styled("— beginning of the conversation —", Style::new().fg(p.muted)))]);
        } else if i < 0 {
            stack.push(vec![Line::from(Span::styled("↑ at the top loads older messages", Style::new().fg(p.muted)))]);
        }
        for ml in stack.into_iter().rev() {
            lines.extend(ml);
        }
        let skip = lines.len().saturating_sub(h);
        lines.drain(..skip);
    }
    f.render_widget(Paragraph::new(lines), parts[0]);
    // ---- typing line
    let typing = app.active_channel.as_ref().map(|c| app.st.typing_names(c)).unwrap_or_default();
    let typing_text = match typing.len() {
        0 => String::new(),
        1 => format!("{} is typing…", typing[0]),
        2 | 3 => format!("{} are typing…", typing.join(", ")),
        _ => "several people are typing…".into(),
    };
    f.render_widget(Paragraph::new(Span::styled(typing_text, Style::new().fg(p.muted).add_modifier(Modifier::ITALIC))), parts[1]);
    // ---- input
    let mut tags = vec![];
    if let Some(m) = &app.editing {
        let _ = m;
        tags.push("✎ editing — Enter saves, Esc cancels".to_string());
    } else if let Some(r) = &app.reply_to {
        tags.push(format!("{} replying to {} — Esc cancels", font.symbols.reply, r.author.display()));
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
        f.render_widget(Paragraph::new(Span::styled(format!("Message #{ch}… (I to type, F5 image, F6 GIF)"), Style::new().fg(p.muted))), iarea);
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
    let members = app.active_channel.as_ref().and_then(|c| app.st.channel(c)).map(|c| app.st.members_for(c)).unwrap_or_default();
    let online = members.iter().filter(|m| m.status != "offline").count();
    let b = block(&p, &font, format!("Members {online}/{}", members.len()), false);
    let inner = b.inner(area);
    f.render_widget(b, area);
    let mut lines = vec![];
    let mut group = String::new();
    for m in &members {
        if m.group != group {
            group = m.group.clone();
            let count = members.iter().filter(|x| x.group == group).count();
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.push(Line::from(Span::styled(format!("{} — {count}", group.to_uppercase()), Style::new().fg(p.muted).add_modifier(Modifier::BOLD))));
        }
        let dot = if m.status == "offline" { font.symbols.offline } else { font.symbols.online };
        let mut s = vec![
            Span::styled(format!("{dot} "), Style::new().fg(status_color(&p, &m.status))),
            Span::styled(m.display(), Style::new().fg(if m.status == "offline" { p.muted } else { p.text })),
        ];
        if m.user.bot {
            s.push(Span::styled(" BOT", Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
        }
        if m.status == "idle" || m.status == "dnd" {
            s.push(Span::styled(format!(" ({})", m.status), Style::new().fg(p.muted)));
        }
        lines.push(Line::from(s));
    }
    if members.is_empty() {
        lines.push(Line::from(Span::styled("no member list here", Style::new().fg(p.muted))));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn hint_spans(p: &Palette, hints: &[(&str, &str)]) -> Vec<Span<'static>> {
    let mut v = vec![];
    for (k, l) in hints {
        v.push(Span::styled(format!("[{k}]"), Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
        v.push(Span::styled(format!(" {l}  "), Style::new().fg(p.text)));
    }
    v
}

fn draw_dock(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    let mut rows = vec![];
    if let Some(v) = &app.voice {
        let names: Vec<String> = app.st.roster.in_channel(&v.channel_id).iter().map(|s| s.name.clone()).collect();
        let mut s = vec![Span::styled(" VOICE ", Style::new().fg(p.bg).bg(p.success).add_modifier(Modifier::BOLD)), Span::styled(format!(" {}  ", v.channel_name), Style::new().fg(p.text).add_modifier(Modifier::BOLD))];
        for (k, l, on) in [("M", "Mic", !v.self_mute), ("D", "Sound", !v.self_deaf)] {
            s.push(Span::styled(format!("[{k}] "), Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
            s.push(Span::styled(format!("{l}: {}  ", if on { "on" } else { "off" }), Style::new().fg(if on { p.success } else { p.error })));
        }
        s.push(Span::styled("[P] ", Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
        s.push(Span::styled(if v.ptt { "Push-to-talk  " } else { "Voice activity  " }, Style::new().fg(p.text)));
        s.push(Span::styled("[L] ", Style::new().fg(p.accent).add_modifier(Modifier::BOLD)));
        s.push(Span::styled("Leave  ", Style::new().fg(p.text)));
        s.push(Span::styled(format!("{} · monitoring mode, no audio", names.join(", ")), Style::new().fg(p.muted)));
        rows.push(Line::from(s));
    }
    let hints: Vec<(&str, &str)> = match app.focus {
        Focus::Input => vec![("Enter", "Send"), ("Esc", "Messages"), ("F5", "Image"), ("F6", "GIF"), ("↑", "History"), ("Tab", "Panels"), ("F1", "Help")],
        Focus::Messages => vec![("↑↓", "Select"), ("Enter", "Actions"), ("R", "Reply"), ("E", "Edit"), ("O", "Open media"), ("I", "Write"), ("S", "Settings"), ("A", "Accounts"), ("V", "Voice"), ("F", "Find"), ("?", "Help")],
        Focus::Channels => vec![("↑↓", "Move"), ("Enter", "Open / join voice"), ("R", "Mark read"), ("Tab", "Panels"), ("S", "Settings"), ("A", "Accounts"), ("V", "Voice"), ("?", "Help")],
        Focus::Guilds => vec![("↑↓", "Move"), ("Enter", "Open"), ("Tab", "Panels"), ("S", "Settings"), ("A", "Accounts"), ("V", "Voice"), ("F", "Find"), ("?", "Help")],
    };
    let mut h = hint_spans(&p, &hints);
    if app.voice.is_some() && app.focus != Focus::Input {
        h.extend(hint_spans(&p, &[("M", "Mic"), ("D", "Sound"), ("L", "Leave")]));
    }
    rows.push(Line::from(h));
    let mut s = vec![
        Span::styled(" telemetry: OFF ", Style::new().fg(p.success).add_modifier(Modifier::BOLD)),
        Span::styled(if app.cfg.strict_api_only { "· strict " } else { "· strict: OFF " }, Style::new().fg(if app.cfg.strict_api_only { p.success } else { p.warning })),
        Span::styled(format!("· net: {} ", if app.demo { "none (demo)".into() } else { app.cfg.allowed_hosts().join(", ") }), Style::new().fg(p.muted)),
    ];
    if let Some(n) = app.current_notice() {
        s.push(Span::styled("│ ", Style::new().fg(p.border)));
        s.push(Span::styled(n.text.clone(), Style::new().fg(if n.error { p.error } else { p.accent2 })));
    }
    rows.push(Line::from(s));
    f.render_widget(Paragraph::new(rows).style(Style::new().bg(p.panel)), area);
}

// ----------------------------------------------------------------------------- login
fn field<'a>(p: &Palette, label: &str, value: (String, usize), focused: bool, width: u16) -> (Paragraph<'a>, Option<u16>) {
    let style = if focused { Style::new().fg(p.select_fg).bg(p.select_bg) } else { Style::new().fg(p.text).bg(p.panel) };
    let _ = width;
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
    let h = 20 + saved.len().min(6) as u16;
    let r = centered(area, 92, h);
    let b = block(&p, &font, "XX Kaori — log in to your Discord account".into(), true);
    let inner = b.inner(r).inner(Margin::new(2, 1));
    f.render_widget(Clear, r);
    f.render_widget(b, r);
    let mut y = inner.y;
    let line = |f: &mut Frame, y: &mut u16, text: Line| {
        f.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), Rect { x: inner.x, y: *y, width: inner.width, height: 1 });
        *y += 1;
    };
    line(f, &mut y, Line::from(Span::styled(format!("API: {}", app.cfg.api_base_url), Style::new().fg(p.muted))));
    let warn = "⚠ Third-party clients for user accounts are against Discord's Terms of Service; Discord may lock or terminate the account. XX Kaori doesn't disguise itself and automates nothing.";
    f.render_widget(Paragraph::new(Span::styled(warn, Style::new().fg(p.warning))).wrap(Wrap { trim: true }), Rect { x: inner.x, y, width: inner.width, height: 2 });
    y += 3;
    if !saved.is_empty() {
        line(f, &mut y, Line::from(Span::styled("Saved accounts — Enter to continue", Style::new().fg(p.text).add_modifier(Modifier::BOLD))));
        for (i, a) in saved.iter().take(6).enumerate() {
            let sel = l.field == 0 && i == l.saved;
            let st = if sel { Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) };
            line(f, &mut y, Line::from(vec![
                Span::styled(format!(" {:<2} ", a.initials()), Style::new().fg(Color::Black).bg(nick_color(&a.user_id)).add_modifier(Modifier::BOLD)),
                Span::styled(format!(" {}  {}  id {}  token {}", a.display, a.handle(), a.user_id, a.masked_token()), st),
            ]));
        }
        y += 1;
    }
    let w = inner.width;
    let mut cursor: Option<(u16, u16)> = None;
    let mut put = |f: &mut Frame, y: &mut u16, label: &str, title: &str, e: &crate::ui::input::LineEdit, focused: bool, mask: bool| {
        line(f, y, Line::from(Span::styled(title.to_string(), Style::new().fg(p.text).add_modifier(Modifier::BOLD))));
        let (para, cur) = field(&p, label, e.view(w as usize - 2, mask), focused, w);
        let rect = Rect { x: inner.x, y: *y, width: w, height: 1 };
        f.render_widget(para, rect);
        if let Some(c) = cur {
            cursor = Some((rect.x + c, rect.y));
        }
        *y += 2;
    };
    put(f, &mut y, "paste your account token (hidden) — Enter", "1) Account token", &l.token, l.field == 1, true);
    put(f, &mut y, "email or phone", "2) Email / phone + password", &l.login, l.field == 2, false);
    y -= 1;
    put(f, &mut y, "password (hidden) — Enter logs in", "", &l.password, l.field == 3, true);
    if l.ticket.is_some() {
        put(f, &mut y, "6-digit code or 8-char backup code — Enter", "2FA code", &l.mfa, l.field == 4, false);
    }
    let st = if l.error { Style::new().fg(p.error).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.accent2) };
    f.render_widget(Paragraph::new(Span::styled(if l.busy { format!("⏳ {}", l.status) } else { l.status.clone() }, st)).wrap(Wrap { trim: true }), Rect { x: inner.x, y, width: w, height: 2 });
    let hint = Line::from(hint_spans(&p, &[("Tab/↑↓", "Field"), ("Enter", "Submit"), ("F2", "Theme"), ("Ctrl+Q", "Quit")]));
    f.render_widget(Paragraph::new(hint), Rect { x: inner.x, y: r.y + r.height - 2, width: w, height: 1 });
    if let Some(c) = cursor
        && matches!(app.overlay, Overlay::None) {
            f.set_cursor_position(c);
        }
}

// ----------------------------------------------------------------------------- overlays
fn popup<'a>(f: &mut Frame, app: &App, area: Rect, w: u16, h: u16, title: String) -> Rect {
    let p = app.palette();
    let r = centered(area, w, h);
    f.render_widget(Clear, r);
    let b = block(&p, &app.font(), title, true).style(Style::new().bg(p.panel).fg(p.text));
    let inner = b.inner(r);
    f.render_widget(b, r);
    inner.inner(Margin::new(1, 0))
}

fn list(f: &mut Frame, p: &Palette, area: Rect, items: &[String], sel: usize) {
    let h = area.height as usize;
    let skip = sel.saturating_sub(h.saturating_sub(1));
    let lines: Vec<Line> = items
        .iter()
        .enumerate()
        .skip(skip)
        .take(h)
        .map(|(i, t)| {
            let st = if i == sel { Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) };
            Line::from(Span::styled(format!("{} {t}", if i == sel { "▸" } else { " " }), st))
        })
        .collect();
    f.render_widget(Paragraph::new(lines), area);
}

fn draw_overlay(f: &mut Frame, app: &App, area: Rect) {
    let p = app.palette();
    match &app.overlay {
        Overlay::None => {}
        Overlay::Help => {
            let inner = popup(f, app, area, 100, HELP_KEYS.len() as u16 + 6, "Help — hotkeys & commands (Esc closes)".into());
            let mut lines: Vec<Line> = HELP_KEYS
                .iter()
                .map(|(k, d)| Line::from(vec![Span::styled(format!("{k:<30}"), Style::new().fg(p.accent).add_modifier(Modifier::BOLD)), Span::styled(d.to_string(), Style::new().fg(p.text))]))
                .collect();
            lines.push(Line::default());
            lines.push(Line::from(Span::styled("Local perks (badges, status, bookmarks) are cosmetic and only visible to you.", Style::new().fg(p.muted))));
            f.render_widget(Paragraph::new(lines), inner);
        }
        Overlay::Menu(m) => {
            let inner = popup(f, app, area, 84, m.items.len().min(18) as u16 + 4, m.title.clone());
            let items: Vec<String> = m.items.iter().map(|(t, _)| t.clone()).collect();
            let rows = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
            list(f, &p, rows[0], &items, m.sel);
            f.render_widget(Paragraph::new(Line::from(hint_spans(&p, &[("↑↓", "Move"), ("Enter", "Choose"), ("Esc", "Cancel")]))), rows[1]);
        }
        Overlay::Accounts(sel) => {
            let accs = &app.accounts.accounts;
            let inner = popup(f, app, area, 96, accs.len().min(10) as u16 + 8, "Accounts".into());
            let me = app.st.me_id();
            let profile = app.st.me.as_ref().map(|u| format!("you: {} {} · id {} · Discord Nitro: {} · status: {}", u.display(), u.handle(), u.id, u.nitro(), app.presence)).unwrap_or_default();
            let mut lines = vec![Line::from(Span::styled(profile, Style::new().fg(p.accent2))), Line::from(Span::styled(
                format!("stored in {} (0600) · status: o online · i idle · d dnd · v invisible", app.accounts.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "memory".into())),
                Style::new().fg(p.muted),
            ))];
            for (i, a) in accs.iter().enumerate() {
                let active = a.user_id == me;
                let status = if active { app.presence.clone() } else { "offline".into() };
                let st = if i == *sel { Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) };
                lines.push(Line::from(vec![
                    Span::styled(format!(" {:<2} ", a.initials()), Style::new().fg(Color::Black).bg(nick_color(&a.user_id)).add_modifier(Modifier::BOLD)),
                    Span::styled(format!(" {} ", if active { "●" } else { "○" }), Style::new().fg(status_color(&p, &status))),
                    Span::styled(format!("{}  {}  id {}{}", a.display, a.handle(), a.user_id, if active { "  ◀ active" } else { "" }), st),
                    Span::styled(a.last_channel.as_ref().map(|c| format!("  last: {c}")).unwrap_or_default(), Style::new().fg(p.muted)),
                ]));
            }
            if accs.is_empty() {
                lines.push(Line::from(Span::styled("no saved accounts yet — N adds one", Style::new().fg(p.muted))));
            }
            lines.push(Line::default());
            lines.push(Line::from(hint_spans(&p, &[("Enter", "Swap"), ("N", "Add"), ("Del", "Remove"), ("L", "Log out"), ("Esc", "Close")])));
            f.render_widget(Paragraph::new(lines), inner);
        }
        Overlay::Settings(s) => {
            let r = area.inner(Margin::new(2, 1));
            f.render_widget(Clear, r);
            let b = block(&p, &app.font(), "Settings — changes apply immediately and are saved · Esc closes".into(), true).style(Style::new().bg(p.panel));
            let inner = b.inner(r).inner(Margin::new(1, 0));
            f.render_widget(b, r);
            let tabs = App::settings_tabs();
            let mut tl = vec![];
            for (i, (name, _)) in tabs.iter().enumerate() {
                let st = if i == s.tab { Style::new().fg(p.bg).bg(p.accent).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.muted) };
                tl.push(Span::styled(format!(" {name} "), st));
                tl.push(Span::raw(" "));
            }
            let mut lines = vec![Line::from(tl), Line::default()];
            for (i, it) in tabs[s.tab].1.iter().enumerate() {
                let cur = app.setting_value(it.key);
                let sel = i == s.item;
                let label_st = if sel { Style::new().fg(p.select_fg).bg(p.select_bg).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.text) };
                let mut spans = vec![Span::styled(format!("{} {:<40}", if sel { "▸" } else { " " }, it.label), label_st)];
                match &it.kind {
                    SettingKind::Choice(opts) => {
                        for (l, v) in opts {
                            let on = *v == cur;
                            spans.push(Span::styled(format!(" {} {l} ", if on { "◉" } else { "○" }), if on { Style::new().fg(p.accent).add_modifier(Modifier::BOLD) } else { Style::new().fg(p.muted) }));
                        }
                    }
                    SettingKind::Toggle => {
                        let on = cur == "true";
                        spans.push(Span::styled(if on { " [■ on ] " } else { " [  off□] " }, Style::new().fg(if on { p.success } else { p.muted }).add_modifier(Modifier::BOLD)));
                    }
                    SettingKind::Text => match (&s.editing, sel) {
                        (Some(e), true) => {
                            let (t, _) = e.view(50, it.key == "default_xor_key");
                            spans.push(Span::styled(format!(" {t}▏"), Style::new().fg(p.select_fg).bg(p.select_bg)));
                        }
                        _ => spans.push(Span::styled(format!(" {}", if cur.is_empty() { "(not set — Enter to edit)".into() } else { cur }), Style::new().fg(p.accent2))),
                    },
                    SettingKind::Info => spans.push(Span::styled(format!(" {cur}"), Style::new().fg(p.muted).add_modifier(Modifier::ITALIC))),
                }
                lines.push(Line::from(spans));
            }
            lines.push(Line::default());
            if s.tab == 3 {
                lines.push(Line::from(Span::styled("Your saved login token is sent to API_BASE_URL — only use servers you trust.", Style::new().fg(p.warning))));
            }
            if s.tab == 2 {
                lines.push(Line::from(Span::styled("Voice channels work in monitoring mode: join/leave, mute/deafen flags, who's there. Device choices are saved for later.", Style::new().fg(p.muted))));
            }
            let hint = hint_spans(&p, &[("←→", "Tabs"), ("↑↓", "Move"), ("Enter/Space", "Change"), ("Esc", "Close")]);
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
            f.render_widget(Paragraph::new(Line::from(hint)), Rect { x: inner.x, y: inner.y + inner.height.saturating_sub(1), width: inner.width, height: 1 });
        }
        Overlay::Captcha(c) => {
            let inner = popup(f, app, area, 100, 16, format!("Discord wants a CAPTCHA to {}", c.action));
            let mut lines = vec![];
            if c.challenge.previous_rejected() {
                lines.push(Line::from(Span::styled("The previous answer was rejected or expired — solve it again.", Style::new().fg(p.error).add_modifier(Modifier::BOLD))));
            }
            lines.push(Line::from(Span::styled(format!("You solve it (XX Kaori never solves CAPTCHAs itself); then the same action is retried.  {}", c.challenge.describe()), Style::new().fg(p.muted))));
            lines.push(Line::default());
            lines.push(Line::from(Span::styled(format!("Link: {}", if c.url.is_empty() { "(no helper page)".into() } else { c.url.clone() }), Style::new().fg(p.accent).add_modifier(Modifier::BOLD))));
            lines.push(Line::from(Span::styled(c.status.clone(), Style::new().fg(p.text))));
            lines.push(Line::default());
            lines.push(Line::from(Span::styled("…or paste the solved token:", Style::new().fg(p.text))));
            let (t, cur) = c.token.view(inner.width as usize - 2, false);
            lines.push(Line::from(Span::styled(format!(" {t} "), Style::new().fg(p.select_fg).bg(p.select_bg))));
            lines.push(Line::default());
            lines.push(Line::from(hint_spans(&p, &[("Enter", "Submit token"), ("F3", "Open in browser"), ("F4", "Copy link"), ("Esc", "Cancel action")])));
            let y_input = inner.y + lines.len() as u16 - 3;
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
            f.set_cursor_position((inner.x + 1 + cur as u16, y_input));
        }
        Overlay::Viewer(v) => {
            f.render_widget(Clear, area);
            f.render_widget(Block::new().style(Style::new().bg(p.bg)), area);
            let rows = Layout::vertical([Constraint::Min(3), Constraint::Length(2)]).split(area);
            let frame = &v.decoded.frames[v.frame % v.decoded.frames.len()];
            let (cols, h) = (rows[0].width.saturating_sub(2), rows[0].height);
            let lines: Vec<Line> = if app.cfg.images == "ascii" || app.console {
                media::ascii(frame, cols, h).into_iter().map(Line::from).collect()
            } else {
                media::halfblock(frame, cols, h)
            };
            let w = lines.first().map(|l| l.width()).unwrap_or(0) as u16;
            let img_area = Rect { x: rows[0].x + rows[0].width.saturating_sub(w) / 2, y: rows[0].y + rows[0].height.saturating_sub(lines.len() as u16) / 2, width: w.min(rows[0].width), height: (lines.len() as u16).min(rows[0].height) };
            f.render_widget(Paragraph::new(lines), img_area);
            let d = &v.decoded;
            let state = if d.animated() { format!("  frame {}/{} {}", v.frame + 1, d.frames.len(), if v.playing { "▶ playing" } else { "⏸ paused" }) } else { String::new() };
            let proto = media::detect_graphics(&app.env);
            let info = Line::from(Span::styled(format!("{}  {}×{} {}{state}", v.media.filename, d.width, d.height, d.format.to_uppercase()), Style::new().fg(p.text)));
            let mut hints = vec![("Space", "Pause/play"), ("←→", "Frame"), ("O", "Open original"), ("Esc", "Back")];
            if proto.is_some() {
                hints.insert(2, ("H", "High quality"));
            }
            f.render_widget(Paragraph::new(vec![info, Line::from(hint_spans(&p, &hints))]).alignment(Alignment::Center), rows[1]);
        }
        Overlay::Files(fp) => {
            let inner = popup(f, app, area, 90, 24, format!("Attach an image — {}", fp.dir.display()));
            let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1), Constraint::Length(1)]).split(inner);
            let (t, _) = fp.path.view(rows[0].width as usize, false);
            f.render_widget(Paragraph::new(Span::styled(if fp.typing { format!("path: {t}") } else { "P or / types a path · ← parent folder".into() }, Style::new().fg(if fp.typing { p.select_fg } else { p.muted }).bg(if fp.typing { p.select_bg } else { p.panel }))), rows[0]);
            let items: Vec<String> = fp.entries.iter().map(|(n, d)| if *d { format!("📁 {n}/") } else { format!("🖼 {n}") }).collect();
            if items.is_empty() {
                f.render_widget(Paragraph::new(Span::styled("no images or folders here", Style::new().fg(p.muted))), rows[1]);
            } else {
                list(f, &p, rows[1], &items, fp.sel);
            }
            f.render_widget(Paragraph::new(Span::styled(fp.error.clone(), Style::new().fg(p.error))), rows[2]);
            f.render_widget(Paragraph::new(Line::from(hint_spans(&p, &[("↑↓", "Move"), ("Enter", "Open / send"), ("←", "Up"), ("P", "Type path"), ("Esc", "Cancel")]))), rows[3]);
        }
        Overlay::Gifs(g) => {
            let inner = popup(f, app, area, 96, 22, "Send a GIF".into());
            let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1), Constraint::Length(1)]).split(inner);
            let (t, cur) = g.query.view(rows[0].width as usize - 10, false);
            f.render_widget(Paragraph::new(Span::styled(format!("search: {t}"), Style::new().fg(p.select_fg).bg(p.select_bg))), rows[0]);
            f.set_cursor_position((rows[0].x + 8 + cur as u16, rows[0].y));
            let cols = Layout::horizontal([Constraint::Min(20), Constraint::Length(34)]).split(rows[1]);
            let items: Vec<String> = g.results.iter().map(|(t, _, _)| t.clone()).collect();
            list(f, &p, cols[0], &items, g.sel);
            if let Some((_, _, prev)) = g.results.get(g.sel)
                && !prev.is_empty() {
                    match app.media.get(prev) {
                        Some(d) => f.render_widget(Paragraph::new(media::halfblock(&d.frames[0], 32, 8)), cols[1]),
                        None => {
                            if app.media.error(prev).is_none() {
                                app.wanted_media.borrow_mut().push(prev.clone());
                            }
                            f.render_widget(Paragraph::new(Span::styled("⏳ preview…", Style::new().fg(p.muted))), cols[1]);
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

pub fn banner_lines(text: &str, font: &FontStyle, width: usize) -> Option<Vec<String>> {
    fonts::pixel_banner(text, font.banner_ink?, width)
}
