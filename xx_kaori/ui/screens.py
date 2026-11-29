"""Modal screens: hotkey cheat sheet / help, and a generic filterable picker."""

from __future__ import annotations

from typing import Any, Sequence

from rich.table import Table
from rich.text import Text
from textual.app import ComposeResult
from textual.binding import Binding
from textual.containers import Vertical, VerticalScroll
from textual.screen import ModalScreen
from textual.widgets import Input, OptionList, Static
from textual.widgets.option_list import Option

from ..search import fuzzy_score

HOTKEYS: list[tuple[str, str]] = [
    ("Tab / Shift+Tab", "move between panels (servers · channels · messages · input)"),
    ("↑ / ↓, Enter", "move · open channel / join voice / actions menu on a message"),
    ("S / F7", "Settings (theme, font, density, images, encryption, voice, network)"),
    ("A  (or click the header)", "Accounts: switch, add, remove"),
    ("V", "Voice: join a channel / voice menu"),
    ("M · D · P · L", "voice: mic · sound · push-to-talk · leave"),
    ("F / Ctrl+F", "search messages"),
    ("? / F1", "this help"),
    ("I · /", "write a message · type a command"),
    ("U / F5 · G / F6", "attach an image · send a GIF"),
    ("Messages: R E O C B Del", "reply · edit · open image/GIF · copy · bookmark · delete"),
    ("Messages: Home / ↑ at top", "load older messages"),
    ("Channels: R", "mark as read"),
    ("Esc (in the input)", "cancel reply/edit, or jump to the messages"),
    ("↑ / ↓ (in the input)", "input history"),
    ("Ctrl+K · Ctrl+P · Ctrl+B · Ctrl+U · F12", "message menu · go to channel · bookmarks · members · account"),
    ("F2 / Ctrl+T · F10 / Ctrl+O", "next theme · next font style"),
    ("F3 · F4 · F8 · F9", "macros · stickers · badge animation · bell"),
    ("Image viewer", "Space pause · ←/→ frame · H high quality · O open original · Esc back"),
    ("Ctrl+Q", "quit"),
]

COMMANDS: list[tuple[str, str, str]] = [
    # (section, command, description)
    ("Chat", "/help, /hotkeys", "this screen"),
    ("Chat", "//text", "send a message that starts with '/'"),
    ("Chat", "/clear", "clear the message pane (local)"),
    ("Chat", "/reply [n] [text]", "reply to the n-th newest message"),
    ("Chat", "/edit [new text]", "edit your last message (no text: load it into the input)"),
    ("Chat", "/delete [n]", "delete your n-th last message (asks first)"),
    ("Chat", "/react <emoji> [n]", "toggle a real Discord reaction"),
    ("Chat", "/older, /members [on|off]", "load older history / member list"),
    ("Account", "/me (F12), /presence online|idle|dnd|invisible", "profile / your status"),
    ("Account", "/accounts [name], /login, /logout, /reconnect", "switch / add / leave account"),
    ("Search", "/find <words> [from:x] [in:chan] [is:saved]", "search loaded messages"),
    ("Search", "/find #name, /go <name>", "find / jump to a channel"),
    ("Saved", "/save [n] [note]", "bookmark the n-th newest message (default 1)"),
    ("Saved", "/saved, /unsave [n]", "list bookmarks / remove one"),
    ("Reactions", "/lreact <:emote:|emoji> [n]", "toggle a LOCAL-only mark (never sent)"),
    ("Macros", "/m <name> [extra]", "send a macro; {me} {channel} {guild} {time} {date} {extra}"),
    ("Macros", "/macro add <name> <text>", "create / overwrite a macro"),
    ("Macros", "/macro del <name>, /macros", "delete / list macros"),
    ("Fun", "/sticker <name>, /stickers", "send an ASCII-art sticker / browse"),
    ("Fun", "/emotes", "list :shortcodes:"),
    ("Fun", "/enc <mode> [key] <text>, /s …, >>mode text", "fun-encrypt one message"),
    ("Fun", "/rot13 /b64 /rev /leet <text>, /xor <key> <text>", "shortcuts"),
    ("Fun", "/enc <mode> [key] [n], /enc off", "fun-encrypt the next n messages"),
    ("Fun", "/key <secret>, /keys, /decode on|off", "xor keys / raw view"),
    ("Nitro*", "/status <text>|clear", "custom status (shortcodes ok)"),
    ("Nitro*", "/badge add <TEXT> [static|blink|rainbow|pulse]", "add a badge"),
    ("Nitro*", "/badge clear, /badges", "remove / list badges"),
    ("Nitro*", "/banner <text>|clear", "banner at the top of every channel"),
    ("Nitro*", "/anim on|off", "badge animation"),
    ("Notify", "/bell on|off, /notify all|mentions|off", "terminal bell / what notifies"),
    ("Notify", "/watch <word>, /unwatch <word>", "keyword highlights"),
    ("Look", "/theme <name>, /themes", "switch theme instantly (saved to config)"),
    ("Look", "/font <style>, /fonts", "in-app font style (saved to config) / preview"),
    ("Look", "/termfont [terminal]", "config snippet for your terminal emulator's font"),
    ("Look", "/termfont family <name>, size <n>", "set the wanted terminal font (saved)"),
    ("Look", "/termfont export [terminal], apply", "write snippet file / live size (kitty)"),
    ("App", "/privacy", "show telemetry status and allowed hosts"),
    ("CAPTCHA", "(dialog appears by itself)", "solve in a browser / paste the token; Esc cancels the action"),
    ("App", "/quit", "exit"),
]


class HelpScreen(ModalScreen[None]):
    BINDINGS = [
        Binding("escape", "dismiss", "Close"),
        Binding("f1", "dismiss", "Close"),
        Binding("q", "dismiss", "Close"),
    ]

    def __init__(self, palette_accent: str, palette_muted: str) -> None:
        super().__init__()
        self.accent = palette_accent
        self.muted = palette_muted

    def compose(self) -> ComposeResult:
        keys = Table.grid(padding=(0, 2))
        keys.add_column(style=f"bold {self.accent}", no_wrap=True)
        keys.add_column()
        for k, d in HOTKEYS:
            keys.add_row(Text(k), Text(d))  # Text(): no markup parsing of "[...]"
        cmds = Table.grid(padding=(0, 2))
        cmds.add_column(style=self.muted, no_wrap=True)
        cmds.add_column(style=f"bold {self.accent}")
        cmds.add_column()
        last = None
        for section, cmd, desc in COMMANDS:
            cmds.add_row(Text(section if section != last else ""), Text(cmd), Text(desc))
            last = section
        footer = Text(
            "* «Terminal Nitro» perks are local and cosmetic: only you see them, nothing is billed "
            "or unlocked on the server. Esc / F1 / q to close.",
            style=self.muted,
        )
        with Vertical(id="help-box", classes="dialog"):
            yield Static(Text("XX Kaori — hotkeys & commands", style=f"bold {self.accent}"))
            with VerticalScroll():
                yield Static(keys)
                yield Static("")
                yield Static(cmds)
                yield Static("")
                yield Static(footer)


class PickerScreen(ModalScreen[Any]):
    """Filterable list. Dismisses with the chosen value, or None on Esc."""

    BINDINGS = [Binding("escape", "cancel", "Close")]

    def __init__(self, title: str, items: Sequence[tuple[str | Text, Any]], *, filterable: bool = True,
                 empty_text: str = "nothing here yet", preview: dict[Any, str] | None = None) -> None:
        super().__init__()
        self.title_text = title
        self.items = list(items)
        self.filterable = filterable
        self.empty_text = empty_text
        self.preview = preview or {}

    def compose(self) -> ComposeResult:
        with Vertical(id="picker-box", classes="dialog"):
            yield Static(Text(self.title_text, style="bold"), id="picker-title")
            if self.filterable:
                yield Input(placeholder="type to filter…", id="picker-filter")
            yield OptionList(id="picker-list")
            if self.preview:
                yield Static("", id="picker-preview")

    def on_mount(self) -> None:
        self._fill("")
        (self.query_one("#picker-filter") if self.filterable else self.query_one(OptionList)).focus()

    def _fill(self, needle: str) -> None:
        ol = self.query_one(OptionList)
        ol.clear_options()
        ranked = []
        for i, (label, _value) in enumerate(self.items):
            plain = label.plain if isinstance(label, Text) else str(label)
            score = fuzzy_score(needle, plain) if needle else 0
            if score is not None:
                ranked.append((score, i, label))
        ranked.sort(key=lambda t: (t[0], t[1]))
        if not ranked:
            ol.add_option(Option(Text(self.empty_text, style="italic"), id="__none__", disabled=True))
            return
        ol.add_options(Option(label, id=str(i)) for _, i, label in ranked)
        ol.highlighted = 0
        self._show_preview(ranked[0][1])

    def _show_preview(self, index: int) -> None:
        if not self.preview:
            return
        value = self.items[index][1]
        self.query_one("#picker-preview", Static).update(Text(self.preview.get(value, "")))

    def on_input_changed(self, event: Input.Changed) -> None:
        self._fill(event.value)

    def on_input_submitted(self, event: Input.Submitted) -> None:
        event.stop()
        ol = self.query_one(OptionList)
        if ol.highlighted is not None:
            self._choose(ol.get_option_at_index(ol.highlighted).id)

    def on_key(self, event) -> None:
        # Arrow keys in the filter box drive the list.
        if self.filterable and event.key in ("down", "up") and self.focused is self.query_one("#picker-filter"):
            ol = self.query_one(OptionList)
            if ol.option_count:
                cur = ol.highlighted or 0
                ol.highlighted = max(0, min(ol.option_count - 1, cur + (1 if event.key == "down" else -1)))
            event.stop()

    def on_option_list_option_highlighted(self, event: OptionList.OptionHighlighted) -> None:
        if event.option.id and event.option.id != "__none__":
            self._show_preview(int(event.option.id))

    def on_option_list_option_selected(self, event: OptionList.OptionSelected) -> None:
        self._choose(event.option.id)

    def _choose(self, option_id: str | None) -> None:
        if option_id is None or option_id == "__none__":
            return
        self.dismiss(self.items[int(option_id)][1])

    def action_cancel(self) -> None:
        self.dismiss(None)
