//! Font styles inside the TUI + terminal-emulator font config generator.
//!
//! A TUI can't change the terminal's font, but it can change *what* it draws:
//! symbols, letter case, border style, big pixel-font banners. The real font lives in the
//! emulator's config — `snippet()` writes that for Kitty, Foot, Alacritty and friends.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ratatui::symbols::border;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Symbols {
    pub guild: &'static str,
    pub dm: &'static str,
    pub text: &'static str,
    pub voice: &'static str,
    pub category: &'static str,
    pub thread: &'static str,
    pub group: &'static str,
    pub unread: &'static str,
    pub online: &'static str,
    pub offline: &'static str,
    pub lock: &'static str,
    pub saved: &'static str,
    pub reply: &'static str,
    pub file: &'static str,
}

const DEFAULT: Symbols = Symbols {
    guild: "◆", dm: "@", text: "#", voice: "♪", category: "▾", thread: "└", group: "◎", unread: "•",
    online: "●", offline: "○", lock: "🔒", saved: "★", reply: "↳", file: "📎",
};
const NERD: Symbols = Symbols {
    guild: "\u{f233}", dm: "\u{f1fa}", text: "\u{f292}", voice: "\u{f028}", category: "\u{f07c}", thread: "\u{f086}",
    group: "\u{f0c0}", unread: "\u{f111}", online: "\u{f111}", offline: "\u{f10c}", lock: "\u{f023}", saved: "\u{f005}",
    reply: "\u{f112}", file: "\u{f0c6}",
};
const ASCII: Symbols = Symbols {
    guild: "*", dm: "@", text: "#", voice: "~", category: "+", thread: "`-", group: "&", unread: "*",
    online: "o", offline: ".", lock: "[x]", saved: "(*)", reply: "->", file: "[f]",
};

pub const ASCII_BORDER: border::Set = border::Set {
    top_left: "+", top_right: "+", bottom_left: "+", bottom_right: "+",
    vertical_left: "|", vertical_right: "|", horizontal_top: "-", horizontal_bottom: "-",
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontStyle {
    pub name: &'static str,
    pub label: &'static str,
    pub symbols: Symbols,
    pub border: border::Set<'static>,
    pub upper_titles: bool,
    pub spaced_titles: bool,
    pub bold: bool,
    pub banner_ink: Option<char>,
}

pub fn style(name: &str) -> FontStyle {
    match name {
        "bold-headers" | "mono-bold" => FontStyle {
            name: "bold-headers", label: "Bold Headers", symbols: DEFAULT, border: border::THICK,
            upper_titles: true, spaced_titles: false, bold: true, banner_ink: Some('█'),
        },
        "nerd-icons" | "nerd-glyphs" => FontStyle {
            name: "nerd-icons", label: "Nerd Icons", symbols: NERD, border: border::ROUNDED,
            upper_titles: false, spaced_titles: false, bold: false, banner_ink: None,
        },
        "retro-ascii" | "ascii" => FontStyle {
            name: "retro-ascii", label: "Retro ASCII", symbols: ASCII, border: ASCII_BORDER,
            upper_titles: true, spaced_titles: true, bold: true, banner_ink: Some('#'),
        },
        _ => FontStyle {
            name: "default", label: "Default", symbols: DEFAULT, border: border::ROUNDED,
            upper_titles: false, spaced_titles: false, bold: false, banner_ink: None,
        },
    }
}

pub fn next_style(current: &str) -> &'static str {
    match style(current).name {
        "default" => "bold-headers",
        "bold-headers" => "nerd-icons",
        "nerd-icons" => "retro-ascii",
        _ => "default",
    }
}

impl FontStyle {
    pub fn title(&self, text: &str) -> String {
        if self.spaced_titles {
            text.to_uppercase().chars().map(String::from).collect::<Vec<_>>().join(" ")
        } else if self.upper_titles {
            text.to_uppercase()
        } else {
            text.to_string()
        }
    }
}

// 3x5 pixel font; rows separated by '|', '#' = ink.
fn glyph(c: char) -> Option<&'static str> {
    Some(match c {
        'A' => ".#.|#.#|###|#.#|#.#", 'B' => "##.|#.#|##.|#.#|##.", 'C' => ".##|#..|#..|#..|.##", 'D' => "##.|#.#|#.#|#.#|##.",
        'E' => "###|#..|##.|#..|###", 'F' => "###|#..|##.|#..|#..", 'G' => ".##|#..|#.#|#.#|.##", 'H' => "#.#|#.#|###|#.#|#.#",
        'I' => "###|.#.|.#.|.#.|###", 'J' => "..#|..#|..#|#.#|.#.", 'K' => "#.#|#.#|##.|#.#|#.#", 'L' => "#..|#..|#..|#..|###",
        'M' => "#.#|###|###|#.#|#.#", 'N' => "##.|#.#|#.#|#.#|#.#", 'O' => ".#.|#.#|#.#|#.#|.#.", 'P' => "##.|#.#|##.|#..|#..",
        'Q' => ".#.|#.#|#.#|##.|.##", 'R' => "##.|#.#|##.|#.#|#.#", 'S' => ".##|#..|.#.|..#|##.", 'T' => "###|.#.|.#.|.#.|.#.",
        'U' => "#.#|#.#|#.#|#.#|###", 'V' => "#.#|#.#|#.#|.#.|.#.", 'W' => "#.#|#.#|###|###|#.#", 'X' => "#.#|#.#|.#.|#.#|#.#",
        'Y' => "#.#|#.#|.#.|.#.|.#.", 'Z' => "###|..#|.#.|#..|###", '0' => "###|#.#|#.#|#.#|###", '1' => ".#.|##.|.#.|.#.|###",
        '2' => "##.|..#|.#.|#..|###", '3' => "##.|..#|.#.|..#|##.", '4' => "#.#|#.#|###|..#|..#", '5' => "###|#..|##.|..#|##.",
        '6' => ".##|#..|###|#.#|###", '7' => "###|..#|.#.|.#.|.#.", '8' => "###|#.#|###|#.#|###", '9' => "###|#.#|###|..#|##.",
        ' ' => "...|...|...|...|...", '!' => ".#.|.#.|.#.|...|.#.", '-' => "...|...|###|...|...", '.' => "...|...|...|...|.#.",
        _ => return None,
    })
}

/// Big banner text; None if it has no known glyphs or wouldn't fit `max_width`.
pub fn pixel_banner(text: &str, ink: char, max_width: usize) -> Option<Vec<String>> {
    let text: String = text.to_uppercase().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(24).collect();
    let mut rows = vec![String::new(); 5];
    let mut known = 0;
    for (i, c) in text.chars().enumerate() {
        let g = match glyph(c) {
            Some(g) => {
                known += 1;
                g.to_string()
            }
            None => format!("...|...|.{c}.|...|..."),
        };
        for (r, part) in g.split('|').enumerate() {
            if i > 0 {
                rows[r].push(' ');
            }
            rows[r].push_str(&part.replace('#', &ink.to_string()).replace('.', " "));
        }
    }
    if known == 0 || rows[0].chars().count() > max_width {
        return None;
    }
    Some(rows.into_iter().map(|r| r.trim_end().to_string()).collect())
}

// ----------------------------------------------------------------------------- terminal fonts
pub const TERMINALS: [&str; 7] = ["kitty", "foot", "alacritty", "wezterm", "ghostty", "iterm2", "windows-terminal"];

pub fn detect_terminal(env: &HashMap<String, String>) -> Option<&'static str> {
    let get = |k: &str| env.get(k).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    if env.contains_key("KITTY_WINDOW_ID") || get("TERM") == "xterm-kitty" {
        Some("kitty")
    } else if get("TERM_PROGRAM") == "iterm.app" {
        Some("iterm2")
    } else if get("TERM_PROGRAM") == "wezterm" {
        Some("wezterm")
    } else if get("TERM_PROGRAM") == "ghostty" {
        Some("ghostty")
    } else if env.contains_key("ALACRITTY_WINDOW_ID") || env.contains_key("ALACRITTY_SOCKET") {
        Some("alacritty")
    } else if get("TERM").starts_with("foot") {
        Some("foot")
    } else if env.contains_key("WT_SESSION") {
        Some("windows-terminal")
    } else {
        None
    }
}

pub fn validate_family(f: &str) -> Result<String, String> {
    let f = f.trim();
    if f.is_empty() || f.len() > 64 || f.chars().any(|c| "\"\\\n\r\t{}[]=;".contains(c)) {
        return Err(format!("font family {f:?} is not allowed (1-64 chars, no quotes/brackets/newlines)"));
    }
    Ok(f.to_string())
}

fn fmt_size(s: f64) -> String {
    if s.fract() == 0.0 { format!("{}", s as i64) } else { format!("{s}") }
}

/// (file name, contents, how to use it)
pub fn snippet(terminal: &str, family: &str, size: f64) -> Result<(String, String, String), String> {
    let family = validate_family(family)?;
    if !(6.0..=72.0).contains(&size) {
        return Err("font size must be between 6 and 72".into());
    }
    let s = fmt_size(size);
    let inc = |f: &str| format!("~/.config/xx-kaori/terminal-fonts/{f}");
    Ok(match terminal {
        "kitty" => ("kitty.conf".into(), format!("# XX Kaori font\nfont_family {family}\nfont_size {s}\n"),
                    format!("add `include {}` to kitty.conf (live size: kitty @ set-font-size {s})", inc("kitty.conf"))),
        "foot" => ("foot.ini".into(), format!("# XX Kaori font\n[main]\nfont={family}:size={s}\n"),
                   format!("add `include={}` to foot.ini", inc("foot.ini"))),
        "alacritty" => ("alacritty.toml".into(), format!("# XX Kaori font\n[font]\nsize = {size:.1}\n\n[font.normal]\nfamily = \"{family}\"\n"),
                        format!("add \"{}\" to `[general] import = [...]` in alacritty.toml", inc("alacritty.toml"))),
        "wezterm" => ("wezterm.lua".into(), format!("-- XX Kaori font\nlocal wezterm = require 'wezterm'\nreturn function(config)\n  config.font = wezterm.font('{family}')\n  config.font_size = {size:.1}\nend\n"),
                      format!("in wezterm.lua: dofile('{}')(config)", inc("wezterm.lua"))),
        "ghostty" => ("ghostty.conf".into(), format!("# XX Kaori font\nfont-family = {family}\nfont-size = {s}\n"),
                      format!("add `config-file = {}` to ghostty's config", inc("ghostty.conf"))),
        "iterm2" => ("iterm2-xx-kaori.json".into(),
                     serde_json::to_string_pretty(&serde_json::json!({"Profiles": [{"Name": "XX Kaori", "Guid": "xx-kaori-font",
                         "Normal Font": format!("{}-Regular {s}", family.replace(' ', ""))}]})).unwrap_or_default() + "\n",
                     "copy to ~/Library/Application Support/iTerm2/DynamicProfiles/ and pick the 'XX Kaori' profile".into()),
        "windows-terminal" => ("windows-terminal.json".into(),
                               serde_json::to_string_pretty(&serde_json::json!({"profiles": {"defaults": {"font": {"face": family, "size": size}}}})).unwrap_or_default() + "\n",
                               "merge into settings.json (Ctrl+, → Open JSON file)".into()),
        other => return Err(format!("unknown terminal {other:?}; supported: {}", TERMINALS.join(", "))),
    })
}

pub fn export(dir: &Path, terminal: &str, family: &str, size: f64) -> Result<(PathBuf, String), String> {
    let (name, text, how) = snippet(terminal, family, size)?;
    let path = dir.join("terminal-fonts").join(name);
    crate::accounts::write_private(&path, text.as_bytes()).map_err(|e| e.to_string())?;
    Ok((path, how))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_and_cycle() {
        assert_eq!(next_style("default"), "bold-headers");
        assert_eq!(next_style("retro-ascii"), "default");
        assert_eq!(style("mono-bold").name, "bold-headers"); // old names still work
        let r = style("retro-ascii");
        assert_eq!(r.title("dm"), "D M");
        assert!(r.symbols.guild.is_ascii() && r.symbols.lock.is_ascii());
        assert_eq!(style("bold-headers").title("servers"), "SERVERS");
        assert_eq!(style("nerd-icons").symbols.lock, "\u{f023}");
    }

    #[test]
    fn banners() {
        let b = pixel_banner("Hi 1", '#', 80).unwrap();
        assert_eq!(b.len(), 5);
        assert!(b[0].starts_with("# #"));
        assert!(pixel_banner("WAY TOO LONG FOR THIS", '#', 10).is_none());
        assert!(pixel_banner("ПРИВЕТ", '#', 80).is_none());
    }

    #[test]
    fn terminal_snippets() {
        for t in TERMINALS {
            let (_, text, how) = snippet(t, "Iosevka Term", 14.5).unwrap();
            assert!(text.contains("Iosevka") && !how.is_empty());
        }
        let (_, alac, _) = snippet("alacritty", "Mono", 12.0).unwrap();
        let parsed: toml::Table = alac.parse().unwrap();
        assert_eq!(parsed["font"]["normal"]["family"].as_str(), Some("Mono"));
        assert!(snippet("kitty", "Evil\"\nx", 12.0).is_err());
        assert!(snippet("kitty", "Mono", 100.0).is_err());
        let e = |p: &[(&str, &str)]| p.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>();
        assert_eq!(detect_terminal(&e(&[("KITTY_WINDOW_ID", "1")])), Some("kitty"));
        assert_eq!(detect_terminal(&e(&[("TERM", "foot")])), Some("foot"));
        let dir = tempfile::tempdir().unwrap();
        let (p, _) = export(dir.path(), "foot", "Mono", 12.0).unwrap();
        assert_eq!(std::fs::read_to_string(p).unwrap(), "# XX Kaori font\n[main]\nfont=Mono:size=12\n");
    }
}
