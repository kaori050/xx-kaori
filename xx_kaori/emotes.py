"""Local emoji shortcodes, ASCII kaomoji and ASCII-art stickers.

* ``:fire:`` etc. are expanded before sending (configurable) and are also
  rendered as coloured tags when they arrive unexpanded from other clients.
* Stickers are multi-line ASCII art sent inside a code block so they keep
  their shape in the official client too.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Mapping

from .config import ConfigError

# name -> (unicode, ascii fallback)
EMOTES: dict[str, tuple[str, str]] = {
    "skull": ("💀", "x_x"),
    "fire": ("🔥", "(~)"),
    "cat": ("🐱", "=^.^="),
    "heart": ("❤️", "<3"),
    "joy": ("😂", "XD"),
    "sob": ("😭", "T_T"),
    "thumbsup": ("👍", "(y)"),
    "+1": ("👍", "(y)"),
    "eyes": ("👀", "o_o"),
    "rocket": ("🚀", "=>"),
    "sparkles": ("✨", "*:･ﾟ✧"),
    "100": ("💯", "[100]"),
    "tada": ("🎉", "\\o/"),
    "thinking": ("🤔", "(._.)?"),
    "clown": ("🤡", ":o)"),
    "wave": ("👋", "o/"),
    "pray": ("🙏", "_/\\_"),
    "star": ("⭐", "*"),
    "zap": ("⚡", "/\\/"),
    "ghost": ("👻", "~(o.o)~"),
    "coffee": ("☕", "c[_]"),
    "ok": ("👌", "(ok)"),
    "nerd": ("🤓", "8-)"),
    "salute": ("🫡", "o7"),
    # kaomoji: same in both styles
    "shrug": ("¯\\_(ツ)_/¯", "¯\\_(ツ)_/¯"),
    "tableflip": ("(╯°□°)╯︵ ┻━┻", "(╯°□°)╯︵ ┻━┻"),
    "unflip": ("┬─┬ノ( º _ ºノ)", "┬─┬ノ( º _ ºノ)"),
    "lenny": ("( ͡° ͜ʖ ͡°)", "( ͡° ͜ʖ ͡°)"),
    "disapprove": ("ಠ_ಠ", "ಠ_ಠ"),
    "bear": ("ʕ•ᴥ•ʔ", "ʕ•ᴥ•ʔ"),
    "happy": ("(ﾉ◕ヮ◕)ﾉ*:･ﾟ✧", "(ﾉ◕ヮ◕)ﾉ*:･ﾟ✧"),
}

STICKERS: dict[str, str] = {
    "cat": r"""
 /\_/\
( o.o )
 > ^ <""",
    "skull": r"""
  _____
 /     \
| () () |
 \  ^  /
  |||||""",
    "fire": r"""
   (  .      )
 )           (    )
  .  '   .   '  .
 (    , )       (.
   .' ) ( . )    ,
  ). , ( .   (  ) (""",
    "coffee": r"""
   ( (
    ) )
  ........
  |      |]
  \      /
   `----'""",
    "ghost": r"""
  .-.
 (o o)
 | O \
  \   \
   `~~~'""",
    "shipit": r"""
     |\
     | \
     |  \
    _|___\_
~~~ \_____/ ~~~  ship it!""",
    "gg": r"""
  ____   ____
 / ___| / ___|
| |  _ | |  _
| |_| || |_| |
 \____| \____|""",
    "doge": r"""
   ▄              ▄
  ▌▒█           ▄▀▒▌
  ▌▒▒▀▄       ▄▀▒▒▒▐
 ▐▄▀▒▒▀▀▀▀▄▄▄▀▒▒▒▒▒▐
 ▌▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▐   such terminal
 ▌▒▒▄▒██▒▒▒▒▒▒▒▒▒▄▒▒▐      very wow""",
}

SHORTCODE_RE = re.compile(r":([a-z0-9_+\-]{1,32}):", re.I)
_CODE_RE = re.compile(r"(```.*?```|`[^`\n]*`)", re.S)
STYLES = ("unicode", "ascii")


@dataclass
class EmoteBook:
    style: str = "unicode"
    expand_on_send: bool = True
    custom: dict[str, str] = field(default_factory=dict)
    custom_stickers: dict[str, str] = field(default_factory=dict)

    @classmethod
    def from_config(cls, data: Mapping[str, object]) -> "EmoteBook":
        book = cls()
        style = str(data.get("style", "unicode"))
        if style not in STYLES:
            raise ConfigError(f"[emotes].style={style!r}; expected one of {STYLES}")
        book.style = style
        book.expand_on_send = bool(data.get("expand_on_send", True))
        for name, value in dict(data.get("custom", {})).items():  # type: ignore[arg-type]
            book.custom[_check_name(name)] = str(value)
        for name, art in dict(data.get("stickers", {})).items():  # type: ignore[arg-type]
            book.custom_stickers[_check_name(name)] = str(art)
        return book

    # ---------------------------------------------------------------- emotes
    def lookup(self, name: str) -> str | None:
        name = name.lower()
        if name in self.custom:
            return self.custom[name]
        pair = EMOTES.get(name)
        if pair is None:
            return None
        return pair[0] if self.style == "unicode" else pair[1]

    def names(self) -> list[str]:
        return sorted(set(EMOTES) | set(self.custom))

    def expand(self, text: str) -> str:
        """Replace known shortcodes, leaving code spans/blocks untouched."""
        parts = _CODE_RE.split(text)
        for i in range(0, len(parts), 2):  # even indices are outside code
            parts[i] = SHORTCODE_RE.sub(lambda m: self.lookup(m.group(1)) or m.group(0), parts[i])
        return "".join(parts)

    def segments(self, text: str) -> list[tuple[str, bool]]:
        """Split for rendering: (chunk, is_expanded_emote)."""
        out: list[tuple[str, bool]] = []
        for i, part in enumerate(_CODE_RE.split(text)):
            if i % 2 == 1:
                out.append((part, False))
                continue
            pos = 0
            for m in SHORTCODE_RE.finditer(part):
                value = self.lookup(m.group(1))
                if value is None:
                    continue
                if m.start() > pos:
                    out.append((part[pos:m.start()], False))
                out.append((value, True))
                pos = m.end()
            if pos < len(part):
                out.append((part[pos:], False))
        return [(t, e) for t, e in out if t]

    # ---------------------------------------------------------------- stickers
    def sticker_names(self) -> list[str]:
        return sorted(set(STICKERS) | set(self.custom_stickers))

    def sticker_art(self, name: str) -> str | None:
        name = name.lower()
        art = self.custom_stickers.get(name) or STICKERS.get(name)
        return art.strip("\n") if art else None

    def sticker_message(self, name: str) -> str | None:
        art = self.sticker_art(name)
        return f"```\n{art}\n```" if art else None


def _check_name(name: object) -> str:
    text = str(name).lower()
    if not re.fullmatch(r"[a-z0-9_+\-]{1,32}", text):
        raise ConfigError(f"invalid emote/sticker name {name!r} (use a-z 0-9 _ + -)")
    return text
