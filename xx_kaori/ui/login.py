"""Full-screen login: saved accounts, token login, email/password + 2FA."""

from __future__ import annotations

from typing import Any

from rich.text import Text
from textual import on, work
from textual.app import ComposeResult
from textual.binding import Binding
from textual.containers import Horizontal, Vertical, VerticalScroll
from textual.screen import Screen
from textual.widgets import Button, Input, OptionList, Static
from textual.widgets.option_list import Option

from ..auth import (
    TOS_WARNING, CaptchaRequired, LoginError, MfaRequired, SessionStore, check_token, mfa_login,
    password_login,
)
from ..config import Config
from ..models import Profile


class LoginScreen(Screen[tuple[Profile, str]]):
    """Dismisses with (profile, token) once a token has been verified."""

    BINDINGS = [Binding("ctrl+q", "app.quit", "Quit", priority=True)]

    def __init__(self, cfg: Config, sessions: SessionStore, notice: str = "") -> None:
        super().__init__()
        self.cfg = cfg
        self.sessions = sessions
        self.notice = notice
        self._ticket: str | None = None
        self._busy = False

    def compose(self) -> ComposeResult:
        with VerticalScroll(id="login-root"):
            with Vertical(id="login-box", classes="dialog"):
                yield Static(Text("XX Kaori — log in to your Discord account", style="bold"), id="login-title")
                yield Static(Text(f"API: {self.cfg.api_base_url}"), id="login-api")
                yield Static(Text("⚠ " + TOS_WARNING), id="login-warning")
                if self.sessions.accounts:
                    yield Static(Text("Saved accounts — Enter to continue", style="bold"), classes="login-h")
                    yield OptionList(
                        *[Option(f"@{a.username}  ({a.display}, id {a.user_id}, token {a.masked_token})",
                                 id=a.user_id) for a in self.sessions.accounts],
                        id="login-saved",
                    )
                yield Static(Text("1) Account token", style="bold"), classes="login-h")
                with Horizontal(classes="login-row"):
                    yield Input(placeholder="paste your account token (hidden)", password=True, id="login-token")
                    yield Button("Log in", id="login-token-btn", variant="primary")
                yield Static(Text("2) Email / phone + password", style="bold"), classes="login-h")
                with Horizontal(classes="login-row"):
                    yield Input(placeholder="email or phone", id="login-user")
                    yield Input(placeholder="password (hidden)", password=True, id="login-pass")
                    yield Button("Log in", id="login-pass-btn")
                with Horizontal(classes="login-row", id="login-mfa-row"):
                    yield Input(placeholder="6-digit 2FA code or backup code", id="login-mfa")
                    yield Button("Verify", id="login-mfa-btn", variant="primary")
                yield Static(Text(self.notice or ""), id="login-status")
                yield Static(Text("Tab: next field · Enter: submit · Ctrl+Q: quit · "
                                  "nothing is sent anywhere except API_BASE_URL"), id="login-hint")

    def on_mount(self) -> None:
        # Nested containers may still be mounting when the screen's Mount fires
        # (e.g. when pushed right after logout), so finish setup after a refresh.
        self.call_after_refresh(self._setup)

    def _setup(self) -> None:
        if not self.query("#login-token"):
            self.call_after_refresh(self._setup)
            return
        if self.sessions.accounts and self.query("#login-saved"):
            self.query_one("#login-saved", OptionList).focus()
        else:
            self.query_one("#login-token", Input).focus()
        if self.sessions.error:
            self._status(self.sessions.error, error=True)

    # ------------------------------------------------------------- helpers
    def _status(self, text: str, error: bool = False) -> None:
        widget = self.query_one("#login-status", Static)
        widget.update(Text(text, style="bold red" if error else "italic"))
        widget.set_class(error, "error")

    def _set_busy(self, busy: bool) -> None:
        self._busy = busy
        for btn in self.query(Button):
            btn.disabled = busy

    @property
    def _captcha_handler(self):
        return getattr(self.app, "solve_captcha", None)

    async def _finish(self, token: str) -> None:
        self._status("checking the token with /users/@me …")
        profile = await check_token(self.cfg, token, self._captcha_handler)
        try:
            self.sessions.remember(profile, token)
        except OSError as exc:
            self.app.notify(f"logged in, but the session could not be saved: {exc}", severity="warning")
        self.dismiss((profile, token.strip()))

    # ------------------------------------------------------------- actions
    @work(exclusive=True, group="login")
    async def login_with_token(self, token: str) -> None:
        self._set_busy(True)
        try:
            await self._finish(token)
        except LoginError as exc:
            self._status(str(exc), error=True)
        finally:
            self._set_busy(False)

    @work(exclusive=True, group="login")
    async def login_with_password(self, login: str, password: str) -> None:
        keep_password = False
        self._set_busy(True)
        self._status("logging in …")
        try:
            result: Any = await password_login(self.cfg, login, password, self._captcha_handler)
            if isinstance(result, MfaRequired):
                if not result.totp:
                    methods = ", ".join(["sms"] * result.sms + result.other) or "unknown"
                    raise LoginError(f"this account uses {methods} for 2FA, which XX Kaori can't do — "
                                     "use token login")
                self._ticket = result.ticket
                self.query_one("#login-mfa-row").display = True
                self.query_one("#login-mfa", Input).focus()
                self._status("2FA enabled — enter the code from your authenticator app")
                return
            await self._finish(result)
        except CaptchaRequired as exc:
            self._status(str(exc), error=True)
            keep_password = exc.cancelled  # let the user simply press "Log in" again
            if not exc.cancelled:
                self.query_one("#login-token", Input).focus()
        except LoginError as exc:
            self._status(str(exc), error=True)
        finally:
            if self.is_attached and self.query("#login-pass"):  # screen may be gone after success
                if not keep_password:
                    self.query_one("#login-pass", Input).value = ""
                self._set_busy(False)

    @work(exclusive=True, group="login")
    async def verify_mfa(self, code: str) -> None:
        if not self._ticket:
            self._status("log in with email/password first", error=True)
            return
        self._set_busy(True)
        try:
            await self._finish(await mfa_login(self.cfg, self._ticket, code, self._captcha_handler))
        except LoginError as exc:
            self._status(str(exc), error=True)
        finally:
            for box in self.query("#login-mfa"):
                box.value = ""
            self._set_busy(False)

    # ------------------------------------------------------------- events
    @on(OptionList.OptionSelected, "#login-saved")
    def _saved_chosen(self, event: OptionList.OptionSelected) -> None:
        acc = self.sessions.switch(event.option.id or "")
        if acc is not None and not self._busy:
            self.login_with_token(acc.token)

    @on(Button.Pressed, "#login-token-btn")
    @on(Input.Submitted, "#login-token")
    def _token_submit(self) -> None:
        if not self._busy:
            self.login_with_token(self.query_one("#login-token", Input).value)

    @on(Button.Pressed, "#login-pass-btn")
    @on(Input.Submitted, "#login-pass")
    def _password_submit(self) -> None:
        if not self._busy:
            self.login_with_password(self.query_one("#login-user", Input).value,
                                     self.query_one("#login-pass", Input).value)

    @on(Input.Submitted, "#login-user")
    def _user_submit(self) -> None:
        self.query_one("#login-pass", Input).focus()

    @on(Button.Pressed, "#login-mfa-btn")
    @on(Input.Submitted, "#login-mfa")
    def _mfa_submit(self) -> None:
        if not self._busy:
            self.verify_mfa(self.query_one("#login-mfa", Input).value)
