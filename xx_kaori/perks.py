"""«Terminal Nitro»: purely local, purely cosmetic client perks.

Nothing here talks to Discord billing or unlocks server-side features. Badges,
nick colours, prefixes, dividers and banners are drawn only in *your* XX Kaori
window; other people never see them. The one perk that changes what is sent is
``split_long``: messages over Discord's 2000-char limit are split into several
normal messages instead of being rejected.
"""

from __future__ import annotations

import colorsys
import hashlib
from dataclasses import dataclass, field
from typing import Any, Mapping

from rich.text import Text
from textual.color import Color

from .config import ConfigError
from .themes import Palette

BADGE_STYLES = ("static", "blink", "rainbow", "pulse")
DISCORD_LIMIT = 2000

# Readable on dark backgrounds in all three themes.
NICK_COLOURS = (
    "#ff7a90", "#ffb86c", "#f1fa8c", "#50fa7b", "#8be9fd", "#7aa2ff",
    "#bd93f9", "#ff79c6", "#5ef1d0", "#ffd166", "#c3e88d", "#89ddff",
)


@dataclass
class Badge:
    text: str
    style: str = "static"
    colour: str | None = None

    def __post_init__(self) -> None:
        self.text = self.text.strip()[:16]
        if not self.text:
            raise ConfigError("badge text must not be empty")
        if self.style not in BADGE_STYLES:
            raise ConfigError(f"badge style {self.style!r}; expected one of {BADGE_STYLES}")
        if self.colour:
            _check_colour(self.colour, f"badge {self.text}")

    @property
    def animated(self) -> bool:
        return self.style != "static"

    def to_json(self) -> dict[str, str]:
        d = {"text": self.text, "style": self.style}
        if self.colour:
            d["colour"] = self.colour
        return d


def parse_badge(item: Any) -> Badge:
    """Accepts "NITRO", "NITRO:rainbow" or {text=, style=, colour=}."""
    if isinstance(item, Mapping):
        return Badge(str(item.get("text", "")), str(item.get("style", "static")),
                     item.get("colour") or item.get("color"))
    text, _, style = str(item).partition(":")
    return Badge(text, style or "static")


def _check_colour(value: str, where: str) -> str:
    try:
        Color.parse(value)
    except Exception as exc:
        raise ConfigError(f"{where}: {value!r} is not a valid colour") from exc
    return value


def _check_nick_spec(spec: str, who: str) -> str:
    if spec == "rainbow":
        return spec
    if spec.startswith("gradient:"):
        parts = spec.split(":")[1:]
        if len(parts) < 2:
            raise ConfigError(f"nick colour for {who}: gradient needs 2+ colours, e.g. gradient:#f0f:#0ff")
        for p in parts:
            _check_colour(p, f"nick colour for {who}")
        return spec
    return _check_colour(spec, f"nick colour for {who}")


@dataclass
class PerkSettings:
    badges: list[Badge] = field(
        default_factory=lambda: [Badge("NITRO", "rainbow"), Badge("BOOST", "pulse")]
    )
    status: str = ""
    animate: bool = True
    animation_interval: float = 0.35
    my_prefix: str = "»"
    prefix: str = ""
    nick_colours: dict[str, str] = field(default_factory=dict)  # name/id (lower) -> spec
    colourful_nicks: bool = True
    divider: str = "─"
    date_dividers: bool = True
    banner: str = ""
    split_long: bool = True
    max_long: int = 8000
    badges_in_chat: bool = True

    @classmethod
    def from_config(cls, data: Mapping[str, Any]) -> "PerkSettings":
        s = cls()
        if "badges" in data:
            s.badges = [parse_badge(b) for b in data["badges"]]
        for key in ("status", "my_prefix", "prefix", "banner"):
            if key in data:
                setattr(s, key, str(data[key]))
        for key in ("animate", "colourful_nicks", "date_dividers", "split_long", "badges_in_chat"):
            alias = key.replace("colour", "color")
            if key in data or alias in data:
                setattr(s, key, bool(data.get(key, data.get(alias))))
        if "divider" in data:
            div = str(data["divider"])
            if len(div) != 1:
                raise ConfigError("[perks].divider must be exactly one character")
            s.divider = div
        if "animation_interval" in data:
            s.animation_interval = max(0.1, float(data["animation_interval"]))
        if "max_long" in data:
            s.max_long = max(DISCORD_LIMIT, int(data["max_long"]))
        colours = data.get("nick_colours", data.get("nick_colors", {}))
        s.nick_colours = {str(k).lower(): _check_nick_spec(str(v), k) for k, v in colours.items()}
        return s

    @property
    def any_animated(self) -> bool:
        return self.animate and any(b.animated for b in self.badges)


# ------------------------------------------------------------------ rendering
def _hsv_hex(h: float, s: float = 0.6, v: float = 1.0) -> str:
    r, g, b = colorsys.hsv_to_rgb(h % 1.0, s, v)
    return f"#{int(r * 255):02x}{int(g * 255):02x}{int(b * 255):02x}"


def rainbow(text: str, frame: int = 0, bold: bool = True) -> Text:
    out = Text()
    for i, ch in enumerate(text):
        out.append(ch, style=f"{'bold ' if bold else ''}{_hsv_hex(i * 0.09 + frame * 0.06)}")
    return out


def gradient(text: str, colours: list[str], bold: bool = True) -> Text:
    stops = [Color.parse(c) for c in colours]
    out = Text()
    n = max(1, len(text) - 1)
    for i, ch in enumerate(text):
        pos = i / n * (len(stops) - 1)
        lo = min(int(pos), len(stops) - 2)
        colour = stops[lo].blend(stops[lo + 1], pos - lo)
        out.append(ch, style=f"{'bold ' if bold else ''}{colour.hex}")
    return out


def render_badge(badge: Badge, palette: Palette, frame: int = 0, animate: bool = True,
                 fmt: str = "{text}") -> Text:
    label = f" {fmt.format(text=badge.text)} "
    base = badge.colour or palette.accent
    if not animate or badge.style == "static":
        return Text(label, style=f"bold {palette.background} on {base}")
    if badge.style == "rainbow":
        bg = _hsv_hex(frame * 0.05, 0.55, 0.95)
        return Text(label, style=f"bold #000000 on {bg}")
    if badge.style == "blink":
        on = frame % 2 == 0
        return Text(label, style=f"bold {palette.background} on {base}" if on else f"bold {base}")
    # pulse: breathe between the badge colour and the focus border colour
    t = (frame % 6) / 5
    t = t if t <= 0.5 else 1 - t
    colour = Color.parse(base).blend(Color.parse(palette.border_focus), t * 2)
    return Text(label, style=f"bold {palette.background} on {colour.hex}")


def render_badges(badges: list[Badge], palette: Palette, frame: int = 0, animate: bool = True,
                  fmt: str = "{text}") -> Text:
    out = Text()
    for i, b in enumerate(badges):
        if i:
            out.append(" ")
        out.append_text(render_badge(b, palette, frame, animate, fmt))
    return out


def hashed_colour(key: str) -> str:
    digest = hashlib.blake2s(key.encode("utf-8"), digest_size=2).digest()
    return NICK_COLOURS[int.from_bytes(digest, "big") % len(NICK_COLOURS)]


def nick_text(name: str, user_id: str, username: str, perks: PerkSettings, default: str) -> Text:
    spec = (
        perks.nick_colours.get(user_id)
        or perks.nick_colours.get(username.lower())
        or perks.nick_colours.get(name.lower())
    )
    if spec == "rainbow":
        return rainbow(name)
    if spec and spec.startswith("gradient:"):
        return gradient(name, spec.split(":")[1:])
    if spec:
        return Text(name, style=f"bold {spec}")
    if perks.colourful_nicks:
        return Text(name, style=f"bold {hashed_colour(user_id or username)}")
    return Text(name, style=f"bold {default}")


def divider(label: str, char: str, palette: Palette, width: int = 60) -> Text:
    label = f" {label} " if label else ""
    side = max(2, (width - len(label)) // 2)
    t = Text(char * side, style=palette.border, no_wrap=True, overflow="crop")
    t.append(label, style=f"bold {palette.muted}")
    t.append(char * side, style=palette.border)
    return t


def banner(text: str, palette: Palette, char: str = "═") -> Text:
    lines = text.splitlines() or [""]
    width = max(len(line) for line in lines) + 2
    out = Text(f"╔{char * width}╗\n", style=palette.border_focus)
    for line in lines:
        out.append("║ ", style=palette.border_focus)
        out.append(line.ljust(width - 1), style=f"bold {palette.accent}")
        out.append("║\n", style=palette.border_focus)
    out.append(f"╚{char * width}╝", style=palette.border_focus)
    return out


# ------------------------------------------------------------------ long messages
def split_message(text: str, limit: int = DISCORD_LIMIT) -> list[str]:
    """Split on paragraph / line / word boundaries so every chunk fits ``limit``.

    Code fences that get cut are closed and reopened so each chunk renders.
    """
    if len(text) <= limit:
        return [text]
    chunks: list[str] = []
    rest = text
    in_fence = False
    while rest:
        budget = limit - (8 if in_fence else 0) - 4  # room for re-opened/closed fences
        if len(rest) <= budget:
            piece, rest = rest, ""
        else:
            cut = -1
            for sep in ("\n\n", "\n", " "):
                cut = rest.rfind(sep, 0, budget)
                if cut > budget // 3:
                    break
            if cut <= 0:
                cut = budget
            piece, rest = rest[:cut], rest[cut:].lstrip(" ")
        prefix = "```\n" if in_fence else ""
        fences = piece.count("```")
        ends_open = in_fence ^ (fences % 2 == 1)
        suffix = "\n```" if ends_open and rest else ""
        chunks.append(prefix + piece + suffix)
        in_fence = ends_open
    return [c for c in chunks if c.strip()]
