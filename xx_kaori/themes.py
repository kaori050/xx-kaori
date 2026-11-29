"""Theme engine: three built-in palettes + config overrides -> Textual themes."""

from __future__ import annotations

from dataclasses import dataclass, fields, replace
from typing import Mapping

from textual.color import Color
from textual.theme import Theme

from .config import ConfigError

THEME_ORDER = ("black", "blue", "green")
THEME_PREFIX = "xx-kaori-"


@dataclass(frozen=True)
class Palette:
    background: str      # app background
    surface: str         # panel background
    panel: str           # header / status bars
    border: str          # idle panel border
    border_focus: str    # focused panel border
    accent: str          # main accent (cursor, highlights)
    text: str            # primary text
    muted: str           # timestamps, hints, inactive channels
    selection_bg: str    # highlighted list row background
    selection_fg: str    # highlighted list row text
    author: str          # message author names
    self_author: str     # own messages
    mention: str         # @mentions
    online: str
    idle: str
    dnd: str
    error: str
    warning: str
    success: str


BUILTIN: dict[str, Palette] = {
    # OLED black: true #000 background, high-contrast borders, single clean accent.
    "black": Palette(
        background="#000000",
        surface="#000000",
        panel="#0a0a0a",
        border="#3a3a3a",
        border_focus="#ffffff",
        accent="#e6e6e6",
        text="#f2f2f2",
        muted="#7a7a7a",
        selection_bg="#1f1f1f",
        selection_fg="#ffffff",
        author="#ffffff",
        self_author="#b0b0b0",
        mention="#ffd166",
        online="#3ddc84",
        idle="#f0b232",
        dnd="#f23f43",
        error="#ff5555",
        warning="#f0b232",
        success="#3ddc84",
    ),
    # Cold blue / cyan tones, soft glow on active channel and status.
    "blue": Palette(
        background="#0b1220",
        surface="#0f1a2e",
        panel="#13213a",
        border="#2a4a73",
        border_focus="#7cc8ff",
        accent="#5ab4ff",
        text="#dbeafe",
        muted="#6f8bb0",
        selection_bg="#1d3a63",
        selection_fg="#e6f4ff",
        author="#8fd3ff",
        self_author="#a5b8d6",
        mention="#ffe08a",
        online="#4fd1c5",
        idle="#f6c177",
        dnd="#f7768e",
        error="#f7768e",
        warning="#f6c177",
        success="#4fd1c5",
    ),
    # Saturated green terminal accent with readable statuses.
    "green": Palette(
        background="#020b04",
        surface="#041208",
        panel="#06190b",
        border="#1d5c2b",
        border_focus="#39ff6a",
        accent="#22e55a",
        text="#c9f7d3",
        muted="#4f8a5c",
        selection_bg="#0f3d1b",
        selection_fg="#eafff0",
        author="#5cff8a",
        self_author="#9bd6a8",
        mention="#ffe066",
        online="#39ff6a",
        idle="#e8d44d",
        dnd="#ff5f5f",
        error="#ff5f5f",
        warning="#e8d44d",
        success="#39ff6a",
    ),
}

PALETTE_KEYS = tuple(f.name for f in fields(Palette))


def _check_colour(theme: str, key: str, value: str) -> str:
    try:
        Color.parse(value)
    except Exception as exc:  # textual raises ColorParseError
        raise ConfigError(f"[themes.{theme}].{key}={value!r} is not a valid colour") from exc
    return value


def build_palettes(overrides: Mapping[str, Mapping[str, str]] | None = None) -> dict[str, Palette]:
    """Return built-ins with user overrides applied.

    An override table for an unknown name creates a new theme based on
    ``black`` (or on ``base = "blue"`` / ``"green"`` if given).
    """
    palettes = dict(BUILTIN)
    for name, values in (overrides or {}).items():
        values = dict(values)
        base_name = values.pop("base", name if name in palettes else "black")
        if base_name not in palettes:
            raise ConfigError(f"[themes.{name}].base={base_name!r} is not a known theme")
        unknown = set(values) - set(PALETTE_KEYS)
        if unknown:
            raise ConfigError(
                f"[themes.{name}] unknown keys {sorted(unknown)}; valid: {list(PALETTE_KEYS)}"
            )
        checked = {k: _check_colour(name, k, v) for k, v in values.items()}
        palettes[name] = replace(palettes[base_name], **checked)
    return palettes


def css_variables(p: Palette, border: str) -> dict[str, str]:
    """Custom variables consumed by ui/app.tcss."""
    return {
        "xk-border-type": border,
        "xk-border": p.border,
        "xk-border-focus": p.border_focus,
        "xk-muted": p.muted,
        "xk-selection-bg": p.selection_bg,
        "xk-selection-fg": p.selection_fg,
        "xk-panel": p.panel,
        "xk-surface": p.surface,
        "xk-text": p.text,
        "xk-accent": p.accent,
        # Override Textual's own list/input cursor colours so built-in widgets match.
        "block-cursor-background": p.selection_bg,
        "block-cursor-foreground": p.selection_fg,
        "block-cursor-text-style": "bold",
        "block-cursor-blurred-background": p.selection_bg,
        "block-cursor-blurred-foreground": p.text,
        "input-cursor-background": p.accent,
        "input-cursor-foreground": p.background,
        "input-selection-background": f"{p.accent} 35%",
        "scrollbar": p.border,
        "scrollbar-hover": p.border_focus,
        "scrollbar-active": p.accent,
        "scrollbar-background": p.surface,
        "footer-key-foreground": p.accent,
    }


def to_textual_theme(name: str, p: Palette, border: str) -> Theme:
    return Theme(
        name=THEME_PREFIX + name,
        primary=p.accent,
        secondary=p.border_focus,
        accent=p.accent,
        warning=p.warning,
        error=p.error,
        success=p.success,
        foreground=p.text,
        background=p.background,
        surface=p.surface,
        panel=p.panel,
        dark=True,
        variables=css_variables(p, border),
    )


def next_theme(current: str, available: list[str]) -> str:
    if current not in available:
        return available[0]
    return available[(available.index(current) + 1) % len(available)]
