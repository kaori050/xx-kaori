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
    muted: rgb(0x4a8a58),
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
}
