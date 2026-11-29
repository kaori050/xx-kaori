"""Account login and saved sessions.

* Token login: the token is checked with GET /users/@me before it is saved.
* Email/phone + password login via POST /auth/login, with TOTP 2FA via
  POST /auth/mfa/totp. If Discord answers with a CAPTCHA challenge, the
  ``captcha_handler`` (the TUI's CAPTCHA dialog) lets *you* solve it and the
  request is retried with your solution (see captcha.py). Nothing is solved
  automatically. SMS/WebAuthn/new-location checks point you to token login.
* Sessions live in ``~/.local/share/xx-kaori/session.json`` (dir 0700, file
  0600, atomic writes). Several accounts can be saved; one is active.

Using a user account from a third-party client is against Discord's Terms of
Service and can get the account limited or terminated. XX Kaori does not
disguise itself as the official client. See README.
"""

from __future__ import annotations

import json
import os
import re
import tempfile
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Mapping

from .config import Config
from .vault import FileVault, TokenVault
from .models import Profile
from .net.rest import ApiError, CaptchaHandler, CaptchaRequiredError, NetworkError, RestClient

TOS_WARNING = (
    "Third-party clients for user accounts are against Discord's Terms of Service. "
    "Discord may lock, limit or terminate the account. XX Kaori does not disguise itself "
    "as the official client and does not automate anything — use it at your own risk."
)
_TOKEN_RE = re.compile(r"^[A-Za-z0-9_\-.]{20,200}$")


class LoginError(RuntimeError):
    """Shown to the user as-is."""


class CaptchaRequired(LoginError):
    def __init__(self, message: str, cancelled: bool = False) -> None:
        super().__init__(message)
        self.cancelled = cancelled


@dataclass
class MfaRequired:
    ticket: str
    totp: bool
    sms: bool
    other: list[str]


@dataclass
class Account:
    user_id: str
    username: str
    display: str
    token: str
    saved_at: str
    discriminator: str = "0"
    last_status: str = "online"

    @property
    def handle(self) -> str:
        if self.discriminator and self.discriminator not in ("0", "0000"):
            return f"{self.username}#{self.discriminator}"
        return f"@{self.username}"

    @property
    def initials(self) -> str:
        parts = [p for p in (self.display or self.username).replace("_", " ").split() if p]
        return ("".join(p[0] for p in parts[:2]) or self.username[:2]).upper()

    @property
    def masked_token(self) -> str:
        return mask_token(self.token)


def mask_token(token: str) -> str:
    return f"{token[:4]}…{token[-4:]}" if len(token) > 12 else "…"


def clean_token(raw: str) -> str:
    token = raw.strip().strip('"').strip("'")
    for prefix in ("Bot ", "Bearer "):
        if token.startswith(prefix):
            raise LoginError("that looks like a bot/OAuth token — XX Kaori logs into a user account")
    if not _TOKEN_RE.match(token):
        raise LoginError("that doesn't look like an account token (letters, digits, '.', '_' and '-' only)")
    return token


# --------------------------------------------------------------------------- API
async def check_token(cfg: Config, token: str, captcha_handler: CaptchaHandler | None = None) -> Profile:
    """Validate a token against API_BASE_URL/users/@me."""
    token = clean_token(token)
    rest = RestClient(cfg, token, captcha_handler)
    try:
        return await rest.me()
    except NetworkError as exc:
        raise LoginError(f"can't reach {cfg.api_host}: {exc}") from exc
    except CaptchaRequiredError as exc:
        raise _login_error(exc) from exc
    except ApiError as exc:
        if exc.status == 401:
            raise LoginError("token rejected (expired, revoked or mistyped)") from exc
        raise LoginError(f"profile check failed: {exc}") from exc
    finally:
        await rest.aclose()


def _login_error(exc: ApiError) -> LoginError:
    if isinstance(exc, CaptchaRequiredError):
        if exc.cancelled:
            return CaptchaRequired("CAPTCHA cancelled — press Log in to try again, or use token login.",
                                   cancelled=True)
        return CaptchaRequired(
            "Discord wants a CAPTCHA and it wasn't solved (or was rejected/expired). Try again — "
            "or log in once in a browser at discord.com and use token login."
        )
    data = exc.data or {}
    errors = data.get("errors") or {}
    for field in ("login", "password", "code"):
        detail = errors.get(field, {}).get("_errors") if isinstance(errors.get(field), dict) else None
        if detail:
            return LoginError(f"{field}: {detail[0].get('message', 'invalid')}")
    if exc.status == 0:
        return LoginError(str(exc))
    return LoginError(f"login failed: {exc}")


async def password_login(cfg: Config, login: str, password: str,
                         captcha_handler: CaptchaHandler | None = None) -> str | MfaRequired:
    """Returns a token, or MfaRequired if a second factor is needed. A CAPTCHA challenge
    is handed to ``captcha_handler`` and the login is retried with the solution."""
    if not login.strip() or not password:
        raise LoginError("enter your email/phone and password")
    rest = RestClient(cfg, captcha_handler=captcha_handler)
    try:
        data = await rest.login(login.strip(), password)
    except ApiError as exc:
        raise _login_error(exc) from exc
    finally:
        await rest.aclose()
    if data.get("token"):
        return str(data["token"])
    if data.get("mfa") and data.get("ticket"):
        other = [k for k in ("backup", "webauthn") if data.get(k)]
        return MfaRequired(str(data["ticket"]), bool(data.get("totp")), bool(data.get("sms")), other)
    if data.get("captcha_key") or data.get("captcha_sitekey"):
        raise CaptchaRequired("Discord still wants a CAPTCHA — try again or use token login")
    if data.get("suspended_user_token") or data.get("required_actions"):
        raise LoginError("Discord wants extra verification for this account — finish it in a browser, "
                         "then use token login")
    raise LoginError("unexpected login response — use token login instead")


async def mfa_login(cfg: Config, ticket: str, code: str, captcha_handler: CaptchaHandler | None = None) -> str:
    code = code.strip().replace(" ", "")
    if not re.fullmatch(r"\d{6}|[a-z0-9]{8}", code):
        raise LoginError("enter the 6-digit code from your authenticator app (or an 8-char backup code)")
    rest = RestClient(cfg, captcha_handler=captcha_handler)
    try:
        data = await rest.mfa_totp(ticket, code)
    except ApiError as exc:
        raise _login_error(exc) from exc
    finally:
        await rest.aclose()
    if not data.get("token"):
        raise LoginError("2FA failed — try again or use token login")
    return str(data["token"])


async def remote_logout(cfg: Config, token: str) -> bool:
    """Ask Discord to invalidate the token (best effort)."""
    rest = RestClient(cfg, token)
    try:
        await rest.logout()
        return True
    except ApiError:
        return False
    finally:
        await rest.aclose()


# --------------------------------------------------------------------------- storage
def default_session_path(environ: Mapping[str, str] | None = None) -> Path:
    env = os.environ if environ is None else environ
    base = env.get("XDG_DATA_HOME") or str(Path.home() / ".local" / "share")
    return Path(base) / "xx-kaori" / "session.json"


class SessionStore:
    """Saved accounts. ``SessionStore(None)`` keeps them in memory only."""

    def __init__(self, path: Path | None, vault: TokenVault | None = None) -> None:
        self.path = path
        self.vault: TokenVault = vault or FileVault()
        self.accounts: list[Account] = []
        self.active: str | None = None
        self.error: str | None = None
        if path is not None:
            self._load()

    def _load(self) -> None:
        assert self.path is not None
        if not self.path.exists():
            return
        try:
            data = json.loads(self.path.read_text(encoding="utf-8"))
            known = set(Account.__dataclass_fields__)
            self.accounts = [Account(**{k: v for k, v in a.items() if k in known})
                             for a in data.get("accounts", []) if isinstance(a, dict)]
            self.active = data.get("active")
            for acc in self.accounts:
                if not acc.token:  # token kept in the OS keyring
                    try:
                        acc.token = self.vault.get(acc.user_id) or ""
                    except Exception as exc:
                        self.error = f"cannot read the token of @{acc.username} from {self.vault.name}: {exc}"
            missing = [a for a in self.accounts if not a.token]
            if missing and not self.error:
                self.error = f"no stored token for {', '.join('@' + a.username for a in missing)} — log in again"
            self.accounts = [a for a in self.accounts if a.token]
        except (OSError, ValueError, TypeError) as exc:
            self.error = f"session file unreadable ({exc}) — please log in again"
            self.accounts, self.active = [], None
        if self.path.exists():
            mode = self.path.stat().st_mode & 0o777
            if mode & 0o077:
                os.chmod(self.path, 0o600)  # tighten permissions left by other tools

    def _save(self) -> None:
        if self.path is None:
            return
        self.path.parent.mkdir(parents=True, exist_ok=True)
        os.chmod(self.path.parent, 0o700)
        rows = []
        for a in self.accounts:
            row = asdict(a)
            if not self.vault.inline:
                self.vault.set(a.user_id, a.token)
                row["token"] = ""  # the OS keyring holds it
            rows.append(row)
        payload = {"version": 1, "active": self.active, "storage": self.vault.name, "accounts": rows}
        fd, tmp = tempfile.mkstemp(dir=self.path.parent, prefix=".session-", suffix=".json")
        try:
            os.fchmod(fd, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                json.dump(payload, fh, indent=2)
            os.replace(tmp, self.path)
        except BaseException:
            try:
                os.unlink(tmp)
            except OSError:
                pass
            raise

    @property
    def current(self) -> Account | None:
        return next((a for a in self.accounts if a.user_id == self.active), None)

    def remember(self, profile: Profile, token: str) -> Account:
        acc = Account(
            user_id=profile.user.id,
            username=profile.user.username,
            display=profile.user.display,
            token=token,
            saved_at=datetime.now(timezone.utc).isoformat(timespec="seconds"),
            discriminator=profile.user.discriminator,
        )
        self.accounts = [a for a in self.accounts if a.user_id != acc.user_id] + [acc]
        self.active = acc.user_id
        self._save()
        return acc

    def switch(self, user_id: str) -> Account | None:
        acc = next((a for a in self.accounts if a.user_id == user_id), None)
        if acc is not None:
            self.active = acc.user_id
            self._save()
        return acc

    def forget(self, user_id: str | None = None) -> Account | None:
        uid = user_id or self.active
        acc = next((a for a in self.accounts if a.user_id == uid), None)
        self.accounts = [a for a in self.accounts if a.user_id != uid]
        if self.active == uid:
            self.active = None
        if acc is not None and not self.vault.inline:
            self.vault.delete(acc.user_id)
        self._save()
        return acc

    def set_status(self, user_id: str, status: str) -> None:
        for a in self.accounts:
            if a.user_id == user_id and a.last_status != status:
                a.last_status = status
                self._save()

    def describe(self) -> list[dict[str, Any]]:
        return [{"user": a.handle, "id": a.user_id, "token": a.masked_token,
                 "active": a.user_id == self.active} for a in self.accounts]
