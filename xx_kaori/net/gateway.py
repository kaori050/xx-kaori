"""Gateway (websocket) client for a user account: identify, heartbeat, resume,
dispatch, presence updates and lazy member-list subscriptions.

Connects only to the gateway announced by API_BASE_URL (or an explicit
DISCORD_GATEWAY_URL). ``resume_gateway_url`` sent by the server is ignored
on purpose: its host is not on the allowlist.
"""

from __future__ import annotations

import asyncio
import json
import logging
import random
import platform
from typing import Any, Awaitable, Callable
from urllib.parse import urlsplit

from websockets.asyncio.client import ClientConnection, connect
from websockets.exceptions import ConnectionClosed

from .. import __version__
from ..config import Config
from ..privacy import GUARD, BlockedConnectionError

log = logging.getLogger(__name__)

# Opcodes
DISPATCH, HEARTBEAT, IDENTIFY, PRESENCE_UPDATE, VOICE_STATE_UPDATE, RESUME = 0, 1, 2, 3, 4, 6
RECONNECT, INVALID_SESSION, HELLO, HEARTBEAT_ACK = 7, 9, 10, 11
LAZY_GUILD_REQUEST = 14  # user-account member sidebar subscription

AUTH_FAILED = 4004
# Close codes after which reconnecting is pointless.
FATAL_CLOSE_CODES = {AUTH_FAILED, 4010, 4011, 4012, 4013, 4014}

DispatchHandler = Callable[[str, dict[str, Any]], Awaitable[None]]
StatusHandler = Callable[[str], Awaitable[None]]


class FatalGatewayError(RuntimeError):
    def __init__(self, code: int | None, reason: str) -> None:
        super().__init__(f"code {code}: {reason}")
        self.code = code


class GatewayClient:
    def __init__(self, cfg: Config, token: str, on_dispatch: DispatchHandler, on_status: StatusHandler) -> None:
        self.cfg = cfg
        self.token = token
        self.on_dispatch = on_dispatch
        self.on_status = on_status
        self.status = "online"
        self._ws: ClientConnection | None = None
        self._seq: int | None = None
        self._session_id: str | None = None
        self._ack_received = True
        self._stopped = False
        self._task: asyncio.Task[None] | None = None
        self.fatal: FatalGatewayError | None = None

    # ------------------------------------------------------------- lifecycle
    def start(self) -> None:
        self._task = asyncio.create_task(self._run_forever(), name="gateway")

    async def stop(self) -> None:
        self._stopped = True
        if self._ws is not None:
            try:
                await self._ws.close()
            except Exception:
                pass
        if self._task is not None:
            self._task.cancel()
            try:
                await self._task
            except (asyncio.CancelledError, Exception):
                pass

    @property
    def connected(self) -> bool:
        return self._ws is not None

    async def _run_forever(self) -> None:
        backoff = 1.0
        while not self._stopped:
            try:
                await self._connect_once()
                backoff = 1.0
            except BlockedConnectionError as exc:
                await self.on_status(f"blocked: {exc}")
                return
            except FatalGatewayError as exc:
                self.fatal = exc
                await self.on_status("auth failed" if exc.code == AUTH_FAILED else f"gateway closed: {exc}")
                return
            except asyncio.CancelledError:
                raise
            except (OSError, ConnectionClosed, asyncio.TimeoutError) as exc:
                log.warning("gateway connection lost: %r", exc)
            except Exception as exc:  # handshake rejected, bad frames, etc. — retry, never die silently
                log.warning("gateway error: %r", exc)
                await self.on_status(f"gateway error: {type(exc).__name__}")
            if self._stopped:
                return
            await self.on_status(f"reconnecting in {backoff:.0f}s")
            await asyncio.sleep(backoff)
            backoff = min(backoff * 2, 60.0)

    async def _connect_once(self) -> None:
        url = self.cfg.effective_gateway_url
        host = (urlsplit(url).hostname or "").lower()
        if not host:
            raise BlockedConnectionError("no gateway URL (API_BASE_URL/gateway was not queried)")
        if GUARD.installed and not GUARD.is_host_allowed(host):
            raise BlockedConnectionError(f"gateway host {host!r} not allowed")
        await self.on_status("connecting")
        async with connect(
            url,
            max_size=None,              # READY for a user account can be several MB
            proxy=None,                 # never route through env-configured proxies
            ping_interval=None,         # Discord uses its own heartbeat
            user_agent_header=f"xx-kaori/{__version__}",
            compression=None,
            open_timeout=20,
        ) as ws:
            self._ws = ws
            heartbeat: asyncio.Task[None] | None = None
            try:
                async for raw in ws:
                    try:
                        payload = json.loads(raw)
                    except ValueError:
                        log.warning("ignoring non-JSON gateway frame")
                        continue
                    if not isinstance(payload, dict):
                        continue
                    op = payload.get("op")
                    data = payload.get("d")
                    if payload.get("s") is not None:
                        self._seq = payload["s"]

                    if op == HELLO:
                        interval = float((data or {}).get("heartbeat_interval", 41250)) / 1000.0
                        heartbeat = asyncio.create_task(self._heartbeat(ws, interval))
                        await (self._resume(ws) if self._session_id else self._identify(ws))
                    elif op == HEARTBEAT_ACK:
                        self._ack_received = True
                    elif op == HEARTBEAT:
                        await self._send(ws, HEARTBEAT, self._seq)
                    elif op == RECONNECT:
                        await ws.close(4000, "reconnect requested")
                    elif op == INVALID_SESSION:
                        if not data:
                            self._session_id, self._seq = None, None
                        await asyncio.sleep(random.uniform(1, 5))
                        await (self._resume(ws) if self._session_id else self._identify(ws))
                    elif op == DISPATCH:
                        event = payload.get("t") or ""
                        if event == "READY":
                            self._session_id = (data or {}).get("session_id")
                            await self.on_status("online")
                        elif event == "RESUMED":
                            await self.on_status("online")
                        try:
                            await self.on_dispatch(event, data if isinstance(data, dict) else {})
                        except Exception:  # one bad event must not drop the connection
                            log.exception("dispatch handler failed for %s", event)
            finally:
                if heartbeat is not None:
                    heartbeat.cancel()
                self._ws = None
            code = ws.close_code
            if code in FATAL_CLOSE_CODES:
                raise FatalGatewayError(code, ws.close_reason or "fatal")

    # -------------------------------------------------------------- protocol
    async def _send(self, ws: ClientConnection, op: int, data: Any) -> None:
        await ws.send(json.dumps({"op": op, "d": data}))

    def _presence(self) -> dict[str, Any]:
        return {"status": self.status, "since": 0, "activities": [], "afk": False}

    async def _identify(self, ws: ClientConnection) -> None:
        await self._send(ws, IDENTIFY, {
            "token": self.token,
            # Honest, minimal properties: this is XX Kaori, not the official client.
            "properties": {"os": platform.system() or "unknown", "browser": "xx-kaori", "device": "xx-kaori"},
            "presence": self._presence(),
            "compress": False,
        })

    async def _resume(self, ws: ClientConnection) -> None:
        await self._send(ws, RESUME, {"token": self.token, "session_id": self._session_id, "seq": self._seq})

    async def _heartbeat(self, ws: ClientConnection, interval: float) -> None:
        self._ack_received = True
        await asyncio.sleep(interval * random.random())
        while True:
            if not self._ack_received:
                log.warning("heartbeat not acknowledged, reconnecting")
                await ws.close(4000, "zombie connection")
                return
            self._ack_received = False
            await self._send(ws, HEARTBEAT, self._seq)
            await asyncio.sleep(interval)

    # -------------------------------------------------------------- commands
    async def set_presence(self, status: str) -> bool:
        self.status = status
        if self._ws is None:
            return False  # applied on next identify
        await self._send(self._ws, PRESENCE_UPDATE, self._presence())
        return True

    async def voice_state(self, guild_id: str | None, channel_id: str | None,
                          self_mute: bool, self_deaf: bool) -> bool:
        """Join (channel_id) / leave (None) a voice channel, or update mute/deafen flags."""
        if self._ws is None:
            return False
        await self._send(self._ws, VOICE_STATE_UPDATE, {
            "guild_id": guild_id, "channel_id": channel_id,
            "self_mute": self_mute, "self_deaf": self_deaf, "self_video": False,
        })
        return True

    async def subscribe_members(self, guild_id: str, channel_id: str, upto: int = 99) -> bool:
        """Ask for the member sidebar of ``channel_id`` (GUILD_MEMBER_LIST_UPDATE comes back)."""
        if self._ws is None:
            return False
        await self._send(self._ws, LAZY_GUILD_REQUEST, {
            "guild_id": guild_id,
            "typing": True,
            "activities": True,
            "threads": False,
            "channels": {channel_id: [[0, upto]]},
        })
        return True
