"""Reusable widgets: server/channel list rows, message log, bars."""

from __future__ import annotations

from rich.text import Text
from textual.binding import Binding
from textual.widgets import Input, Label, ListItem, ListView, Static

from ..config import Symbols
from textual.containers import VerticalScroll

from ..models import DM_GUILD_ID, Channel, Guild, Member
from ..fonts import FontStyle
from ..perks import Badge, render_badges
from ..themes import Palette


class ChannelList(ListView):
    """Channel column. Extra key: R = mark the highlighted channel as read."""

    BINDINGS = [Binding("r", "app.mark_read", "Mark read", show=False)]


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
        self.voice_lines: list[str] = []
        self._label = Label(self._text(), markup=False)
        super().__init__(self._label, classes="category" if channel.is_category else "")
        self.disabled = channel.is_category

    def _text(self) -> str:
        s, c = self.symbols, self.channel
        if c.is_category:
            return f"{s.category} {c.label.upper()}"
        if c.is_voice:
            prefix = s.voice_channel
        elif c.is_thread:
            prefix = s.thread
        elif c.is_group_dm:
            prefix = s.group_dm
        else:
            prefix = s.dm if c.guild_id == DM_GUILD_ID else s.text_channel
        indent = "    " if c.is_thread else ("  " if c.parent_id else "")
        marker = " (!)" if self.mention else (f" {s.unread}" if self.unread else "")
        count = f" ({len(self.voice_lines)})" if self.voice_lines else ""
        text = f"{indent}{prefix} {c.label}{count}{marker}"
        for line in self.voice_lines:
            text += f"\n{indent}    {s.voice_user} {line}"
        return text

    def set_voice(self, lines: list[str]) -> None:
        if lines != self.voice_lines:
            self.voice_lines = lines
            self._label.update(self._text())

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


from .message_list import MessageLog  # noqa: E402,F401  (re-exported)

__all__ = ["MessageLog"]


class ComposerInput(Input):
    """Message input with shell-like Up/Down history (kept in memory only)."""

    BINDINGS = [
        Binding("up", "history(-1)", "Previous", show=False),
        Binding("down", "history(1)", "Next", show=False),
        Binding("escape", "cancel_mode", "Cancel reply/edit", show=False),
    ]

    def action_cancel_mode(self) -> None:
        cancel = getattr(self.app, "cancel_compose_mode", None)
        if cancel is not None and cancel():
            return
        log = self.app.query("#messages")
        if log:
            log.first().focus()  # Esc in an empty composer jumps to the message list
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
    def on_click(self) -> None:
        action = getattr(self.app, "action_accounts", None)
        if action is not None:
            action()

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


class TypingBar(Static):
    """One line under the messages: “Alice is typing…”."""

    def show_typing(self, names: list[str], palette: Palette) -> None:
        if not names:
            self.update("")
            return
        if len(names) == 1:
            text = f"{names[0]} is typing…"
        elif len(names) <= 3:
            text = f"{', '.join(names[:-1])} and {names[-1]} are typing…"
        else:
            text = "several people are typing…"
        self.update(Text(text, style=f"italic {palette.muted}"))


STATUS_ORDER = {"online": 0, "idle": 1, "dnd": 2, "offline": 3}


class MemberList(VerticalScroll):
    """Right sidebar: members grouped by Discord's sidebar groups (or by status)."""

    def compose(self):
        yield Static("", id="member-text")

    def show_members(self, members: list[Member], palette: Palette, symbols: Symbols) -> None:
        colours = {"online": palette.online, "idle": palette.idle, "dnd": palette.dnd, "offline": palette.muted}
        t = Text()
        groups: dict[str, list[Member]] = {}
        if any(m.group for m in members):
            for m in members:
                groups.setdefault(m.group or "Members", []).append(m)
        else:
            for m in sorted(members, key=lambda m: (STATUS_ORDER.get(m.status, 9), m.display.lower())):
                label = "Offline" if m.status == "offline" else "Online"
                groups.setdefault(label, []).append(m)
        for gname, items in groups.items():
            t.append(f"{gname.upper()} — {len(items)}\n", style=f"bold {palette.muted}")
            for m in items:
                dot = symbols.offline if m.status == "offline" else symbols.online
                t.append(f" {dot} ", style=colours.get(m.status, palette.muted))
                name_style = palette.muted if m.status == "offline" else palette.text
                t.append(m.display, style=name_style)
                if m.user.bot:
                    t.append(" BOT", style=f"bold {palette.accent}")
                if m.status in ("idle", "dnd"):
                    t.append(f" ({m.status})", style=palette.muted)
                t.append("\n")
            t.append("\n")
        if not members:
            t.append("no member list for this channel", style=f"italic {palette.muted}")
        self.query_one("#member-text", Static).update(t)


class VoicePanel(Static):
    """Shown while you're in a voice channel."""

    def show_session(self, session, members: list[str], palette: Palette) -> None:
        if session is None:
            self.display = False
            return
        self.display = True
        t = Text()
        t.append(" VOICE ", style=f"bold {palette.background} on {palette.success}")
        t.append(f" {session.channel_name}  ", style=f"bold {palette.text}")
        t.append(f"{session.status}", style=palette.warning if session.status == "monitoring" else palette.muted)
        if session.detail:
            t.append(f" — {session.detail}", style=palette.muted)
        t.append("\n")
        for key, label, on in (("M", "Mic", not session.self_mute), ("D", "Sound", not session.self_deaf)):
            t.append(f"[{key}] ", style=f"bold {palette.accent}")
            t.append(f"{label}: {'on' if on else 'off'}  ", style=palette.success if on else palette.error)
        t.append("[P] ", style=f"bold {palette.accent}")
        t.append(f"{'Push-to-talk' if session.activation == 'ptt' else 'Voice activity'}  ", style=palette.text)
        t.append("[L] ", style=f"bold {palette.accent}")
        t.append("Leave   ", style=palette.text)
        t.append("in channel: ", style=palette.muted)
        t.append(", ".join(members) or "just you", style=palette.text)
        self.update(t)


class HintBar(Static):
    """Bottom line: the keys that make sense right now."""

    def show_hints(self, hints: list[tuple[str, str]], palette: Palette) -> None:
        t = Text()
        for key, label in hints:
            t.append(f"[{key}]", style=f"bold {palette.accent}")
            t.append(f" {label}  ", style=palette.text)
        self.update(t)


class StatusBar(Static):
    def show(self, text: str, palette: Palette, hosts: list[str], strict: bool = True) -> None:
        t = Text()
        t.append("telemetry: OFF", style=f"bold {palette.success}")
        t.append("  strict" if strict else "  strict: OFF", style=palette.success if strict else f"bold {palette.warning}")
        t.append(f"  net: {', '.join(hosts) or 'none (offline)'}", style=palette.muted)
        t.append("  │  ", style=palette.border)
        t.append(text, style=palette.muted)
        self.update(t)
