"""Gateway (websocket) client: identify, heartbeat, resume, dispatch.

Connects only to Config.gateway_url.  ``resume_gateway_url`` sent by the
server is ignored on purpose, because its host is not on the allowlist.
"""

from __future__ import annotations

import asyncio
import json
import logging
import random
from typing import Any, Awaitable, Callable
from urllib.parse import urlsplit

from websockets.asyncio.client import ClientConnection, connect
from websockets.exceptions import ConnectionClosed

from ..config import Config
from ..privacy import GUARD, BlockedConnectionError

log = logging.getLogger(__name__)

# Opcodes
DISPATCH, HEARTBEAT, IDENTIFY, RESUME = 0, 1, 2, 6
RECONNECT, INVALID_SESSION, HELLO, HEARTBEAT_ACK = 7, 9, 10, 11

# Close codes after which reconnecting is pointless.
FATAL_CLOSE_CODES = {4004, 4010, 4011, 4012, 4013, 4014}

DispatchHandler = Callable[[str, dict[str, Any]], Awaitable[None]]
StatusHandler = Callable[[str], Awaitable[None]]


class GatewayClient:
    def __init__(self, cfg: Config, on_dispatch: DispatchHandler, on_status: StatusHandler) -> None:
        self.cfg = cfg
        self.on_dispatch = on_dispatch
        self.on_status = on_status
        self._ws: ClientConnection | None = None
        self._seq: int | None = None
        self._session_id: str | None = None
        self._ack_received = True
        self._stopped = False
        self._task: asyncio.Task[None] | None = None

    # ------------------------------------------------------------- lifecycle
    def start(self) -> None:
        self._task = asyncio.create_task(self._run_forever(), name="gateway")

    async def stop(self) -> None:
        self._stopped = True
        if self._ws is not None:
            await self._ws.close()
        if self._task is not None:
            self._task.cancel()
            try:
                await self._task
            except (asyncio.CancelledError, Exception):
                pass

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
                await self.on_status(f"gateway closed: {exc}")
                return
            except asyncio.CancelledError:
                raise
            except (OSError, ConnectionClosed, asyncio.TimeoutError) as exc:
                log.warning("gateway connection lost: %r", exc)
            except Exception as exc:  # handshake rejected, bad JSON, etc. — retry, never die silently
                log.warning("gateway error: %r", exc)
                await self.on_status(f"gateway error: {type(exc).__name__}")
            if self._stopped:
                return
            await self.on_status(f"reconnecting in {backoff:.0f}s")
            await asyncio.sleep(backoff)
            backoff = min(backoff * 2, 60.0)

    async def _connect_once(self) -> None:
        host = (urlsplit(self.cfg.gateway_url).hostname or "").lower()
        if host != self.cfg.gateway_host or (GUARD.installed and not GUARD.is_host_allowed(host)):
            raise BlockedConnectionError(f"gateway host {host!r} not allowed")
        await self.on_status("connecting")
        async with connect(
            self.cfg.gateway_url,
            max_size=None,
            proxy=None,                 # never route through env-configured proxies
            ping_interval=None,         # Discord uses its own heartbeat
            user_agent_header="xx-kaori",
            compression=None,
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
                        interval = data["heartbeat_interval"] / 1000.0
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
                            self._session_id = data.get("session_id")
                            await self.on_status("online")
                        elif event == "RESUMED":
                            await self.on_status("online")
                        try:
                            await self.on_dispatch(event, data or {})
                        except Exception:  # one bad event must not drop the connection
                            log.exception("dispatch handler failed for %s", event)
            finally:
                if heartbeat is not None:
                    heartbeat.cancel()
                self._ws = None
            code = ws.close_code
            if code in FATAL_CLOSE_CODES:
                raise FatalGatewayError(f"code {code}: {ws.close_reason or 'fatal'}")

    # -------------------------------------------------------------- protocol
    async def _send(self, ws: ClientConnection, op: int, data: Any) -> None:
        await ws.send(json.dumps({"op": op, "d": data}))

    async def _identify(self, ws: ClientConnection) -> None:
        await self._send(
            ws,
            IDENTIFY,
            {
                "token": self.cfg.token,  # gateway takes the bare token, no scheme prefix
                "intents": self.cfg.intents,
                # Minimal, non-identifying connection properties.
                "properties": {"os": "unknown", "browser": "xx-kaori", "device": "xx-kaori"},
            },
        )

    async def _resume(self, ws: ClientConnection) -> None:
        await self._send(
            ws,
            RESUME,
            {"token": self.cfg.token, "session_id": self._session_id, "seq": self._seq},
        )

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


class FatalGatewayError(RuntimeError):
    pass
