"""The chat pane: a navigable list of messages (↑/↓ select, Enter = actions menu),
with inline image/GIF previews that fill in as they download."""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import date
from typing import Any, Callable

from rich.console import RenderableType
from rich.text import Text
from textual.binding import Binding
from textual.message import Message as TMessage
from textual.widgets import ListItem, ListView, Static

from ..models import Media, Message
from .render import MessageRenderer

MediaHook = Callable[[Media], RenderableType]
MAX_MEDIA_PER_MESSAGE = 3


@dataclass
class LogEntry:
    text: Text
    msg: Message | None = None      # None for dividers / system lines
    gap: bool = False               # new author group (normal density)
    media: list[Media] = field(default_factory=list)


class _Line:
    """``MessageLog.lines`` item (plain text of one visual line) — handy for tests/search."""

    __slots__ = ("text",)

    def __init__(self, text: str) -> None:
        self.text = text


class MessageItem(ListItem):
    def __init__(self, entry: LogEntry, media_hook: MediaHook | None) -> None:
        classes = "msg" if entry.msg is not None else "info"
        if entry.gap:
            classes += " gap"
        super().__init__(classes=classes, disabled=entry.msg is None)
        self.entry = entry
        self.media_hook = media_hook

    def compose(self):
        yield Static(self.entry.text, classes="msg-body")
        for m in self.entry.media[:MAX_MEDIA_PER_MESSAGE]:
            yield Static(self.media_hook(m) if self.media_hook else Text(f"[image: {m.filename}]"),
                         classes="msg-media")

    def refresh_media(self, url: str) -> None:
        if self.media_hook is None:
            return
        boxes = list(self.query(".msg-media").results(Static))
        for m, box in zip(self.entry.media, boxes):
            if m.fetch_url == url:
                box.update(self.media_hook(m))


class MessageLog(ListView):
    """Messages of the active channel. Keys while focused:
    ↑/↓ select · Enter actions · R reply · E edit · O open image/GIF · C copy · B bookmark ·
    Del delete · Home (or ↑ at the top) loads older messages."""

    BINDINGS = [
        Binding("home", "older", "Older", show=False),
        Binding("r", "msg('reply')", "Reply", show=False),
        Binding("e", "msg('edit')", "Edit", show=False),
        Binding("o", "msg('open')", "Open media", show=False),
        Binding("c", "msg('copy')", "Copy", show=False),
        Binding("b", "msg('bookmark')", "Bookmark", show=False),
        Binding("delete", "msg('delete')", "Delete", show=False),
        Binding("end", "bottom", "Newest", show=False),
    ]

    class ReachedTop(TMessage):
        pass

    class Action(TMessage):
        def __init__(self, action: str, message: Message) -> None:
            super().__init__()
            self.action = action
            self.message = message

    def __init__(self, renderer: MessageRenderer, media_hook: MediaHook | None = None, **kwargs: Any) -> None:
        super().__init__(**kwargs)
        self.renderer = renderer
        self.media_hook = media_hook
        self.entries: list[LogEntry] = []
        self._messages: list[Message] | None = None
        self._last_day: date | None = None
        self._last_author: str | None = None
        self._last_width = 0

    # ------------------------------------------------------------- building
    def _message_entry(self, msg: Message) -> LogEntry:
        gap = (not self.renderer.compact and self._last_author is not None
               and msg.author.id != self._last_author)
        self._last_author = msg.author.id
        media = [] if self.renderer.images == "hide" else list(msg.media)
        return LogEntry(self.renderer.message(msg), msg, gap, media)

    def _divider_entries(self, day: date) -> list[LogEntry]:
        if not self.renderer.perks.date_dividers or day == self._last_day:
            self._last_day = day
            return []
        self._last_day = day
        self._last_author = None
        return [LogEntry(self.renderer.date_divider(day))]

    def _sync_width(self) -> None:
        width = self.scrollable_content_region.width or self.size.width
        if width > 0:
            self.renderer.width = max(20, width - 2)

    def on_resize(self) -> None:
        width = self.scrollable_content_region.width
        if width != self._last_width:
            self._last_width = width
            if self._messages is not None:
                self.render_all(self._messages)

    def render_all(self, messages: list[Message]) -> None:
        self._messages = messages
        self._sync_width()
        self._last_day = None
        self._last_author = None
        self.entries = []
        banner = self.renderer.banner()
        if banner is not None:
            self.entries.append(LogEntry(banner))
        for msg in messages:
            self.entries += self._divider_entries(msg.timestamp.astimezone().date())
            self.entries.append(self._message_entry(msg))
        self.clear()
        self.extend(MessageItem(e, self.media_hook) for e in self.entries)
        self.call_after_refresh(self._select_last)

    def append_message(self, msg: Message) -> None:
        at_bottom = self.index is None or self.index >= len(self.children) - 1
        new = self._divider_entries(msg.timestamp.astimezone().date()) + [self._message_entry(msg)]
        self.entries += new
        self.extend(MessageItem(e, self.media_hook) for e in new)
        if at_bottom:
            self.call_after_refresh(self._select_last)

    def _append_info(self, entries: list[LogEntry]) -> None:
        self.entries += entries
        self.extend(MessageItem(e, self.media_hook) for e in entries)
        self.call_after_refresh(self.scroll_end, animate=False)

    def system(self, text: str, error: bool = False) -> None:
        p = self.renderer.palette
        self._append_info([LogEntry(Text(f"-- {text}", style=p.error if error else p.muted))])

    def block(self, title: str, body: str) -> None:
        p = self.renderer.palette
        self._append_info([LogEntry(Text(f"-- {title}", style=f"bold {p.accent}")),
                           LogEntry(Text(body, style=p.text))])

    def clear(self):  # type: ignore[override]
        self.entries = [] if self._messages is None else self.entries
        return super().clear()

    def reset(self) -> None:
        self._messages = None
        self.entries = []
        super().clear()

    def _select_last(self) -> None:
        for i in range(len(self.children) - 1, -1, -1):
            if not self.children[i].disabled:
                self.index = i
                break
        self.scroll_end(animate=False)

    # ------------------------------------------------------------- queries
    @property
    def lines(self) -> list[_Line]:
        out: list[_Line] = []
        for e in self.entries:
            out += [_Line(t) for t in e.text.plain.split("\n")]
            out += [_Line(f"[{'gif' if m.is_gif else 'image'}: {m.filename}]") for m in e.media]
        return out

    @property
    def selected_message(self) -> Message | None:
        item = self.highlighted_child
        return item.entry.msg if isinstance(item, MessageItem) else None

    def select_message(self, message_id: str) -> bool:
        for i, child in enumerate(self.children):
            if isinstance(child, MessageItem) and child.entry.msg is not None and child.entry.msg.id == message_id:
                self.index = i
                return True
        return False

    def refresh_media(self, url: str) -> None:
        for child in self.children:
            if isinstance(child, MessageItem) and any(m.fetch_url == url for m in child.entry.media):
                child.refresh_media(url)

    # ------------------------------------------------------------- actions
    def action_older(self) -> None:
        self.post_message(self.ReachedTop())

    def action_bottom(self) -> None:
        self._select_last()

    def action_cursor_up(self) -> None:
        first = next((i for i, c in enumerate(self.children) if not c.disabled), None)
        if self.index is None or first is None or self.index <= first:
            self.post_message(self.ReachedTop())
            return
        super().action_cursor_up()

    def action_msg(self, action: str) -> None:
        msg = self.selected_message
        if msg is not None:
            self.post_message(self.Action(action, msg))
