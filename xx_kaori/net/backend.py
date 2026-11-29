"""Backends feed the UI. ``DiscordBackend`` talks to API_BASE_URL + gateway;
``DemoBackend`` is fully offline (no sockets at all) for trying the UI."""

from __future__ import annotations

import asyncio
import itertools
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import Any, Awaitable, Callable, Protocol

from ..config import Config
from ..models import DM_GUILD_ID, Channel, Guild, Message, User
from .gateway import GatewayClient
from .rest import RestClient


@dataclass
class Event:
    """Normalised event delivered to the UI.

    kind: "status" | "message_create" | "message_update" | "message_delete"
          | "guild_create" | "channel_create" | "channel_delete"
    """

    kind: str
    data: Any


EventSink = Callable[[Event], Awaitable[None]]


class Backend(Protocol):
    async def start(self, sink: EventSink) -> User: ...
    async def stop(self) -> None: ...
    async def guilds(self) -> list[Guild]: ...
    async def channels(self, guild_id: str) -> list[Channel]: ...
    async def messages(self, channel_id: str, limit: int) -> list[Message]: ...
    async def send(self, channel_id: str, content: str) -> Message: ...


class DiscordBackend:
    def __init__(self, cfg: Config) -> None:
        if not cfg.token:
            raise ValueError(
                "No token configured. Set DISCORD_TOKEN (env/.env) or [api].token in config.toml, "
                "or run with --demo."
            )
        self.cfg = cfg
        self.rest = RestClient(cfg)
        self.gateway: GatewayClient | None = None
        self._sink: EventSink | None = None

    async def start(self, sink: EventSink) -> User:
        self._sink = sink
        me = await self.rest.me()
        self.gateway = GatewayClient(self.cfg, self._on_dispatch, self._on_status)
        self.gateway.start()
        return me

    async def stop(self) -> None:
        if self.gateway is not None:
            await self.gateway.stop()
        await self.rest.aclose()

    async def _on_status(self, status: str) -> None:
        if self._sink:
            await self._sink(Event("status", status))

    async def _on_dispatch(self, event: str, data: dict[str, Any]) -> None:
        if self._sink is None:
            return
        if event == "MESSAGE_CREATE":
            await self._sink(Event("message_create", Message.from_json(data)))
        elif event == "MESSAGE_UPDATE" and "author" in data:
            await self._sink(Event("message_update", Message.from_json(data)))
        elif event == "MESSAGE_DELETE":
            await self._sink(Event("message_delete", (str(data["channel_id"]), str(data["id"]))))
        elif event == "GUILD_CREATE":
            guild = Guild.from_json(data)
            chans = [Channel.from_json(c, guild.id) for c in data.get("channels", [])]
            await self._sink(Event("guild_create", (guild, chans)))
        elif event in ("CHANNEL_CREATE", "CHANNEL_UPDATE"):
            await self._sink(Event("channel_create", Channel.from_json(data)))
        elif event == "CHANNEL_DELETE":
            await self._sink(Event("channel_delete", Channel.from_json(data)))

    async def guilds(self) -> list[Guild]:
        return await self.rest.guilds()

    async def channels(self, guild_id: str) -> list[Channel]:
        if guild_id == DM_GUILD_ID:
            try:
                return await self.rest.dm_channels()
            except Exception:
                return []  # bot tokens cannot list DMs
        return await self.rest.guild_channels(guild_id)

    async def messages(self, channel_id: str, limit: int) -> list[Message]:
        return await self.rest.messages(channel_id, limit)

    async def send(self, channel_id: str, content: str) -> Message:
        return await self.rest.send_message(channel_id, content)


class DemoBackend:
    """In-memory backend. Makes zero network calls."""

    offline = True

    def __init__(self, cfg: Config) -> None:
        self.cfg = cfg
        self._ids = itertools.count(1_000_000)
        self._sink: EventSink | None = None
        self.me = User(id="1", username="you", global_name="You")
        self._bot = User(id="2", username="echo", global_name="EchoBot", bot=True)
        self._alice = User(id="3", username="alice", global_name="Alice")
        self._guilds = [Guild("100", "Kaori lab"), Guild("200", "Retro Terminals")]
        self._channels: dict[str, list[Channel]] = {
            "100": [
                Channel("110", "general", 0, "100", 0),
                Channel("111", "themes", 0, "100", 1),
                Channel("119", "Voice", 4, "100", 2),
                Channel("112", "lounge", 2, "100", 0, parent_id="119"),
            ],
            "200": [
                Channel("210", "vt100", 0, "200", 0),
                Channel("211", "ansi-art", 0, "200", 1),
            ],
            DM_GUILD_ID: [Channel("900", "", 1, DM_GUILD_ID, 0, recipients=[self._alice])],
        }
        self._messages: dict[str, list[Message]] = {}
        seed = {
            "110": [
                (self._alice, "Welcome to XX Kaori demo mode — nothing here touches the network."),
                (self._bot, "Try /theme blue, /theme green, or press F2 to cycle themes."),
                (self._alice, "Ctrl+G / Ctrl+L move between servers and channels; Tab moves focus."),
                (self._alice, "Shortcodes render locally :fire: :skull: :cat: — try /sticker cat or F4"),
                (self._bot, "Press F1 for the hotkey cheat sheet. Type ping to get a mention in #themes."),
                (self._alice, "Ctrl+K on a message: bookmark it, add a local reaction :eyes:, quote it."),
            ],
            "111": [(self._bot, "Theme colours can be overridden in config.toml under [themes.<name>].")],
            "210": [(self._alice, "Green-on-black forever.")],
            "900": [(self._alice, "Hey! This is a direct message.")],
        }
        for cid, rows in seed.items():
            self._messages[cid] = [self._make(cid, author, text) for author, text in rows]

    def _make(self, channel_id: str, author: User, content: str, mentions: list[str] | None = None) -> Message:
        guild_id = next(
            (gid for gid, chans in self._channels.items() if any(c.id == channel_id for c in chans)),
            None,
        )
        return Message(
            id=str(next(self._ids)),
            channel_id=channel_id,
            author=author,
            content=content,
            timestamp=datetime.now(timezone.utc),
            mentions=mentions or [],
            guild_id=None if guild_id == DM_GUILD_ID else guild_id,
        )

    async def start(self, sink: EventSink) -> User:
        self._sink = sink
        await sink(Event("status", "demo (offline)"))
        return self.me

    async def stop(self) -> None:
        self._sink = None

    async def guilds(self) -> list[Guild]:
        return list(self._guilds)

    async def channels(self, guild_id: str) -> list[Channel]:
        return list(self._channels.get(guild_id, []))

    async def messages(self, channel_id: str, limit: int) -> list[Message]:
        return list(self._messages.get(channel_id, []))[-limit:]

    async def send(self, channel_id: str, content: str) -> Message:
        msg = self._make(channel_id, self.me, content)
        self._messages.setdefault(channel_id, []).append(msg)
        loop = asyncio.get_running_loop()
        loop.call_later(0.4, lambda: asyncio.ensure_future(self._echo(channel_id, content)))
        if "ping" in content.lower():
            target = "111" if channel_id != "111" else "110"
            loop.call_later(0.6, lambda: asyncio.ensure_future(self._mention(target)))
        return msg

    async def _mention(self, channel_id: str) -> None:
        msg = self._make(channel_id, self._alice, f"<@{self.me.id}> pong! you got pinged :tada:", [self.me.id])
        self._messages.setdefault(channel_id, []).append(msg)
        if self._sink:
            await self._sink(Event("message_create", msg))

    async def _echo(self, channel_id: str, content: str) -> None:
        reply = self._make(channel_id, self._bot, f"echo: {content}")
        self._messages.setdefault(channel_id, []).append(reply)
        if self._sink:
            await self._sink(Event("message_create", reply))
