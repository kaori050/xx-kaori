"""REST client for a Discord user account. Every URL is built from API_BASE_URL.

The client identifies itself honestly (``User-Agent: xx-kaori/…``). It does
not send ``X-Super-Properties``, browser fingerprints or any of the official
client's tracking/"science" calls, and it does not imitate the official client.
"""

from __future__ import annotations

import asyncio
import json
import logging
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Awaitable, Callable
from urllib.parse import quote, urlsplit

import httpx

from .. import __version__
from ..captcha import CaptchaChallenge, CaptchaSolution
from ..config import GATEWAY_QUERY, Config
from ..models import Channel, Message, Profile
from ..privacy import GUARD, BlockedConnectionError

log = logging.getLogger(__name__)

USER_AGENT = f"xx-kaori/{__version__} (+https://github.com/kaori050/xx-kaori)"


class ApiError(RuntimeError):
    def __init__(self, status: int, message: str, code: int = 0, data: Any = None) -> None:
        super().__init__(f"HTTP {status}: {message}" if status else message)
        self.status = status
        self.code = code
        self.data = data if isinstance(data, dict) else {}


class CaptchaRequiredError(ApiError):
    """Discord wants a CAPTCHA and nobody solved it (no handler, cancelled, or too many tries)."""

    def __init__(self, challenge: CaptchaChallenge, action: str, cancelled: bool = False) -> None:
        reason = "cancelled" if cancelled else ("rejected/expired" if challenge.previous_rejected else "required")
        super().__init__(400, f"CAPTCHA {reason} for: {action}", 0, {})
        self.challenge = challenge
        self.action = action
        self.cancelled = cancelled


# (challenge, human-readable action) -> solution, or None to cancel
CaptchaHandler = Callable[[CaptchaChallenge, str], Awaitable["CaptchaSolution | None"]]


def describe_action(method: str, path: str) -> str:
    if path.startswith("auth/login"):
        return "log in"
    if path.startswith("auth/mfa"):
        return "verify 2FA"
    if re.fullmatch(r"channels/\d+/messages", path):
        return "send a message" if method == "POST" else "load messages"
    if re.fullmatch(r"channels/\d+/messages/\d+", path):
        return {"PATCH": "edit a message", "DELETE": "delete a message"}.get(method, "message action")
    if "/reactions/" in path:
        return "react to a message"
    return f"{method} {path}"


class NetworkError(ApiError):
    """Could not reach API_BASE_URL at all (DNS, refused, TLS, timeout, blocked)."""

    def __init__(self, message: str) -> None:
        super().__init__(0, message)


class RestClient:
    MAX_RETRIES = 3
    MAX_CAPTCHA_ATTEMPTS = 3

    def __init__(self, cfg: Config, token: str | None = None,
                 captcha_handler: CaptchaHandler | None = None) -> None:
        self.cfg = cfg
        self.token = token
        self.captcha_handler = captcha_handler
        headers = {"User-Agent": USER_AGENT, "Accept": "application/json"}
        if token:
            headers["Authorization"] = token  # user tokens are sent as-is, no "Bot " prefix
        self._client = httpx.AsyncClient(
            base_url=cfg.api_base_url + "/",
            headers=headers,
            timeout=cfg.request_timeout,
            trust_env=False,          # ignore HTTP(S)_PROXY / netrc
            follow_redirects=False,   # a redirect could point off-allowlist
            event_hooks={"request": [self._enforce_allowlist]},
        )

    async def _enforce_allowlist(self, request: httpx.Request) -> None:
        host = request.url.host.lower()
        if host != self.cfg.api_host:
            raise BlockedConnectionError(f"request to {host!r} blocked: not the API_BASE_URL host")
        if GUARD.installed and not GUARD.is_host_allowed(host):
            raise BlockedConnectionError(f"request to {host!r} blocked by network guard")

    async def request(self, method: str, path: str, **kwargs: Any) -> Any:
        """Send a request; if Discord answers with a CAPTCHA challenge, ask the handler
        (a human in the TUI) for a solution and retry the *same* request with it."""
        path = path.lstrip("/")
        if urlsplit(path).scheme or path.startswith("/"):
            raise ValueError("absolute URLs are not allowed; paths are relative to API_BASE_URL")
        action = describe_action(method, path)
        solution: CaptchaSolution | None = None
        for _ in range(self.MAX_CAPTCHA_ATTEMPTS + 1):
            try:
                return await self._request_once(method, path, solution, **kwargs)
            except ApiError as exc:
                challenge = CaptchaChallenge.from_response(exc.data)
                if challenge is None:
                    raise
                if self.captcha_handler is None:
                    raise CaptchaRequiredError(challenge, action) from exc
                solution = await self.captcha_handler(challenge, action)
                if solution is None:
                    raise CaptchaRequiredError(challenge, action, cancelled=True) from exc
                log.info("retrying %s with a CAPTCHA solution", action)
        raise CaptchaRequiredError(challenge, action)

    async def _request_once(self, method: str, path: str, solution: CaptchaSolution | None, **kwargs: Any) -> Any:
        if solution is not None:
            kwargs = dict(kwargs)
            kwargs["headers"] = {**(kwargs.get("headers") or {}), **solution.headers()}
            if path.startswith("auth/") and isinstance(kwargs.get("json"), dict):
                kwargs["json"] = {**kwargs["json"], **solution.body_fields()}
        for attempt in range(self.MAX_RETRIES + 1):
            try:
                resp = await self._client.request(method, path, **kwargs)
            except BlockedConnectionError:
                raise
            except httpx.HTTPError as exc:
                raise NetworkError(f"cannot reach {self.cfg.api_host}: {exc.__class__.__name__}: {exc}") from exc
            except OSError as exc:  # guard refusals surface as OSError subclasses
                raise NetworkError(f"cannot reach {self.cfg.api_host}: {exc}") from exc
            if resp.status_code == 429 and attempt < self.MAX_RETRIES:
                try:
                    retry = float(resp.json().get("retry_after", 1.0))
                except Exception:
                    retry = float(resp.headers.get("Retry-After", 1.0) or 1.0)
                log.warning("rate limited on %s %s, retrying in %.2fs", method, path, retry)
                await asyncio.sleep(min(max(retry, 0.1), 30.0))
                continue
            if resp.status_code >= 400:
                try:
                    body = resp.json()
                except Exception:
                    body = {}
                message = body.get("message") if isinstance(body, dict) else None
                code = body.get("code", 0) if isinstance(body, dict) else 0
                raise ApiError(resp.status_code, str(message or resp.text or resp.reason_phrase)[:300], code, body)
            if resp.status_code == 204 or not resp.content:
                return None
            try:
                return resp.json()
            except ValueError as exc:
                raise ApiError(resp.status_code, "server returned invalid JSON") from exc
        raise ApiError(429, "rate limited")

    # --------------------------------------------------------------- account
    async def me(self) -> Profile:
        return Profile.from_json(await self.request("GET", "users/@me"))

    async def gateway_url(self) -> str:
        """Ask API_BASE_URL which gateway to use (keeps API_BASE_URL the single root)."""
        data = await self.request("GET", "gateway")
        url = (data or {}).get("url") if isinstance(data, dict) else None
        if not url:
            raise ApiError(0, "API did not announce a gateway URL")
        if "encoding=" in url:
            return url
        return f"{url}&{GATEWAY_QUERY}" if "?" in url else f"{url.rstrip('/')}/?{GATEWAY_QUERY}"

    async def login(self, login: str, password: str) -> dict[str, Any]:
        return await self.request("POST", "auth/login", json={
            "login": login, "password": password, "undelete": False,
        }) or {}

    async def mfa_totp(self, ticket: str, code: str) -> dict[str, Any]:
        return await self.request("POST", "auth/mfa/totp", json={"code": code, "ticket": ticket}) or {}

    async def logout(self) -> None:
        await self.request("POST", "auth/logout", json={"provider": None, "voip_provider": None})

    # --------------------------------------------------------------- channels
    async def dm_channels(self) -> list[Channel]:
        data = await self.request("GET", "users/@me/channels")
        return [Channel.from_json(c) for c in data or [] if isinstance(c, dict)]

    async def guild_channels(self, guild_id: str) -> list[Channel]:
        data = await self.request("GET", f"guilds/{guild_id}/channels")
        return [Channel.from_json(c, guild_id) for c in data or [] if isinstance(c, dict)]

    # --------------------------------------------------------------- messages
    async def messages(self, channel_id: str, limit: int = 50, before: str | None = None) -> list[Message]:
        params: dict[str, Any] = {"limit": max(1, min(limit, 100))}
        if before:
            params["before"] = before
        data = await self.request("GET", f"channels/{channel_id}/messages", params=params)
        msgs = [Message.from_json(m) for m in data or [] if isinstance(m, dict)]
        msgs.sort(key=lambda m: int(m.id) if m.id.isdigit() else 0)
        return msgs

    async def send_message(self, channel_id: str, content: str, reply_to: str | None = None,
                           files: list[Path] | None = None) -> Message:
        body: dict[str, Any] = {"content": content}
        if reply_to:
            body["message_reference"] = {"message_id": reply_to, "channel_id": channel_id,
                                         "fail_if_not_exists": False}
        if not files:
            return Message.from_json(await self.request("POST", f"channels/{channel_id}/messages", json=body))
        from ..media import check_upload

        parts = []
        body["attachments"] = []
        for i, path in enumerate(files):
            ctype = check_upload(path)
            parts.append((f"files[{i}]", (path.name, path.read_bytes(), ctype)))
            body["attachments"].append({"id": i, "filename": path.name})
        return Message.from_json(await self.request(
            "POST", f"channels/{channel_id}/messages", data={"payload_json": json.dumps(body)}, files=parts))

    async def search_gifs(self, query: str, limit: int = 20) -> list["GifResult"]:
        params = {"q": query, "media_format": "gif", "provider": "tenor", "locale": "en-US", "limit": limit}
        data = await self.request("GET", "gifs/search", params=params)
        return [GifResult.from_json(g) for g in data or [] if isinstance(g, dict)][:limit]

    async def trending_gifs(self, limit: int = 20) -> list["GifResult"]:
        data = await self.request("GET", "gifs/trending-gifs",
                                  params={"media_format": "gif", "provider": "tenor", "locale": "en-US"})
        return [GifResult.from_json(g) for g in data or [] if isinstance(g, dict)][:limit]

    async def edit_message(self, channel_id: str, message_id: str, content: str) -> Message:
        return Message.from_json(await self.request(
            "PATCH", f"channels/{channel_id}/messages/{message_id}", json={"content": content}))

    async def delete_message(self, channel_id: str, message_id: str) -> None:
        await self.request("DELETE", f"channels/{channel_id}/messages/{message_id}")

    async def typing(self, channel_id: str) -> None:
        await self.request("POST", f"channels/{channel_id}/typing")

    async def add_reaction(self, channel_id: str, message_id: str, emoji: str) -> None:
        await self.request("PUT", f"channels/{channel_id}/messages/{message_id}/reactions/{quote(emoji)}/@me")

    async def remove_reaction(self, channel_id: str, message_id: str, emoji: str) -> None:
        await self.request("DELETE", f"channels/{channel_id}/messages/{message_id}/reactions/{quote(emoji)}/@me")

    async def ack(self, channel_id: str, message_id: str) -> None:
        await self.request("POST", f"channels/{channel_id}/messages/{message_id}/ack", json={"token": None})

    async def aclose(self) -> None:
        await self._client.aclose()


@dataclass
class GifResult:
    title: str
    url: str        # what gets sent (Discord embeds it)
    preview: str    # image to preview in the picker

    @classmethod
    def from_json(cls, g: dict[str, Any]) -> "GifResult":
        url = str(g.get("url") or g.get("src") or "")
        preview = str(g.get("gif_src") or g.get("preview") or g.get("src") or "")
        return cls(str(g.get("title") or g.get("id") or "gif")[:80], url, preview)


class MediaClient:
    """Downloads images/GIFs. Never sends the account token; only hosts allowed by
    ``Config.media_host_allowed`` (Discord's CDN by default); size-capped; no redirects."""

    def __init__(self, cfg: Config) -> None:
        from ..media import MAX_BYTES

        self.cfg = cfg
        self.max_bytes = MAX_BYTES
        self._client = httpx.AsyncClient(
            headers={"User-Agent": USER_AGENT, "Accept": "image/*"},
            timeout=cfg.request_timeout, trust_env=False, follow_redirects=False,
        )

    async def get(self, url: str) -> bytes:
        parts = urlsplit(url)
        host = (parts.hostname or "").lower()
        if parts.scheme != "https" and host != self.cfg.api_host:
            raise BlockedConnectionError(f"media URL must be https: {url[:60]}")
        if not self.cfg.media_host_allowed(host):
            raise BlockedConnectionError(f"media host {host!r} not allowed (enable [media] load / hosts)")
        if GUARD.installed and not GUARD.is_host_allowed(host):
            GUARD.allow([host])  # media hosts are allowlisted on demand, per the rules above
        try:
            async with self._client.stream("GET", url) as resp:
                if resp.status_code != 200:
                    raise ApiError(resp.status_code, f"image download failed ({resp.status_code})")
                if not resp.headers.get("content-type", "image/").startswith(("image/", "application/octet")):
                    raise ApiError(415, "not an image")
                chunks, total = [], 0
                async for chunk in resp.aiter_bytes():
                    total += len(chunk)
                    if total > self.max_bytes:
                        raise ApiError(413, "image too large")
                    chunks.append(chunk)
                return b"".join(chunks)
        except httpx.HTTPError as exc:
            raise NetworkError(f"cannot download image: {exc.__class__.__name__}") from exc

    async def aclose(self) -> None:
        await self._client.aclose()
