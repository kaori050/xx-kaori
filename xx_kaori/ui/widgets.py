"""Reusable widgets: server/channel list rows, message log, bars."""

from __future__ import annotations

from datetime import date

from rich.text import Text
from textual.binding import Binding
from textual.widgets import Input, Label, ListItem, RichLog, Static

from ..config import Symbols
from ..models import DM_GUILD_ID, Channel, Guild, Message
from ..fonts import FontStyle
from ..perks import Badge, render_badges
from ..themes import Palette
from .render import MessageRenderer


class GuildItem(ListItem):
    def __init__(self, guild: Guild, symbols: Symbols) -> None:
        self.guild = guild
        self.symbols = symbols
        self._label = Label(self._text(False), markup=False)
        super().__init__(self._label)

    def _text(self, mention: bool) -> str:
        icon = self.symbols.dm if self.guild.id == DM_GUILD_ID else self.symbols.guild
        return f"{icon} {self.guild.name}" + (" (!)" if mention else "")

    def set_mention(self, mention: bool) -> None:
        self.set_class(mention, "mention")
        self._label.update(self._text(mention))

    def set_symbols(self, symbols: Symbols) -> None:
        self.symbols = symbols
        self._label.update(self._text(self.has_class("mention")))


class ChannelItem(ListItem):
    def __init__(self, channel: Channel, symbols: Symbols) -> None:
        self.channel = channel
        self.symbols = symbols
        self.unread = False
        self.mention = False
        self._label = Label(self._text(), markup=False)
        super().__init__(self._label, classes="category" if channel.is_category else "")
        self.disabled = channel.is_category

    def _text(self) -> str:
        s, c = self.symbols, self.channel
        if c.is_category:
            return f"{s.category} {c.label.upper()}"
        prefix = s.voice_channel if c.is_voice else (s.dm if c.guild_id == DM_GUILD_ID else s.text_channel)
        indent = "  " if c.parent_id else ""
        marker = " (!)" if self.mention else (f" {s.unread}" if self.unread else "")
        return f"{indent}{prefix} {c.label}{marker}"

    def set_unread(self, unread: bool) -> None:
        self.unread = unread
        self.set_class(unread, "unread")
        self._label.update(self._text())

    def set_mention(self, mention: bool) -> None:
        self.mention = mention
        self.set_class(mention, "mention")
        self._label.update(self._text())

    def set_symbols(self, symbols: Symbols) -> None:
        self.symbols = symbols
        self._label.update(self._text())


class MessageLog(RichLog):
    """Scrollback for the active channel; all styling comes from ``renderer``."""

    def __init__(self, renderer: MessageRenderer, **kwargs) -> None:
        super().__init__(
            wrap=True, markup=False, highlight=False, auto_scroll=True, min_width=20, **kwargs
        )
        self.renderer = renderer
        self._messages: list[Message] | None = None
        self._last_day: date | None = None
        self._last_width = 0

    def on_resize(self) -> None:
        # Lines are wrapped at write time, so re-wrap when the pane width changes.
        width = self.scrollable_content_region.width
        if width != self._last_width:
            self._last_width = width
            self.renderer.width = max(20, width - 2)
            if self._messages is not None:
                self.render_all(self._messages)

    def render_all(self, messages: list[Message]) -> None:
        self._messages = messages
        if self.scrollable_content_region.width > 0:
            self.renderer.width = max(20, self.scrollable_content_region.width - 2)
        self.clear()
        for line in self.renderer.channel(messages):
            self.write(line)
        self._last_day = messages[-1].timestamp.astimezone().date() if messages else None

    def append_message(self, msg: Message) -> None:
        day = msg.timestamp.astimezone().date()
        if self.renderer.perks.date_dividers and day != self._last_day:
            self.write(self.renderer.date_divider(day))
        self._last_day = day
        self.write(self.renderer.message(msg))

    def system(self, text: str, error: bool = False) -> None:
        p = self.renderer.palette
        self.write(Text(f"-- {text}", style=p.error if error else p.muted))

    def block(self, title: str, body: str) -> None:
        p = self.renderer.palette
        self.write(Text(f"-- {title}", style=f"bold {p.accent}"))
        self.write(Text(body, style=p.text))


class ComposerInput(Input):
    """Message input with shell-like Up/Down history (kept in memory only)."""

    BINDINGS = [
        Binding("up", "history(-1)", "Previous", show=False),
        Binding("down", "history(1)", "Next", show=False),
    ]
    MAX_HISTORY = 100

    def __init__(self, **kwargs) -> None:
        super().__init__(**kwargs)
        self.history: list[str] = []
        self._pos: int | None = None
        self._draft = ""

    def remember(self, text: str) -> None:
        if text and (not self.history or self.history[-1] != text):
            self.history.append(text)
            del self.history[: max(0, len(self.history) - self.MAX_HISTORY)]
        self._pos = None

    def action_history(self, step: int) -> None:
        if not self.history:
            return
        if self._pos is None:
            if step > 0:
                return
            self._draft = self.value
            self._pos = len(self.history)
        self._pos = max(0, min(len(self.history), self._pos + step))
        self.value = self._draft if self._pos == len(self.history) else self.history[self._pos]
        if self._pos == len(self.history):
            self._pos = None
        self.cursor_position = len(self.value)


class TopBar(Static):
    def show(
        self,
        *,
        user: str,
        status: str,
        theme: str,
        api_host: str,
        palette: Palette,
        symbols: Symbols,
        badges: list[Badge],
        custom_status: Text | None,
        frame: int,
        animate: bool,
        bell: bool,
        typo: FontStyle,
    ) -> None:
        online = status in ("online", "demo (offline)")
        dot_colour = palette.online if online else (palette.idle if "connect" in status else palette.dnd)
        t = Text()
        t.append(f" {typo.title('XX Kaori')} ", style=f"bold {palette.background} on {palette.accent}")
        t.append("  ")
        t.append(user, style=f"bold {palette.text}")
        if badges:
            t.append(" ")
            t.append_text(render_badges(badges, palette, frame, animate, typo.badge_format))
        if custom_status is not None and custom_status.plain:
            t.append("  “", style=palette.muted)
            t.append_text(custom_status)
            t.append("”", style=palette.muted)
        t.append("  ")
        t.append(symbols.online if online else symbols.offline, style=dot_colour)
        t.append(f" {status}", style=palette.muted)
        t.append(f"   theme: {theme}  font: {typo.name}", style=palette.muted)
        t.append(f"   bell: {'on' if bell else 'off'}", style=palette.muted)
        t.append(f"   api: {api_host}", style=palette.muted)
        self.update(t)


class StatusBar(Static):
    def show(self, text: str, palette: Palette, hosts: list[str]) -> None:
        t = Text()
        t.append("telemetry: OFF", style=f"bold {palette.success}")
        t.append(f"  net: {', '.join(hosts) or 'none (offline)'}", style=palette.muted)
        t.append("  │  ", style=palette.border)
        t.append(text, style=palette.muted)
        self.update(t)
