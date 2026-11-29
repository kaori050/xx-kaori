"""Fonts on two levels.

1. In-app typography styles (``FontStyle``): a TUI can't change the glyphs
   the terminal draws, but it can change *what* it draws — symbol sets,
   letter case, weight, dividers and big banner lettering. Switching is
   instant (``/font``, F10 / Ctrl+O).

2. The real terminal font (family + size) lives in the terminal emulator's
   own config. XX Kaori keeps the wanted family/size in its config and
   generates ready-to-paste / ready-to-include snippets for popular
   terminals (``/termfont``, ``xx-kaori --font-snippet kitty``).
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from dataclasses import dataclass, field
from pathlib import Path
from typing import Mapping

from .config import ConfigError, Symbols

# ---------------------------------------------------------------------------
# 1. In-app typography styles
# ---------------------------------------------------------------------------

# Classic 3x5 pixel font. Rows separated by "|", "#" = ink.
_PIXEL_FONT: dict[str, str] = {
    "A": ".#.|#.#|###|#.#|#.#", "B": "##.|#.#|##.|#.#|##.", "C": ".##|#..|#..|#..|.##",
    "D": "##.|#.#|#.#|#.#|##.", "E": "###|#..|##.|#..|###", "F": "###|#..|##.|#..|#..",
    "G": ".##|#..|#.#|#.#|.##", "H": "#.#|#.#|###|#.#|#.#", "I": "###|.#.|.#.|.#.|###",
    "J": "..#|..#|..#|#.#|.#.", "K": "#.#|#.#|##.|#.#|#.#", "L": "#..|#..|#..|#..|###",
    "M": "#.#|###|###|#.#|#.#", "N": "##.|#.#|#.#|#.#|#.#", "O": ".#.|#.#|#.#|#.#|.#.",
    "P": "##.|#.#|##.|#..|#..", "Q": ".#.|#.#|#.#|##.|.##", "R": "##.|#.#|##.|#.#|#.#",
    "S": ".##|#..|.#.|..#|##.", "T": "###|.#.|.#.|.#.|.#.", "U": "#.#|#.#|#.#|#.#|###",
    "V": "#.#|#.#|#.#|.#.|.#.", "W": "#.#|#.#|###|###|#.#", "X": "#.#|#.#|.#.|#.#|#.#",
    "Y": "#.#|#.#|.#.|.#.|.#.", "Z": "###|..#|.#.|#..|###",
    "0": "###|#.#|#.#|#.#|###", "1": ".#.|##.|.#.|.#.|###", "2": "##.|..#|.#.|#..|###",
    "3": "##.|..#|.#.|..#|##.", "4": "#.#|#.#|###|..#|..#", "5": "###|#..|##.|..#|##.",
    "6": ".##|#..|###|#.#|###", "7": "###|..#|.#.|.#.|.#.", "8": "###|#.#|###|#.#|###",
    "9": "###|#.#|###|..#|##.", " ": "...|...|...|...|...", "!": ".#.|.#.|.#.|...|.#.",
    "?": "##.|..#|.#.|...|.#.", "-": "...|...|###|...|...", ".": "...|...|...|...|.#.",
    ":": "...|.#.|...|.#.|...", "'": ".#.|.#.|...|...|...", "_": "...|...|...|...|###",
    "/": "..#|..#|.#.|#..|#..", "+": "...|.#.|###|.#.|...", "#": "#.#|###|#.#|###|#.#",
}

BANNER_MAX_CHARS = 24


def pixel_banner(text: str, ink: str = "█", max_width: int | None = None) -> str | None:
    """Render text in the 3x5 pixel font. Returns None if it can't fit / has no glyphs."""
    text = " ".join(text.upper().split())[:BANNER_MAX_CHARS]
    if not text:
        return None
    rows = ["", "", "", "", ""]
    known = 0
    for i, ch in enumerate(text):
        glyph = _PIXEL_FONT.get(ch)
        if glyph is None:
            glyph = f"...|...|.{ch}.|...|..." if ch.isprintable() and len(ch) == 1 else _PIXEL_FONT["?"]
        else:
            known += 1
        for r, row in enumerate(glyph.split("|")):
            rows[r] += ("" if i == 0 else " ") + row.replace("#", ink).replace(".", " ")
    if known == 0:
        return None
    if max_width is not None and len(rows[0]) > max_width:
        return None
    return "\n".join(r.rstrip() for r in rows)


NERD_SYMBOLS = {  # Font Awesome range, present in every Nerd Font
    "guild": "",          # nf-fa-server
    "dm": "",             # nf-fa-at
    "text_channel": "",   # nf-fa-hashtag
    "voice_channel": "",  # nf-fa-volume_up
    "category": "",       # nf-fa-folder_open
    "unread": "",         # nf-fa-circle
    "selected": "",       # nf-fa-caret_right
    "online": "",
    "offline": "",        # nf-fa-circle_o
    "encrypted": "",      # nf-fa-lock
    "thread": "\uf086",         # nf-fa-comments
    "group_dm": "\uf0c0",       # nf-fa-users
}

ASCII_SYMBOLS = {
    "guild": "*", "dm": "@", "text_channel": "#", "voice_channel": "~", "category": "+",
    "unread": "*", "selected": ">", "online": "o", "offline": ".", "encrypted": "[x]",
    "thread": "`-", "group_dm": "&", "voice_user": "-",
}


@dataclass(frozen=True)
class FontStyle:
    name: str
    description: str
    symbols: Mapping[str, str] = field(default_factory=dict)
    title_case: str = "none"          # none | upper | spaced
    bold_titles: bool = False
    timestamp_bold: bool = False
    divider: str | None = None        # overrides [perks].divider
    banner_ink: str | None = None     # None = boxed plain text banner, else pixel font ink
    badge_format: str = "{text}"
    saved_symbol: str = "★"
    reaction_brackets: tuple[str, str] = ("⟨", "⟩")
    needs_nerd_font: bool = False

    def title(self, text: str) -> str:
        if self.title_case == "upper":
            return text.upper()
        if self.title_case == "spaced":
            return " ".join(text.upper())
        return text

    def apply_symbols(self, base: Symbols) -> Symbols:
        values = {k: getattr(base, k) for k in base.__dataclass_fields__}
        values.update({k: v for k, v in self.symbols.items() if k in values})
        return Symbols(**values)


FONT_STYLES: dict[str, FontStyle] = {
    "default": FontStyle(
        "default",
        "clean: your config symbols, normal weight, boxed banners",
    ),
    "bold-headers": FontStyle(
        "bold-headers",
        "bold accent headings: UPPERCASE titles, bold timestamps, heavy dividers, block-letter banners",
        title_case="upper",
        bold_titles=True,
        timestamp_bold=True,
        divider="━",
        banner_ink="█",
        badge_format="{text}",
        saved_symbol="★",
    ),
    "nerd-icons": FontStyle(
        "nerd-icons",
        "Nerd Font icons for servers, channels, status and locks (terminal needs a Nerd Font)",
        symbols=NERD_SYMBOLS,
        saved_symbol="",        # nf-fa-star
        reaction_brackets=("", ""),  # powerline rounded caps
        badge_format=" {text}",
        needs_nerd_font=True,
    ),
    "retro-ascii": FontStyle(
        "retro-ascii",
        "pure ASCII symbols, s p a c e d titles, [BADGES], '#' pixel-font banners — works in any terminal",
        symbols=ASCII_SYMBOLS,
        title_case="spaced",
        bold_titles=True,
        divider="=",
        banner_ink="#",
        badge_format="[{text}]",
        saved_symbol="(*)",
        reaction_brackets=("<", ">"),
    ),
}
FONT_ORDER = tuple(FONT_STYLES)


CONSOLE_TERMS = {"linux", "vt100", "vt102", "vt220", "cons25", "dumb"}


def console_mode_active(cfg, environ: Mapping[str, str] | None = None) -> bool:
    """True on a bare Linux VT / serial console (no X11/Wayland): ASCII-only, 16 colours."""
    if cfg.console_mode == "on":
        return True
    if cfg.console_mode == "off":
        return False
    env = os.environ if environ is None else environ
    return env.get("TERM", "").lower() in CONSOLE_TERMS


FONT_ALIASES = {"mono-bold": "bold-headers", "nerd-glyphs": "nerd-icons", "ascii": "retro-ascii"}


def get_font_style(name: str) -> FontStyle:
    key = name.strip().lower()
    key = FONT_ALIASES.get(key, key)
    try:
        return FONT_STYLES[key]
    except KeyError:
        raise ConfigError(f"unknown font style {name!r}; available: {', '.join(FONT_ORDER)}") from None


def next_font_style(current: str) -> str:
    names = list(FONT_ORDER)
    return names[(names.index(current) + 1) % len(names)] if current in names else names[0]


# ---------------------------------------------------------------------------
# 2. Terminal emulator font
# ---------------------------------------------------------------------------

TERMINALS = ("kitty", "alacritty", "foot", "wezterm", "ghostty", "iterm2", "windows-terminal")
DEFAULT_FAMILY = "JetBrainsMono Nerd Font"
DEFAULT_SIZE = 13.0


def validate_family(family: str) -> str:
    family = family.strip()
    if not family or len(family) > 64:
        raise ConfigError("font family must be 1-64 characters")
    if any(c in family for c in '"\\\n\r\t{}[]=;'):
        raise ConfigError(f"font family {family!r} contains characters that are not allowed")
    return family


def validate_size(size: float | str) -> float:
    try:
        value = float(size)
    except (TypeError, ValueError):
        raise ConfigError(f"font size {size!r} is not a number") from None
    if not 6 <= value <= 72:
        raise ConfigError("font size must be between 6 and 72")
    return value


def _fmt_size(size: float) -> str:
    return str(int(size)) if float(size).is_integer() else f"{size:g}"


def detect_terminal(environ: Mapping[str, str] | None = None) -> str | None:
    env = os.environ if environ is None else environ
    term_program = env.get("TERM_PROGRAM", "").lower()
    if env.get("KITTY_WINDOW_ID") or env.get("TERM") == "xterm-kitty":
        return "kitty"
    if term_program == "iterm.app" or env.get("ITERM_SESSION_ID"):
        return "iterm2"
    if term_program == "wezterm" or env.get("WEZTERM_PANE"):
        return "wezterm"
    if term_program == "ghostty" or env.get("GHOSTTY_RESOURCES_DIR"):
        return "ghostty"
    if env.get("ALACRITTY_WINDOW_ID") or env.get("ALACRITTY_SOCKET"):
        return "alacritty"
    if env.get("TERM", "").startswith("foot"):
        return "foot"
    if env.get("WT_SESSION"):
        return "windows-terminal"
    return None


@dataclass(frozen=True)
class Snippet:
    terminal: str
    filename: str
    text: str
    how_to: str


def terminal_snippet(terminal: str, family: str, size: float) -> Snippet:
    terminal = terminal.lower()
    family = validate_family(family)
    size = validate_size(size)
    s = _fmt_size(size)
    if terminal == "kitty":
        return Snippet(terminal, "kitty.conf",
                       f"# XX Kaori font\nfont_family {family}\nfont_size {s}\n",
                       "add `include ~/.config/xx-kaori/terminal-fonts/kitty.conf` to kitty.conf, then "
                       "reload (ctrl+shift+F5); live size: `kitty @ set-font-size " + s + "`")
    if terminal == "alacritty":
        return Snippet(terminal, "alacritty.toml",
                       f'# XX Kaori font\n[font]\nsize = {float(size)}\n\n[font.normal]\nfamily = "{family}"\n',
                       'add the file to `[general] import = [...]` in alacritty.toml (auto-reloads)')
    if terminal == "foot":
        return Snippet(terminal, "foot.ini",
                       f"# XX Kaori font\n[main]\nfont={family}:size={s}\n",
                       "add `include=~/.config/xx-kaori/terminal-fonts/foot.ini` to foot.ini, restart foot")
    if terminal == "wezterm":
        return Snippet(terminal, "wezterm.lua",
                       f'-- XX Kaori font\nlocal wezterm = require "wezterm"\nreturn function(config)\n'
                       f'  config.font = wezterm.font("{family}")\n  config.font_size = {float(size)}\nend\n',
                       "in wezterm.lua: `dofile(os.getenv('HOME') .. '/.config/xx-kaori/terminal-fonts/wezterm.lua')(config)`")
    if terminal == "ghostty":
        return Snippet(terminal, "ghostty.conf",
                       f"# XX Kaori font\nfont-family = {family}\nfont-size = {s}\n",
                       "add `config-file = ~/.config/xx-kaori/terminal-fonts/ghostty.conf` to ghostty's config, "
                       "then reload config (cmd+shift+,)")
    if terminal == "iterm2":
        profile = {"Profiles": [{
            "Name": "XX Kaori",
            "Guid": "xx-kaori-font-profile",
            "Normal Font": f"{family.replace(' ', '')}-Regular {s}",
        }]}
        return Snippet(terminal, "iterm2-xx-kaori.json",
                       json.dumps(profile, indent=2) + "\n",
                       "copy to ~/Library/Application Support/iTerm2/DynamicProfiles/ and pick the "
                       "'XX Kaori' profile; iTerm2 wants the PostScript name, check it in Font Book")
    if terminal == "windows-terminal":
        frag = {"profiles": {"defaults": {"font": {"face": family, "size": size}}}}
        return Snippet(terminal, "windows-terminal.json",
                       json.dumps(frag, indent=2) + "\n",
                       "merge into settings.json (Ctrl+, → Open JSON file)")
    raise ConfigError(f"unknown terminal {terminal!r}; supported: {', '.join(TERMINALS)}")


def font_dir(environ: Mapping[str, str] | None = None) -> Path:
    env = os.environ if environ is None else environ
    base = env.get("XDG_CONFIG_HOME") or str(Path.home() / ".config")
    return Path(base) / "xx-kaori" / "terminal-fonts"


def export_snippet(snippet: Snippet, directory: Path | None = None) -> Path:
    directory = directory or font_dir()
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / snippet.filename
    path.write_text(snippet.text, encoding="utf-8")
    return path


def apply_live(terminal: str, size: float) -> str:
    """Best-effort live change. Only kitty supports it (size only, needs remote control)."""
    if terminal != "kitty":
        return f"{terminal} can't change fonts from outside; use the exported snippet"
    kitty = shutil.which("kitty")
    if kitty is None:
        return "kitty binary not found in PATH"
    try:
        proc = subprocess.run(
            [kitty, "@", "set-font-size", _fmt_size(validate_size(size))],
            capture_output=True, text=True, timeout=5, check=False,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        return f"kitty @ failed: {exc}"
    if proc.returncode != 0:
        return f"kitty @ failed (enable `allow_remote_control yes`): {proc.stderr.strip()[:120]}"
    return f"kitty font size set to {_fmt_size(size)}"
