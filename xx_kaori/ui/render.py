"""Turns Message objects into Rich Text: perks, emotes, encryption tags,
local reactions, bookmarks, date dividers and banners."""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from datetime import date
from typing import Callable

from rich.text import Text

from ..emotes import EmoteBook
from ..fonts import FONT_STYLES, FontStyle, pixel_banner
from ..funcrypt import Decoded
from ..models import Message
from ..perks import PerkSettings, banner, divider, nick_text, render_badges
from ..themes import Palette

_FENCE_RE = re.compile(r"```[a-zA-Z0-9_+-]*\n?(.*?)```", re.S)
_MENTION_RE = re.compile(r"<(@!?|#|@&)(\d+)>|<a?:(\w{1,32}):\d+>")


@dataclass
class MessageRenderer:
    palette: Palette
    perks: PerkSettings = field(default_factory=PerkSettings)
    emotes: EmoteBook = field(default_factory=EmoteBook)
    my_id: str | None = None
    decoder: Callable[[str], Decoded | None] | None = None
    reactions: Callable[[str], list[str]] = lambda _id: []
    is_saved: Callable[[str], bool] = lambda _id: False
    names: Callable[[str], str | None] = lambda _id: None  # user id -> display name
    channel_names: Callable[[str], str | None] = lambda _id: None
    lock_symbol: str = "🔒"
    typo: FontStyle = field(default_factory=lambda: FONT_STYLES["default"])
    width: int = 60
    badges: list = field(default_factory=list)  # list[Badge], my badges for chat lines
    compact: bool = False
    images: str = "auto"  # auto | ascii | hide

    # ------------------------------------------------------------- pieces
    def _decode(self, content: str) -> Decoded | None:
        if self.decoder is None:
            return None
        try:
            return self.decoder(content)
        except Exception:
            return None

    def _body(self, text: str, style: str) -> Text:
        """Plain text with code fences, <@id> mentions and :emotes: styled."""
        p = self.palette
        out = Text()
        pos = 0
        for m in _FENCE_RE.finditer(text):
            out.append_text(self._inline(text[pos:m.start()], style))
            block = m.group(1).rstrip("\n")
            out.append("\n" + block + "\n", style=f"{p.accent} on {p.panel}")
            pos = m.end()
        out.append_text(self._inline(text[pos:], style))
        return out

    def _inline(self, text: str, style: str) -> Text:
        p = self.palette
        out = Text()
        for chunk, is_emote in self.emotes.segments(text):
            if is_emote:
                out.append(chunk, style=f"bold {p.accent}")
                continue
            pos = 0
            for m in _MENTION_RE.finditer(chunk):
                out.append(chunk[pos:m.start()], style=style)
                kind, ident, emoji = m.group(1), m.group(2), m.group(3)
                if emoji:
                    out.append(f":{emoji}:", style=f"bold {p.accent}")
                elif kind == "#":
                    out.append(f"#{self.channel_names(ident) or ident}", style=f"bold {p.accent}")
                elif kind == "@&":
                    out.append("@role", style=f"bold {p.mention}")
                else:
                    name = self.names(ident) or ident
                    mine = ident == self.my_id
                    out.append(f"@{name}", style=f"bold {p.mention}" + (f" on {p.selection_bg}" if mine else ""))
                pos = m.end()
            out.append(chunk[pos:], style=style)
        return out

    def _encrypted(self, d: Decoded, style: str) -> Text:
        p = self.palette
        out = Text()
        if d.prefix:
            out.append_text(self._inline(d.prefix, style))
        out.append(f"{self.lock_symbol}[{d.tag}]", style=f"bold {p.success if d.ok else p.warning}")
        out.append(" ")
        if d.ok:
            out.append_text(self._body(d.text, f"italic {style}"))
        else:
            out.append(d.text, style=p.muted)
        out.append(f"  ({d.note})", style=p.muted)
        return out

    # ------------------------------------------------------------- public
    def message(self, msg: Message) -> Text:
        p, perks = self.palette, self.perks
        mine = self.my_id is not None and msg.author.id == self.my_id
        mentioned = self.my_id is not None and (
            self.my_id in msg.mentions or f"<@{self.my_id}>" in msg.content
        )
        line = Text()
        if msg.reply_to is not None:
            line.append("      ↳ ", style=p.muted)
            line.append(msg.reply_to.author, style=f"bold {p.muted}")
            line.append(f" {msg.reply_to.snippet}\n", style=f"italic {p.muted}")
        line.append(msg.timestamp.astimezone().strftime("%H:%M " if not self.compact else "%H:%M"),
                    style=f"bold {p.accent}" if self.typo.timestamp_bold else p.muted)
        prefix = perks.my_prefix if mine else perks.prefix
        if prefix:
            line.append(prefix + " ", style=f"bold {p.accent if mine else p.muted}")
        if mine:
            line.append_text(nick_text(msg.author.display, msg.author.id, msg.author.username, perks, p.self_author))
            if perks.badges_in_chat and self.badges:
                line.append(" ")
                line.append_text(render_badges(self.badges, p, animate=False, fmt=self.typo.badge_format))
        else:
            line.append_text(nick_text(msg.author.display, msg.author.id, msg.author.username, perks, p.author))
        if msg.author.bot:
            line.append(" BOT", style=f"bold {p.accent}")
        line.append("  ")
        body_style = f"bold {p.mention}" if mentioned else p.text
        decoded = self._decode(msg.content)
        if decoded is None:
            line.append_text(self._body(msg.content, body_style))
        else:
            line.append_text(self._encrypted(decoded, body_style))
        media_urls = {m.url for m in msg.media}
        for f in msg.files:
            if f.url in media_urls and self.images != "hide":
                continue  # shown as a preview below the text
            line.append(f"  [file: {f.filename} {f.url}]", style=p.accent)
        if not msg.files:
            for name in msg.attachments:
                line.append(f"  [file: {name}]", style=p.accent)
        for m in msg.media:
            kind = "GIF" if m.is_gif else "image"
            if self.images == "hide":
                line.append(f"  [{kind} hidden: {m.filename or m.url} — O opens]", style=p.muted)
        if msg.reactions:
            line.append("  ")
            for r in msg.reactions:
                label = f" {self.emotes.expand(r.emoji)} {r.count} "
                line.append(label, style=f"bold {p.selection_fg} on {p.selection_bg}" if r.me else f"{p.text} on {p.panel}")
                line.append(" ")
        if msg.edited:
            line.append(" (edited)", style=p.muted)
        reactions = self.reactions(msg.id)
        if reactions:
            left, right = self.typo.reaction_brackets
            line.append(f"  {left}", style=p.border)
            line.append(" ".join(reactions), style=p.text)
            line.append(right, style=p.border)
        if self.is_saved(msg.id):
            line.append(f" {self.typo.saved_symbol}", style=f"bold {p.warning}")
        if mentioned:
            line.stylize(f"on {p.selection_bg}")
        return line

    def date_divider(self, day: date) -> Text:
        label = self.typo.title(day.strftime("%d %b %Y"))
        return divider(label, self.typo.divider or self.perks.divider, self.palette, self.width)

    def banner(self) -> Text | None:
        if not self.perks.banner:
            return None
        if self.typo.banner_ink:
            big = pixel_banner(self.perks.banner, self.typo.banner_ink, max_width=max(10, self.width - 4))
            if big is not None:
                return Text(big, style=f"bold {self.palette.accent}")
        return banner(self.perks.banner, self.palette)

    def channel(self, messages: list[Message]) -> list[Text]:
        lines: list[Text] = []
        top = self.banner()
        if top is not None:
            lines.append(top)
        last_day: date | None = None
        for msg in messages:
            day = msg.timestamp.astimezone().date()
            if self.perks.date_dividers and day != last_day:
                lines.append(self.date_divider(day))
            last_day = day
            lines.append(self.message(msg))
        return lines
