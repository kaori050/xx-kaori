"""Account manager: ↑/↓ choose · Enter switch · N add · Del remove · Esc close."""

from __future__ import annotations

from rich.text import Text
from textual import on
from textual.app import ComposeResult
from textual.binding import Binding
from textual.containers import Horizontal, Vertical
from textual.screen import ModalScreen
from textual.widgets import Button, OptionList, Static
from textual.widgets.option_list import Option

from ..auth import SessionStore
from ..perks import hashed_colour

STATUS_DOT = {"online": ("●", "green"), "idle": ("●", "yellow"), "dnd": ("●", "red"),
              "invisible": ("○", "grey50"), "offline": ("○", "grey50")}


class AccountsScreen(ModalScreen[tuple[str, str] | None]):
    """Dismisses with ("switch", user_id) · ("add", "") · ("remove", user_id) or None."""

    BINDINGS = [
        Binding("escape", "cancel", "Close"),
        Binding("n", "add", "Add"),
        Binding("delete", "remove", "Remove"),
    ]

    def __init__(self, sessions: SessionStore, active_id: str | None, live_status: str = "online") -> None:
        super().__init__()
        self.sessions = sessions
        self.active_id = active_id
        self.live_status = live_status

    def _row(self, acc) -> Text:
        t = Text()
        t.append(f" {acc.initials:<2} ", style=f"bold black on {hashed_colour(acc.user_id)}")
        status = self.live_status if acc.user_id == self.active_id else "offline"
        dot, colour = STATUS_DOT.get(status, ("○", "grey50"))
        t.append(f" {dot} ", style=colour)
        t.append(acc.display, style="bold")
        t.append(f"  {acc.handle}  id {acc.user_id}", style="dim")
        if acc.user_id == self.active_id:
            t.append("  ◀ active", style="bold")
        return t

    def compose(self) -> ComposeResult:
        with Vertical(classes="dialog accounts-dialog"):
            yield Static(Text("Accounts", style="bold"))
            yield Static(Text(f"tokens stored in: {self.sessions.vault.name}", style="italic"))
            options = [Option(self._row(a), id=a.user_id) for a in self.sessions.accounts]
            if not options:
                options = [Option("no saved accounts yet", id="__none__", disabled=True)]
            yield OptionList(*options, id="accounts-list")
            with Horizontal(classes="login-row"):
                yield Button("Switch [Enter]", id="acc-switch", variant="primary")
                yield Button("Add account [N]", id="acc-add")
                yield Button("Remove [Del]", id="acc-remove")
                yield Button("Close [Esc]", id="acc-close")

    def on_mount(self) -> None:
        ol = self.query_one("#accounts-list", OptionList)
        ol.focus()
        for i, a in enumerate(self.sessions.accounts):
            if a.user_id == self.active_id:
                ol.highlighted = i

    def _current(self) -> str | None:
        ol = self.query_one("#accounts-list", OptionList)
        if ol.highlighted is None:
            return None
        oid = ol.get_option_at_index(ol.highlighted).id
        return None if oid == "__none__" else oid

    @on(OptionList.OptionSelected, "#accounts-list")
    @on(Button.Pressed, "#acc-switch")
    def _switch(self) -> None:
        uid = self._current()
        if uid is None:
            return
        if uid == self.active_id:
            self.notify("already using this account")
            return
        self.dismiss(("switch", uid))

    @on(Button.Pressed, "#acc-add")
    def action_add(self) -> None:
        self.dismiss(("add", ""))

    @on(Button.Pressed, "#acc-remove")
    def action_remove(self) -> None:
        uid = self._current()
        if uid is not None:
            self.dismiss(("remove", uid))

    @on(Button.Pressed, "#acc-close")
    def action_cancel(self) -> None:
        self.dismiss(None)
