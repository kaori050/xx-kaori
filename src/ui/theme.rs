//! Three built-in themes. Colours are truecolor; on 16-colour consoles crossterm
//! downgrades them automatically.

use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub name: &'static str,
    pub bg: Color,
    pub surface: Color,
    pub panel: Color,
    pub border: Color,
    pub border_focus: Color,
    pub accent: Color,
    pub accent2: Color,
    pub text: Color,
    pub muted: Color,
    pub select_bg: Color,
    pub select_fg: Color,
    pub mention: Color,
    pub online: Color,
    pub idle: Color,
    pub dnd: Color,
    pub error: Color,
    pub success: Color,
    pub warning: Color,
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const BLACK: Palette = Palette {
    name: "black",
    bg: rgb(0x000000),
    surface: rgb(0x050505),
    panel: rgb(0x0e0e10),
    border: rgb(0x2a2a2e),
    border_focus: rgb(0xf5f5f7),
    accent: rgb(0xff4d6d),
    accent2: rgb(0xc9c9d1),
    text: rgb(0xededf0),
    muted: rgb(0x75757d),
    select_bg: rgb(0x1c1c22),
    select_fg: rgb(0xffffff),
    mention: rgb(0xffd166),
    online: rgb(0x3ddc84),
    idle: rgb(0xf0b232),
    dnd: rgb(0xf23f43),
    error: rgb(0xff5c6c),
    success: rgb(0x3ddc84),
    warning: rgb(0xf0b232),
};

pub const BLUE: Palette = Palette {
    name: "blue",
    bg: rgb(0x070d1a),
    surface: rgb(0x0b1426),
    panel: rgb(0x0f1c34),
    border: rgb(0x1f3a63),
    border_focus: rgb(0x7cc8ff),
    accent: rgb(0x4fb3ff),
    accent2: rgb(0x9bd7ff),
    text: rgb(0xdcecff),
    muted: rgb(0x6b88b0),
    select_bg: rgb(0x16325a),
    select_fg: rgb(0xeaf6ff),
    mention: rgb(0xffe08a),
    online: rgb(0x4fd1c5),
    idle: rgb(0xf6c177),
    dnd: rgb(0xf7768e),
    error: rgb(0xf7768e),
    success: rgb(0x4fd1c5),
    warning: rgb(0xf6c177),
};

pub const GREEN: Palette = Palette {
    name: "green",
    bg: rgb(0x010802),
    surface: rgb(0x031006),
    panel: rgb(0x05180a),
    border: rgb(0x16502a),
    border_focus: rgb(0x39ff6a),
    accent: rgb(0x22e55a),
    accent2: rgb(0x9dffb8),
    text: rgb(0xc8f7d2),
    muted: rgb(0x5a9a68),
    select_bg: rgb(0x0c3a19),
    select_fg: rgb(0xeafff0),
    mention: rgb(0xffe066),
    online: rgb(0x39ff6a),
    idle: rgb(0xe8d44d),
    dnd: rgb(0xff5f5f),
    error: rgb(0xff5f5f),
    success: rgb(0x39ff6a),
    warning: rgb(0xe8d44d),
};

pub fn palette(name: &str) -> Palette {
    match name {
        "blue" => BLUE,
        "green" => GREEN,
        _ => BLACK,
    }
}

/// Accent presets offered in Settings → Colours (name, label, colour).
pub const ACCENTS: [(&str, &str, u32); 12] = [
    ("cyan", "Cyan", 0x22d3ee),
    ("magenta", "Magenta", 0xff4fd8),
    ("amber", "Amber / gold", 0xffb020),
    ("crimson", "Crimson", 0xff3355),
    ("violet", "Violet", 0xa78bfa),
    ("lime", "Lime", 0xa3e635),
    ("ice", "Ice blue", 0x9be7ff),
    ("slate", "Slate", 0x94a3b8),
    ("rose", "Rose", 0xff8fab),
    ("orange", "Orange", 0xff7a1a),
    ("teal", "Teal", 0x2dd4bf),
    ("white", "White", 0xf5f5f7),
];
pub const ACCENT_NAMES: [&str; 12] = ["cyan", "magenta", "amber", "crimson", "violet", "lime", "ice", "slate", "rose", "orange", "teal", "white"];

/// A preset name or `#rrggbb` / `rrggbb` → colour.
pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim();
    if let Some((_, _, hex)) = ACCENTS.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(s)) {
        return Some(rgb(*hex));
    }
    let h = s.strip_prefix('#').unwrap_or(s);
    if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        return u32::from_str_radix(h, 16).ok().map(rgb);
    }
    None
}

pub fn to_rgb(c: Color) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (200, 200, 200),
    }
}

/// Mix two colours: t=0 → a, t=1 → b.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let ((r1, g1, b1), (r2, g2, b2)) = (to_rgb(a), to_rgb(b));
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;
    Color::Rgb(f(r1, r2), f(g1, g2), f(b1, b2))
}

fn luminance(c: Color) -> f32 {
    let (r, g, b) = to_rgb(c);
    let f = |v: u8| {
        let c = v as f32 / 255.0;
        if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
}

/// WCAG contrast ratio (1..21).
pub fn contrast(a: Color, b: Color) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Move `c` towards white (on dark backgrounds) until it reaches `min` contrast with `bg`.
pub fn readable(c: Color, bg: Color, min: f32) -> Color {
    let target = if luminance(bg) < 0.4 { Color::Rgb(255, 255, 255) } else { Color::Rgb(0, 0, 0) };
    let mut out = c;
    let mut t = 0.0;
    while contrast(out, bg) < min && t < 1.0 {
        t += 0.1;
        out = mix(c, target, t);
    }
    out
}

/// Theme + user colour choices. `accent`/`border`: "theme", "accent" (border only), preset or hex.
pub fn customized(theme: &str, accent: &str, border: &str) -> Palette {
    let mut p = palette(theme);
    if let Some(a) = parse_color(accent).filter(|_| accent != "theme") {
        // a very dark custom accent would make labels on it (and the accent text) unreadable
        let a = readable(a, p.panel, 4.0);
        p.accent = a;
        p.accent2 = mix(a, p.text, 0.45);
        p.border_focus = a;
        p.select_bg = mix(p.bg, a, 0.22);
    }
    match border {
        "theme" | "" => {}
        "accent" => p.border = mix(p.bg, p.accent, 0.55),
        other => {
            if let Some(c) = parse_color(other) {
                p.border = readable(c, p.surface, 1.6);
            }
        }
    }
    p
}

pub fn next_theme(current: &str) -> &'static str {
    match current {
        "black" => "blue",
        "blue" => "green",
        _ => "black",
    }
}

/// Stable, readable colour per user (nicknames).
pub fn nick_color(id: &str) -> Color {
    const NICKS: [u32; 12] = [0xff7a90, 0xffb86c, 0xf1fa8c, 0x50fa7b, 0x8be9fd, 0x7aa2ff, 0xbd93f9, 0xff79c6, 0x5ef1d0, 0xffd166, 0xc3e88d, 0x89ddff];
    let h = id.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    rgb(NICKS[(h % NICKS.len() as u32) as usize])
}

pub fn status_color(p: &Palette, status: &str) -> Color {
    match status {
        "online" => p.online,
        "idle" => p.idle,
        "dnd" => p.dnd,
        _ => p.muted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_cycle_and_differ() {
        assert_eq!(next_theme("black"), "blue");
        assert_eq!(next_theme("blue"), "green");
        assert_eq!(next_theme("green"), "black");
        assert_eq!(palette("blue").name, "blue");
        assert_eq!(palette("nope").name, "black");
        assert_ne!(BLACK.accent, GREEN.accent);
        assert_eq!(BLACK.bg, Color::Rgb(0, 0, 0));
        assert_eq!(nick_color("42"), nick_color("42"));
    }

    #[test]
    fn accents_hex_and_custom_palettes() {
        assert_eq!(parse_color("#ff0080"), Some(Color::Rgb(255, 0, 128)));
        assert_eq!(parse_color("00ff00"), Some(Color::Rgb(0, 255, 0)));
        assert_eq!(parse_color("Cyan"), Some(rgb(0x22d3ee)));
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("nope"), None);
        let p = customized("black", "magenta", "accent");
        assert_eq!(p.accent, rgb(0xff4fd8));
        assert_eq!(p.border_focus, p.accent);
        assert_ne!(p.border, BLACK.border);
        let same = customized("blue", "theme", "theme");
        assert_eq!(same, BLUE);
        assert_eq!(customized("green", "#000000", "#ffffff").border, Color::Rgb(255, 255, 255));
        assert_eq!(mix(Color::Rgb(0, 0, 0), Color::Rgb(200, 100, 0), 0.5), Color::Rgb(100, 50, 0));
        // unreadable custom colours are brightened just enough
        let dark = customized("black", "#101010", "#000000");
        assert!(contrast(dark.accent, dark.panel) >= 4.0 && contrast(dark.bg, dark.accent) >= 4.0);
        assert!(contrast(dark.border, dark.surface) >= 1.6);
        // every built-in theme keeps body text and secondary text readable
        for t in [BLACK, BLUE, GREEN] {
            assert!(contrast(t.text, t.surface) >= 7.0, "{}", t.name);
            assert!(contrast(t.muted, t.panel) >= 4.2, "{}", t.name);
            assert!(contrast(t.select_fg, t.select_bg) >= 7.0, "{}", t.name);
            assert!(contrast(t.bg, t.accent) >= 4.5, "{}", t.name);
        }
    }
}
