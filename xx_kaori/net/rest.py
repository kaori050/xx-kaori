"""REST client. Every URL is built from Config.api_base_url."""

from __future__ import annotations

import asyncio
import logging
from typing import Any
from urllib.parse import urlsplit

import httpx

from .. import __version__
from ..config import Config
from ..models import Channel, Guild, Message, User
from ..privacy import GUARD, BlockedConnectionError

log = logging.getLogger(__name__)


class ApiError(RuntimeError):
    def __init__(self, status: int, message: str) -> None:
        super().__init__(f"HTTP {status}: {message}")
        self.status = status


class RestClient:
    MAX_RETRIES = 3

    def __init__(self, cfg: Config) -> None:
        self.cfg = cfg
        headers = {
            # Neutral UA: no OS, machine or user identifiers.
            "User-Agent": f"DiscordBot (xx-kaori, {__version__})",
            "Accept": "application/json",
        }
        if cfg.auth_header():
            headers["Authorization"] = cfg.auth_header()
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

    def url_for(self, path: str) -> str:
        return f"{self.cfg.api_base_url}/{path.lstrip('/')}"

    async def request(self, method: str, path: str, **kwargs: Any) -> Any:
        path = path.lstrip("/")
        if urlsplit(path).scheme:
            raise ValueError("absolute URLs are not allowed; paths are relative to API_BASE_URL")
        for attempt in range(self.MAX_RETRIES + 1):
            resp = await self._client.request(method, path, **kwargs)
            if resp.status_code == 429 and attempt < self.MAX_RETRIES:
                try:
                    retry = float(resp.json().get("retry_after", 1.0))
                except Exception:
                    retry = float(resp.headers.get("Retry-After", 1.0))
                log.warning("rate limited on %s %s, retrying in %.2fs", method, path, retry)
                await asyncio.sleep(min(retry, 30.0))
                continue
            if resp.status_code >= 400:
                try:
                    detail = resp.json().get("message", resp.text)
                except Exception:
                    detail = resp.text
                raise ApiError(resp.status_code, str(detail)[:300])
            if resp.status_code == 204 or not resp.content:
                return None
            return resp.json()
        raise ApiError(429, "rate limited")

    # --------------------------------------------------------------- endpoints
    async def me(self) -> User:
        return User.from_json(await self.request("GET", "users/@me"))

    async def guilds(self) -> list[Guild]:
        data = await self.request("GET", "users/@me/guilds")
        return [Guild.from_json(g) for g in data or []]

    async def guild_channels(self, guild_id: str) -> list[Channel]:
        data = await self.request("GET", f"guilds/{guild_id}/channels")
        return [Channel.from_json(c, guild_id) for c in data or []]

    async def dm_channels(self) -> list[Channel]:
        data = await self.request("GET", "users/@me/channels")
        return [Channel.from_json(c) for c in data or []]

    async def messages(self, channel_id: str, limit: int = 50, before: str | None = None) -> list[Message]:
        params: dict[str, Any] = {"limit": limit}
        if before:
            params["before"] = before
        data = await self.request("GET", f"channels/{channel_id}/messages", params=params)
        msgs = [Message.from_json(m) for m in data or []]
        msgs.sort(key=lambda m: int(m.id) if m.id.isdigit() else 0)
        return msgs

    async def send_message(self, channel_id: str, content: str) -> Message:
        data = await self.request(
            "POST",
            f"channels/{channel_id}/messages",
            json={"content": content, "allowed_mentions": {"parse": ["users"]}},
        )
        return Message.from_json(data)

    async def aclose(self) -> None:
        await self._client.aclose()
