"""Backends feed the UI.

``DiscordBackend`` is a user-account client: REST under API_BASE_URL plus the
gateway that API_BASE_URL announces. ``DemoBackend`` is fully offline (no
sockets) with fake servers, DMs, members, typing and history paging.

Events delivered to the UI (``Event.kind`` → ``data``):
    status            str
    message_create    Message
    message_update    Message
    message_delete    (channel_id, message_id)
    reaction          (channel_id, message_id, emoji, delta, by_me)
    typing            (channel_id, user_id, display_name)
    presence          (user_id, status)
    members           (guild_id, channel_id, list[Member])
    read              channel_id            (read on another device)
    voice_state       VoiceState
    guild_create      (Guild, list[Channel])
    guild_delete      guild_id
    channel_create    Channel   (also used for updates)
    channel_delete    Channel
    auth_failed       str       (token revoked / logged out elsewhere)
"""

from __future__ import annotations

import asyncio
import itertools
import logging
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from typing import Any, Awaitable, Callable, Protocol

from ..config import Config
from pathlib import Path

from ..models import (
    DM_GUILD_ID, Attachment, Channel, Guild, Media, Member, Message, Profile, Reaction, ReplyRef, User,
    VoiceState, snowflake_int, sort_channels,
)
from ..permissions import visible_channels
from ..privacy import GUARD
from .gateway import GatewayClient
from .rest import ApiError, CaptchaHandler, GifResult, MediaClient, RestClient

log = logging.getLogger(__name__)


@dataclass
class Event:
    kind: str
    data: Any


EventSink = Callable[[Event], Awaitable[None]]


class AuthError(ApiError):
    """The token was rejected (401) — the UI goes back to the login screen."""


class Backend(Protocol):
    offline: bool

    async def start(self, sink: EventSink) -> Profile: ...
    async def stop(self) -> None: ...
    async def guilds(self) -> list[Guild]: ...
    async def channels(self, guild_id: str) -> list[Channel]: ...
    async def messages(self, channel_id: str, limit: int, before: str | None = None) -> list[Message]: ...
    async def send(self, channel_id: str, content: str, reply_to: str | None = None,
                   files: list[Path] | None = None) -> Message: ...
    async def edit(self, channel_id: str, message_id: str, content: str) -> Message: ...
    async def delete(self, channel_id: str, message_id: str) -> None: ...
    async def typing(self, channel_id: str) -> None: ...
    async def react(self, channel_id: str, message_id: str, emoji: str, add: bool = True) -> None: ...
    async def ack(self, channel_id: str, message_id: str) -> None: ...
    async def set_presence(self, status: str) -> None: ...
    async def members(self, guild_id: str, channel_id: str) -> list[Member]: ...
    def is_unread(self, channel: Channel) -> bool: ...
    def presence(self, user_id: str) -> str: ...
    async def fetch_media(self, url: str) -> bytes: ...
    async def search_gifs(self, query: str) -> list[GifResult]: ...
    def voice_states(self) -> list[VoiceState]: ...
    async def voice_join(self, guild_id: str, channel_id: str, mute: bool, deaf: bool) -> None: ...
    async def voice_leave(self, guild_id: str) -> None: ...
    async def voice_flags(self, guild_id: str, channel_id: str, mute: bool, deaf: bool) -> None: ...


class DiscordBackend:
    offline = False
    READY_TIMEOUT = 30.0

    def __init__(self, cfg: Config, token: str, captcha_handler: CaptchaHandler | None = None) -> None:
        if not token:
            raise ValueError("no account token — log in first")
        self.cfg = cfg
        self.token = token
        self.rest = RestClient(cfg, token, captcha_handler)
        self.media = MediaClient(cfg)
        self._voice: dict[str, VoiceState] = {}
        self.gateway: GatewayClient | None = None
        self.profile: Profile | None = None
        self._sink: EventSink | None = None
        self._ready = asyncio.Event()
        self._guilds: dict[str, Guild] = {}
        self._guild_order: list[str] = []
        self._channels: dict[str, list[Channel]] = {}
        self._dms: list[Channel] = []
        self._presence: dict[str, str] = {}
        self._read_state: dict[str, str] = {}
        self._users: dict[str, User] = {}
        self._member_cache: dict[str, dict[str, Member]] = {}  # guild -> user -> member
        self._lists: dict[tuple[str, str], list[dict[str, Any]]] = {}  # (guild, list id) -> items
        self._subscribed: dict[str, str] = {}  # guild -> channel whose sidebar we asked for

    # ------------------------------------------------------------- lifecycle
    async def start(self, sink: EventSink) -> Profile:
        self._sink = sink
        try:
            self.profile = await self.rest.me()
        except ApiError as exc:
            if exc.status == 401:
                raise AuthError(401, "token rejected (logged out, changed password or revoked)") from exc
            raise
        self._users[self.profile.user.id] = self.profile.user
        if self.cfg.gateway_auto:
            self.cfg.discovered_gateway_url = await self.rest.gateway_url()
            if GUARD.installed:
                GUARD.allow([self.cfg.gateway_host])
        self.gateway = GatewayClient(self.cfg, self.token, self._on_dispatch, self._on_status)
        self.gateway.start()
        try:
            await asyncio.wait_for(self._ready.wait(), self.READY_TIMEOUT)
        except asyncio.TimeoutError:
            if self.gateway.fatal is not None and self.gateway.fatal.code == 4004:
                raise AuthError(401, "gateway rejected the token")
            log.warning("no READY within %ss, falling back to REST", self.READY_TIMEOUT)
            await self._emit("status", "degraded (REST only)")
        return self.profile

    async def stop(self) -> None:
        self._sink = None
        if self.gateway is not None:
            await self.gateway.stop()
        await self.rest.aclose()
        await self.media.aclose()

    async def _emit(self, kind: str, data: Any) -> None:
        if self._sink is not None:
            await self._sink(Event(kind, data))

    async def _on_status(self, status: str) -> None:
        if status == "auth failed":
            await self._emit("auth_failed", "the gateway rejected the token")
        await self._emit("status", status)

    # ------------------------------------------------------------- READY
    def _load_ready(self, d: dict[str, Any]) -> None:
        me = self.profile.user.id if self.profile else ""
        for u in d.get("users") or []:
            if isinstance(u, dict):
                user = User.from_json(u)
                self._users[user.id] = user
        for rel in d.get("relationships") or []:
            if isinstance(rel, dict) and isinstance(rel.get("user"), dict):
                user = User.from_json(rel["user"])
                self._users[user.id] = user
        merged_members = d.get("merged_members") or []
        for idx, g in enumerate(d.get("guilds") or []):
            if not isinstance(g, dict) or g.get("unavailable"):
                continue
            guild = Guild.from_json(g)
            mine = None
            if idx < len(merged_members) and isinstance(merged_members[idx], list):
                mine = next((m for m in merged_members[idx] if str(m.get("user_id")) == me), None)
            if mine is None:
                mine = next((m for m in g.get("members") or []
                             if isinstance(m, dict) and str((m.get("user") or {}).get("id")) == me), None)
            guild.my_roles = [str(r) for r in mine.get("roles", [])] if isinstance(mine, dict) else None
            self._guilds[guild.id] = guild
            if guild.id not in self._guild_order:
                self._guild_order.append(guild.id)
            self._channels[guild.id] = [Channel.from_json(c, guild.id)
                                        for c in (g.get("channels") or []) + (g.get("threads") or [])
                                        if isinstance(c, dict)]
            for vs in g.get("voice_states") or []:
                if isinstance(vs, dict):
                    state = VoiceState.from_json(vs, guild.id)
                    if not state.name and state.user_id in self._users:
                        state.name = self._users[state.user_id].display
                    if state.channel_id:
                        self._voice[state.user_id] = state
            for p in g.get("presences") or []:
                self._store_presence(p)
            for m in g.get("members") or []:
                self._cache_member(guild.id, m)
        self._dms = [Channel.from_json(c) for c in d.get("private_channels") or [] if isinstance(c, dict)]
        for c in self._dms:
            for i, rid in enumerate(c.recipients):
                if rid.username == "unknown" and rid.id in self._users:
                    c.recipients[i] = self._users[rid.id]
        for c in d.get("private_channels") or []:  # capability-deduped payloads use recipient_ids
            if isinstance(c, dict) and c.get("recipient_ids") and not c.get("recipients"):
                ch = next((x for x in self._dms if x.id == str(c.get("id"))), None)
                if ch is not None:
                    ch.recipients = [self._users.get(str(i), User(str(i), str(i))) for i in c["recipient_ids"]]
        merged = d.get("merged_presences") or {}
        for p in (merged.get("friends") or []) + [x for grp in merged.get("guilds") or [] for x in grp or []]:
            self._store_presence(p)
        for p in d.get("presences") or []:
            self._store_presence(p)
        rs = d.get("read_state")
        entries = rs.get("entries", []) if isinstance(rs, dict) else rs or []
        for e in entries:
            if isinstance(e, dict) and e.get("id") and e.get("last_message_id"):
                self._read_state[str(e["id"])] = str(e["last_message_id"])

    def _store_presence(self, p: Any) -> None:
        if not isinstance(p, dict):
            return
        uid = str(p.get("user_id") or (p.get("user") or {}).get("id") or "")
        if uid:
            self._presence[uid] = str(p.get("status") or "offline")

    def _cache_member(self, guild_id: str, m: Any) -> Member | None:
        if not isinstance(m, dict) or not isinstance(m.get("user"), dict):
            return None
        user = User.from_json(m["user"])
        self._users[user.id] = user
        status = (m.get("presence") or {}).get("status") or self._presence.get(user.id, "offline")
        member = Member(user, status, m.get("nick") or None, [str(r) for r in m.get("roles") or []])
        self._member_cache.setdefault(guild_id, {})[user.id] = member
        return member

    # ------------------------------------------------------------- dispatch
    async def _on_dispatch(self, event: str, data: dict[str, Any]) -> None:
        if event == "READY":
            self._load_ready(data)
            self._ready.set()
        elif event in ("MESSAGE_CREATE", "MESSAGE_UPDATE"):
            if event == "MESSAGE_UPDATE" and "author" not in data:
                return  # embed-only partial update
            msg = Message.from_json(data)
            for chans in [self._dms, *self._channels.values()]:
                for c in chans:
                    if c.id == msg.channel_id and event == "MESSAGE_CREATE":
                        c.last_message_id = msg.id
            if isinstance(data.get("member"), dict) and msg.guild_id:
                self._cache_member(msg.guild_id, {**data["member"], "user": data.get("author")})
            if self.profile and msg.author.id == self.profile.user.id:
                self._read_state[msg.channel_id] = msg.id
            await self._emit("message_create" if event == "MESSAGE_CREATE" else "message_update", msg)
        elif event == "MESSAGE_DELETE":
            await self._emit("message_delete", (str(data.get("channel_id")), str(data.get("id"))))
        elif event in ("MESSAGE_REACTION_ADD", "MESSAGE_REACTION_REMOVE"):
            e = data.get("emoji") or {}
            emoji = e.get("name") if not e.get("id") else f":{e.get('name')}:"
            by_me = bool(self.profile and str(data.get("user_id")) == self.profile.user.id)
            await self._emit("reaction", (str(data.get("channel_id")), str(data.get("message_id")), emoji or "?",
                                          1 if event.endswith("ADD") else -1, by_me))
        elif event == "TYPING_START":
            uid = str(data.get("user_id") or "")
            if self.profile and uid == self.profile.user.id:
                return
            member = data.get("member") or {}
            user = User.from_json(member["user"]) if isinstance(member.get("user"), dict) else self._users.get(uid)
            name = member.get("nick") or (user.display if user else uid)
            await self._emit("typing", (str(data.get("channel_id")), uid, name))
        elif event == "PRESENCE_UPDATE":
            self._store_presence(data)
            uid = str((data.get("user") or {}).get("id") or "")
            if uid:
                await self._emit("presence", (uid, self._presence.get(uid, "offline")))
        elif event == "GUILD_MEMBER_LIST_UPDATE":
            await self._apply_member_list(data)
        elif event == "MESSAGE_ACK":
            cid = str(data.get("channel_id") or "")
            if cid:
                self._read_state[cid] = str(data.get("message_id") or "")
                await self._emit("read", cid)
        elif event == "GUILD_CREATE":
            self._load_ready({"guilds": [data]})
            guild = self._guilds.get(str(data.get("id")))
            if guild is not None:
                await self._emit("guild_create", (guild, await self.channels(guild.id)))
        elif event == "GUILD_DELETE":
            gid = str(data.get("id"))
            self._guilds.pop(gid, None)
            self._channels.pop(gid, None)
            if gid in self._guild_order:
                self._guild_order.remove(gid)
            await self._emit("guild_delete", gid)
        elif event == "VOICE_STATE_UPDATE":
            state = VoiceState.from_json(data)
            if not state.name:
                user = self._users.get(state.user_id)
                state.name = user.display if user else state.user_id
            if state.channel_id:
                self._voice[state.user_id] = state
            else:
                self._voice.pop(state.user_id, None)
            await self._emit("voice_state", state)
        elif event == "VOICE_SERVER_UPDATE":
            log.info("voice server assigned (audio transport not implemented — monitoring mode)")
        elif event == "THREAD_LIST_SYNC":
            gid = str(data.get("guild_id") or "")
            for t in data.get("threads") or []:
                if isinstance(t, dict):
                    await self._on_dispatch("THREAD_CREATE", {**t, "guild_id": gid})
        elif event in ("CHANNEL_CREATE", "CHANNEL_UPDATE", "CHANNEL_DELETE",
                       "THREAD_CREATE", "THREAD_UPDATE", "THREAD_DELETE"):
            event = event.replace("THREAD_", "CHANNEL_")
            chan = Channel.from_json(data)
            bucket = self._dms if chan.is_dm else self._channels.setdefault(chan.guild_id, [])
            bucket[:] = [c for c in bucket if c.id != chan.id]
            if event != "CHANNEL_DELETE":
                bucket.append(chan)
            await self._emit("channel_delete" if event == "CHANNEL_DELETE" else "channel_create", chan)

    async def _apply_member_list(self, d: dict[str, Any]) -> None:
        gid = str(d.get("guild_id") or "")
        key = (gid, str(d.get("id") or ""))
        items = self._lists.setdefault(key, [])
        for op in d.get("ops") or []:
            kind = op.get("op")
            if kind == "SYNC":
                start = (op.get("range") or [0, 0])[0]
                new = op.get("items") or []
                if start == 0:
                    items[:] = new
                else:
                    items[start:start + len(new)] = new
            elif kind == "INSERT" and isinstance(op.get("index"), int):
                items.insert(op["index"], op.get("item") or {})
            elif kind == "UPDATE" and isinstance(op.get("index"), int) and op["index"] < len(items):
                items[op["index"]] = op.get("item") or {}
            elif kind == "DELETE" and isinstance(op.get("index"), int) and op["index"] < len(items):
                del items[op["index"]]
            elif kind == "INVALIDATE":
                lo, hi = (op.get("range") or [0, -1])[:2]
                del items[lo:hi + 1]
        members = self._members_from_items(gid, items)
        await self._emit("members", (gid, self._subscribed.get(gid, ""), members))

    def _members_from_items(self, gid: str, items: list[dict[str, Any]]) -> list[Member]:
        guild = self._guilds.get(gid)
        out: list[Member] = []
        group = ""
        for it in items:
            if "group" in it:
                gid_ = str((it["group"] or {}).get("id") or "")
                role = guild.roles.get(gid_) if guild else None
                group = role.name if role else gid_.capitalize()
            elif isinstance(it.get("member"), dict):
                m = it["member"]
                if isinstance(m.get("presence"), dict):
                    self._store_presence({"user": m.get("user"), "status": m["presence"].get("status")})
                member = self._cache_member(gid, m)
                if member is not None:
                    member.group = group
                    out.append(member)
        return out

    # ------------------------------------------------------------- queries
    async def guilds(self) -> list[Guild]:
        if not self._guilds:  # no READY (degraded) -> REST
            data = await self.rest.request("GET", "users/@me/guilds")
            for g in data or []:
                if isinstance(g, dict):
                    guild = Guild.from_json(g)
                    self._guilds[guild.id] = guild
                    self._guild_order.append(guild.id)
        return [self._guilds[g] for g in self._guild_order if g in self._guilds]

    async def channels(self, guild_id: str) -> list[Channel]:
        me = self.profile.user.id if self.profile else ""
        if guild_id == DM_GUILD_ID:
            if not self._dms and not self._ready.is_set():
                self._dms = await self.rest.dm_channels()
            return sort_channels(list(self._dms))
        if guild_id not in self._channels:
            self._channels[guild_id] = await self.rest.guild_channels(guild_id)
        return visible_channels(self._guilds.get(guild_id), me, sort_channels(self._channels[guild_id]))

    async def messages(self, channel_id: str, limit: int, before: str | None = None) -> list[Message]:
        return await self.rest.messages(channel_id, limit, before)

    async def send(self, channel_id: str, content: str, reply_to: str | None = None,
                   files: list[Path] | None = None) -> Message:
        return await self.rest.send_message(channel_id, content, reply_to, files)

    async def fetch_media(self, url: str) -> bytes:
        return await self.media.get(url)

    async def search_gifs(self, query: str) -> list[GifResult]:
        return await (self.rest.search_gifs(query) if query.strip() else self.rest.trending_gifs())

    def voice_states(self) -> list[VoiceState]:
        return list(self._voice.values())

    async def voice_join(self, guild_id: str, channel_id: str, mute: bool, deaf: bool) -> None:
        if self.gateway is None or not await self.gateway.voice_state(guild_id, channel_id, mute, deaf):
            raise ApiError(0, "not connected to the gateway")

    async def voice_leave(self, guild_id: str) -> None:
        if self.gateway is not None:
            await self.gateway.voice_state(guild_id, None, False, False)

    async def voice_flags(self, guild_id: str, channel_id: str, mute: bool, deaf: bool) -> None:
        await self.voice_join(guild_id, channel_id, mute, deaf)

    async def edit(self, channel_id: str, message_id: str, content: str) -> Message:
        return await self.rest.edit_message(channel_id, message_id, content)

    async def delete(self, channel_id: str, message_id: str) -> None:
        await self.rest.delete_message(channel_id, message_id)

    async def typing(self, channel_id: str) -> None:
        await self.rest.typing(channel_id)

    async def react(self, channel_id: str, message_id: str, emoji: str, add: bool = True) -> None:
        if add:
            await self.rest.add_reaction(channel_id, message_id, emoji)
        else:
            await self.rest.remove_reaction(channel_id, message_id, emoji)

    async def ack(self, channel_id: str, message_id: str) -> None:
        self._read_state[channel_id] = message_id
        try:
            await self.rest.ack(channel_id, message_id)
        except ApiError as exc:  # read markers are best-effort
            log.info("ack failed: %s", exc)

    async def set_presence(self, status: str) -> None:
        if self.gateway is not None:
            await self.gateway.set_presence(status)
        if self.profile:
            self._presence[self.profile.user.id] = status

    async def members(self, guild_id: str, channel_id: str) -> list[Member]:
        me = self.profile.user if self.profile else None
        if guild_id == DM_GUILD_ID:
            chan = next((c for c in self._dms if c.id == channel_id), None)
            users = list(chan.recipients if chan else []) + ([me] if me else [])
            return [Member(u, self.presence(u.id), group="Direct message") for u in users]
        if self.gateway is not None and channel_id:
            self._subscribed[guild_id] = channel_id
            try:
                await self.gateway.subscribe_members(guild_id, channel_id)
            except Exception as exc:
                log.info("member subscription failed: %s", exc)
        cached = list(self._member_cache.get(guild_id, {}).values())
        for m in cached:
            m.status = self.presence(m.user.id)
        return cached

    def is_unread(self, channel: Channel) -> bool:
        if not channel.is_text or not channel.last_message_id:
            return False
        read = self._read_state.get(channel.id)
        return snowflake_int(channel.last_message_id) > snowflake_int(read)

    def presence(self, user_id: str) -> str:
        if self.profile and user_id == self.profile.user.id and self.gateway is not None:
            return self.gateway.status if self.gateway.status != "invisible" else "offline"
        return self._presence.get(user_id, "offline")


# =============================================================================
class DemoBackend:
    """In-memory account with fake servers, DMs and people. Makes zero network calls."""

    offline = True

    def __init__(self, cfg: Config) -> None:
        self.cfg = cfg
        self._ids = itertools.count(1_000_000)
        self._sink: EventSink | None = None
        self.me = User(id="1", username="you", global_name="You")
        self._bot = User(id="2", username="echo", global_name="EchoBot", bot=True)
        self._alice = User(id="3", username="alice", global_name="Alice")
        self._bob = User(id="4", username="bob", global_name="Bob")
        self._carol = User(id="5", username="carol", global_name="Carol")
        self._presence = {"1": "online", "2": "online", "3": "idle", "4": "dnd", "5": "online"}
        self._guilds = [Guild("100", "Kaori lab"), Guild("200", "Retro Terminals")]
        self._channels: dict[str, list[Channel]] = {
            "100": [
                Channel("110", "general", 0, "100", 0),
                Channel("113", "release-notes", 11, "100", 0, parent_id="110"),
                Channel("111", "themes", 0, "100", 1),
                Channel("119", "Voice", 4, "100", 2),
                Channel("112", "lounge", 2, "100", 0, parent_id="119"),
                Channel("114", "gaming", 2, "100", 1, parent_id="119"),
            ],
            "200": [
                Channel("210", "vt100", 0, "200", 0),
                Channel("211", "ansi-art", 0, "200", 1),
            ],
            DM_GUILD_ID: [
                Channel("900", "", 1, DM_GUILD_ID, 0, recipients=[self._alice], last_message_id="999001"),
                Channel("901", "", 1, DM_GUILD_ID, 0, recipients=[self._bob], last_message_id="999000"),
                Channel("902", "terminal gang", 3, DM_GUILD_ID, 0, recipients=[self._alice, self._bob, self._carol],
                        last_message_id="998000"),
            ],
        }
        self._voice: dict[str, VoiceState] = {
            "4": VoiceState("4", "112", "100", self_mute=True, name="Bob"),
            "5": VoiceState("5", "112", "100", self_deaf=True, name="Carol"),
            "3": VoiceState("3", "114", "100", streaming=True, name="Alice"),
        }
        self._uploads: dict[str, Path] = {}
        self._read: dict[str, str] = {}
        self._messages: dict[str, list[Message]] = {}
        now = datetime.now(timezone.utc)
        history = [self._make("110", [self._alice, self._bob][i % 2], f"older message #{i + 1}",
                              ts=now - timedelta(minutes=200 - i)) for i in range(80)]
        self._messages["110"] = history
        seed = {
            "110": [
                (self._alice, "Welcome to XX Kaori demo mode — nothing here touches the network."),
                (self._bot, "Try /theme blue, /theme green, or press F2 to cycle themes."),
                (self._alice, "Ctrl+G / Ctrl+L move between servers and channels; Tab moves focus."),
                (self._alice, "Shortcodes render locally :fire: :skull: :cat: — try /sticker cat or F4"),
                (self._bot, "Press F1 for the hotkey cheat sheet. Type ping to get a mention in #themes."),
                (self._alice, "Ctrl+K on a message: reply, edit/delete yours, react, bookmark, quote."),
            ],
            "111": [(self._bot, "Theme colours can be overridden in config.toml under [themes.<name>].")],
            "210": [(self._alice, "Green-on-black forever.")],
            "900": [(self._alice, "Hey! This is a direct message.")],
            "901": [(self._bob, "brb, compiling the kernel")],
            "902": [(self._carol, "group DM: three terminals, one chat")],
            "113": [(self._alice, "v0.4: voice monitoring, images & GIFs, settings screen")],
        }
        for cid, rows in seed.items():
            self._messages.setdefault(cid, []).extend(self._make(cid, a, t) for a, t in rows)
        self._messages["110"][-1].reactions = [Reaction("🔥", 2), Reaction("👀", 1)]
        pic = self._make("110", self._bob, "screenshot of my rice")
        pic.files = [Attachment("rice.png", "demo://image/1", "", "image/png", 4096, 96, 64)]
        pic.attachments = [str(pic.files[0])]
        pic.media = [pic.files[0].media()]
        gif = self._make("110", self._carol, "[gif] https://tenor.com/view/demo")
        gif.media = [Media("https://tenor.com/view/demo", "demo://gif/2", "demo.gif", "image/gif", 40, 30,
                           animated=True)]
        self._messages["110"] += [pic, gif]

    def _make(self, channel_id: str, author: User, content: str, mentions: list[str] | None = None,
              ts: datetime | None = None, reply_to: ReplyRef | None = None) -> Message:
        guild_id = next((gid for gid, chans in self._channels.items() if any(c.id == channel_id for c in chans)), None)
        mid = str(next(self._ids))
        for c in self._channels.get(guild_id or "", []):
            if c.id == channel_id:
                c.last_message_id = mid
        return Message(id=mid, channel_id=channel_id, author=author, content=content,
                       timestamp=ts or datetime.now(timezone.utc), mentions=mentions or [],
                       guild_id=None if guild_id in (None, DM_GUILD_ID) else guild_id, reply_to=reply_to)

    async def _emit(self, kind: str, data: Any) -> None:
        if self._sink is not None:
            await self._sink(Event(kind, data))

    async def start(self, sink: EventSink) -> Profile:
        self._sink = sink
        await sink(Event("status", "demo (offline)"))
        return Profile(self.me, email="you@example.invalid", mfa_enabled=True, verified=True)

    async def stop(self) -> None:
        self._sink = None

    async def guilds(self) -> list[Guild]:
        return list(self._guilds)

    async def channels(self, guild_id: str) -> list[Channel]:
        return sort_channels(list(self._channels.get(guild_id, [])))

    async def messages(self, channel_id: str, limit: int, before: str | None = None) -> list[Message]:
        msgs = self._messages.get(channel_id, [])
        if before:
            msgs = [m for m in msgs if snowflake_int(m.id) < snowflake_int(before)]
        return list(msgs[-limit:])

    def _find(self, channel_id: str, message_id: str) -> Message:
        for m in self._messages.get(channel_id, []):
            if m.id == message_id:
                return m
        raise ApiError(404, "Unknown Message", 10008)

    async def send(self, channel_id: str, content: str, reply_to: str | None = None,
                   files: list[Path] | None = None) -> Message:
        ref = None
        if reply_to:
            orig = self._find(channel_id, reply_to)
            ref = ReplyRef(orig.id, orig.author.display, orig.content[:80])
        msg = self._make(channel_id, self.me, content, reply_to=ref)
        from ..media import check_upload

        for path in files or []:
            ctype = check_upload(path)
            url = f"file://{path.resolve()}"
            self._uploads[url] = path.resolve()
            att = Attachment(path.name, url, "", ctype, path.stat().st_size)
            msg.files.append(att)
            msg.attachments.append(str(att))
            if att.is_image:
                msg.media.append(att.media())
        if content.startswith("https://") and "gif" in content:
            msg.media.append(Media(content, "demo://gif/3", "gif", "image/gif", animated=True))
        self._messages.setdefault(channel_id, []).append(msg)
        self._read[channel_id] = msg.id
        loop = asyncio.get_running_loop()
        loop.call_later(0.2, lambda: asyncio.ensure_future(
            self._emit("typing", (channel_id, self._bot.id, self._bot.display))))
        loop.call_later(0.4, lambda: asyncio.ensure_future(self._echo(channel_id, content)))
        if "ping" in content.lower():
            target = "111" if channel_id != "111" else "110"
            loop.call_later(0.6, lambda: asyncio.ensure_future(self._mention(target)))
        return msg

    async def edit(self, channel_id: str, message_id: str, content: str) -> Message:
        msg = self._find(channel_id, message_id)
        if msg.author.id != self.me.id:
            raise ApiError(403, "Cannot edit a message authored by another user", 50005)
        msg.content, msg.edited = content, True
        return msg

    async def delete(self, channel_id: str, message_id: str) -> None:
        msg = self._find(channel_id, message_id)
        if msg.author.id != self.me.id:
            raise ApiError(403, "Missing Permissions", 50013)
        self._messages[channel_id].remove(msg)

    async def typing(self, channel_id: str) -> None:
        return None

    async def react(self, channel_id: str, message_id: str, emoji: str, add: bool = True) -> None:
        msg = self._find(channel_id, message_id)
        r = next((x for x in msg.reactions if x.emoji == emoji), None)
        if add:
            if r is None:
                msg.reactions.append(Reaction(emoji, 1, True))
            elif not r.me:
                r.count, r.me = r.count + 1, True
        elif r is not None and r.me:
            r.count, r.me = r.count - 1, False
            if r.count <= 0:
                msg.reactions.remove(r)

    async def ack(self, channel_id: str, message_id: str) -> None:
        self._read[channel_id] = message_id

    async def set_presence(self, status: str) -> None:
        self._presence[self.me.id] = "offline" if status == "invisible" else status

    async def members(self, guild_id: str, channel_id: str) -> list[Member]:
        if guild_id == DM_GUILD_ID:
            chan = next((c for c in self._channels[DM_GUILD_ID] if c.id == channel_id), None)
            users = (chan.recipients if chan else []) + [self.me]
        else:
            users = [self.me, self._alice, self._bob, self._bot]
        return [Member(u, self.presence(u.id), group="Online" if self.presence(u.id) != "offline" else "Offline")
                for u in users]

    def is_unread(self, channel: Channel) -> bool:
        if not channel.is_text or not channel.last_message_id:
            return False
        return snowflake_int(channel.last_message_id) > snowflake_int(self._read.get(channel.id))

    def presence(self, user_id: str) -> str:
        return self._presence.get(user_id, "offline")

    async def fetch_media(self, url: str) -> bytes:
        from ..media import demo_image

        if url.startswith("demo://image/"):
            return demo_image(int(url.rsplit("/", 1)[1]))
        if url.startswith("demo://gif/"):
            return demo_image(int(url.rsplit("/", 1)[1]), (48, 32), frames=6)
        if url in self._uploads:  # only files you attached yourself
            return self._uploads[url].read_bytes()
        raise ApiError(0, "demo mode has no network")

    async def search_gifs(self, query: str) -> list[GifResult]:
        names = ["cat typing", "terminal hacker", "ship it", "this is fine", "party parrot", "keyboard smash"]
        q = query.lower().strip()
        return [GifResult(n, f"https://tenor.com/view/{n.replace(' ', '-')}-gif-{i}", f"demo://gif/{i}")
                for i, n in enumerate(names) if not q or q in n]

    def voice_states(self) -> list[VoiceState]:
        return list(self._voice.values())

    async def voice_join(self, guild_id: str, channel_id: str, mute: bool, deaf: bool) -> None:
        state = VoiceState(self.me.id, channel_id, guild_id, self_mute=mute, self_deaf=deaf, name=self.me.display)
        self._voice[self.me.id] = state
        await self._emit("voice_state", state)

    async def voice_leave(self, guild_id: str) -> None:
        self._voice.pop(self.me.id, None)
        await self._emit("voice_state", VoiceState(self.me.id, None, guild_id, name=self.me.display))

    async def voice_flags(self, guild_id: str, channel_id: str, mute: bool, deaf: bool) -> None:
        await self.voice_join(guild_id, channel_id, mute, deaf)

    async def _echo(self, channel_id: str, content: str) -> None:
        reply = self._make(channel_id, self._bot, f"echo: {content}")
        self._messages.setdefault(channel_id, []).append(reply)
        await self._emit("message_create", reply)

    async def _mention(self, channel_id: str) -> None:
        msg = self._make(channel_id, self._alice, f"<@{self.me.id}> pong! you got pinged :tada:", [self.me.id])
        self._messages.setdefault(channel_id, []).append(msg)
        await self._emit("message_create", msg)
