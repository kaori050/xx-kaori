"""Dialog shown when Discord answers an action with a CAPTCHA challenge.

The human solves it — in a browser via the one-time local helper page, or by
pasting a token — and the dialog returns a ``CaptchaSolution`` so the original
request can be retried. Esc / Cancel returns None (the action is cancelled).
"""

from __future__ import annotations

import asyncio

from rich.text import Text
from textual import on, work
from textual.app import ComposeResult
from textual.binding import Binding
from textual.containers import Horizontal, Vertical
from textual.screen import ModalScreen
from textual.widgets import Button, Input, Static

from ..captcha import (
    CaptchaChallenge, CaptchaError, CaptchaHelper, CaptchaSolution, copy_text, has_display, is_ssh,
    open_in_browser, ssh_tunnel_hint,
)
from ..config import Config


class CaptchaScreen(ModalScreen["CaptchaSolution | None"]):
    BINDINGS = [Binding("escape", "cancel", "Cancel")]

    def __init__(self, cfg: Config, challenge: CaptchaChallenge, action: str) -> None:
        super().__init__()
        self.cfg = cfg
        self.challenge = challenge
        self.action = action
        self.helper: CaptchaHelper | None = None
        self.url = challenge.url
        self.opened = False

    def compose(self) -> ComposeResult:
        c = self.challenge
        with Vertical(id="captcha-box", classes="dialog"):
            yield Static(Text(f"Discord wants a CAPTCHA to {self.action}", style="bold"), id="captcha-title")
            if c.previous_rejected:
                yield Static(Text("The previous answer was rejected or expired — solve it again.", style="bold red"))
            yield Static(Text(
                "You solve it (XX Kaori never solves CAPTCHAs itself); then the same action is retried "
                "with your answer.  " + c.describe()), id="captcha-info")
            yield Static("", id="captcha-url")
            yield Static("", id="captcha-status")
            with Horizontal(classes="login-row"):
                yield Button("Open in browser", id="captcha-open")
                yield Button("Copy link", id="captcha-copy")
                yield Button("New link", id="captcha-renew")
            yield Static(Text("…or paste the solved token (from the page's text box):"), classes="login-h")
            with Horizontal(classes="login-row"):
                yield Input(placeholder="P1_… / captcha_key", id="captcha-token")
                yield Button("Submit", id="captcha-submit", variant="primary")
                yield Button("Cancel", id="captcha-cancel")

    def on_mount(self) -> None:
        self.call_after_refresh(self._begin)

    def _begin(self) -> None:
        if not self.query("#captcha-token"):
            self.call_after_refresh(self._begin)
            return
        self.query_one("#captcha-token", Input).focus()
        self.start_helper()

    # ------------------------------------------------------------- helper lifecycle
    def _status(self, text: str, style: str = "italic") -> None:
        self.query_one("#captcha-status", Static).update(Text(text, style=style))

    def _show_url(self) -> None:
        lines = [f"Link: {self.url}"] if self.url else []
        hint = ssh_tunnel_hint(self.helper.port, ssh=is_ssh()) if self.helper and self.helper.port else ""
        if hint:
            lines.append(hint)
        if not self.challenge.renderable and not self.challenge.url:
            lines.append(f"'{self.challenge.service}' challenges can't be shown outside discord.com — the page "
                         "explains how to finish in a browser; or cancel and use token login.")
        self.query_one("#captcha-url", Static).update(Text("\n".join(lines), style="bold"))

    @work(exclusive=True, group="captcha-helper", exit_on_error=False)
    async def start_helper(self) -> None:
        if self.helper is not None:
            await self.helper.stop()
            self.helper = None
        if not self.cfg.captcha_helper and not self.challenge.url:
            self._status("CAPTCHA helper page is disabled ([captcha] helper=false) — paste a token or cancel.")
            return
        if self.cfg.captcha_helper:
            self.helper = CaptchaHelper(self.challenge, self.action, self.cfg.captcha_helper_port)
            try:
                self.url = await self.helper.start()
            except OSError as exc:
                self.helper = None
                self._status(f"could not start the local helper page ({exc}) — paste a token or cancel.",
                             "bold red")
                return
        self._show_url()
        if self.cfg.auto_open_captcha_browser and has_display() and not self.opened:
            self.opened = open_in_browser(self.url)
        if self.opened:
            self._status("Opened in your browser — solve it there; this dialog continues by itself.")
        elif is_ssh() or not has_display():
            tool = copy_text(self.url)
            self.app.copy_to_clipboard(self.url)  # OSC 52: reaches your local terminal over SSH too
            copied = f"copied with {tool}" if tool else "sent to your terminal clipboard (OSC 52) if supported"
            self._status(f"No graphical browser here. Open the link on a machine with a browser ({copied}), "
                         "solve it, and this dialog continues by itself — or paste the token below.")
        else:
            self._status("Press 'Open in browser' (auto-open is off) or open the link yourself.")
        if self.helper is None:
            return
        try:
            token = await self.helper.wait(self.cfg.captcha_timeout)
        except asyncio.TimeoutError:
            await self.helper.stop()
            self._status("The CAPTCHA page expired. Press 'New link' to try again, or Cancel.", "bold red")
            return
        except asyncio.CancelledError:
            return
        self._finish(token)

    def _finish(self, token: str) -> None:
        try:
            solution = CaptchaSolution.for_challenge(self.challenge, token)
        except CaptchaError as exc:
            self._status(str(exc), "bold red")
            return
        self._cleanup()
        self.dismiss(solution)

    def _cleanup(self) -> None:
        if self.helper is not None:
            helper, self.helper = self.helper, None
            asyncio.ensure_future(helper.stop())

    # ------------------------------------------------------------- buttons
    @on(Button.Pressed, "#captcha-open")
    def _open(self) -> None:
        if not self.url:
            self._status("no link yet")
        elif open_in_browser(self.url):
            self.opened = True
            self._status("Opened in your browser.")
        else:
            self._status("No graphical browser available here — use 'Copy link' and open it elsewhere.")

    @on(Button.Pressed, "#captcha-copy")
    def _copy(self) -> None:
        if not self.url:
            return
        tool = copy_text(self.url)
        self.app.copy_to_clipboard(self.url)
        self._status(f"Link copied ({tool or 'OSC 52 terminal clipboard'}).")

    @on(Button.Pressed, "#captcha-renew")
    def _renew(self) -> None:
        self.opened = False
        self.start_helper()

    @on(Button.Pressed, "#captcha-submit")
    @on(Input.Submitted, "#captcha-token")
    def _submit(self) -> None:
        value = self.query_one("#captcha-token", Input).value
        if not value.strip():
            self._status("paste the token first (or wait for the browser page to send it)", "bold red")
            return
        self._finish(value)

    @on(Button.Pressed, "#captcha-cancel")
    def action_cancel(self) -> None:
        self._cleanup()
        self.dismiss(None)
