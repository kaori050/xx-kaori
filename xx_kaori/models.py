"""Data models decoded from Discord (user-account) JSON payloads.

Every ``from_json`` is defensive: missing or odd fields never raise, because
gateway payloads for user accounts vary between API versions/capabilities.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Any

# https://discord.com/developers/docs/resources/channel#channel-object-channel-types
TEXT_TYPES = {0, 1, 3, 5, 10, 11, 12, 15}  # text, DM, group DM, announcement, threads, forum
VOICE_TYPES = {2, 13}
CATEGORY_TYPE = 4
DM_TYPES = {1, 3}
DM_GUILD_ID = "@me"
STATUSES = ("online", "idle", "dnd", "offline")
_EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)


def _sid(value: Any) -> str:
    return "" if value is None else str(value)


def snowflake_int(value: str | None) -> int:
    try:
        return int(value or 0)
    except (TypeError, ValueError):
        return 0


def parse_time(raw: Any) -> datetime:
    if not isinstance(raw, str) or not raw:
        return _EPOCH
    try:
        ts = datetime.fromisoformat(raw.replace("Z", "+00:00"))
    except ValueError:
        return _EPOCH
    return ts if ts.tzinfo else ts.replace(tzinfo=timezone.utc)


@dataclass
class User:
    id: str
    username: str
    global_name: str | None = None
    bot: bool = False
    discriminator: str = "0"

    @property
    def display(self) -> str:
        return self.global_name or self.username

    @property
    def handle(self) -> str:
        if self.discriminator and self.discriminator not in ("0", "0000"):
            return f"{self.username}#{self.discriminator}"
        return f"@{self.username}"

    @classmethod
    def from_json(cls, d: dict[str, Any] | None) -> "User":
        d = d or {}
        return cls(
            id=_sid(d.get("id")),
            username=d.get("username") or "unknown",
            global_name=d.get("global_name") or None,
            bot=bool(d.get("bot", False)),
            discriminator=_sid(d.get("discriminator") or "0"),
        )


@dataclass
class Profile:
    """The logged-in account (GET /users/@me)."""

    user: User
    email: str | None = None
    mfa_enabled: bool = False
    verified: bool = False
    premium_type: int = 0

    @property
    def nitro(self) -> str:
        return {0: "none", 1: "Nitro Classic", 2: "Nitro", 3: "Nitro Basic"}.get(self.premium_type, "unknown")

    @classmethod
    def from_json(cls, d: dict[str, Any] | None) -> "Profile":
        d = d or {}
        return cls(
            user=User.from_json(d),
            email=d.get("email"),
            mfa_enabled=bool(d.get("mfa_enabled")),
            verified=bool(d.get("verified")),
            premium_type=int(d.get("premium_type") or 0),
        )


@dataclass
class Role:
    id: str
    name: str
    permissions: int = 0
    position: int = 0
    colour: int = 0

    @classmethod
    def from_json(cls, d: dict[str, Any]) -> "Role":
        return cls(
            id=_sid(d.get("id")),
            name=d.get("name") or "",
            permissions=snowflake_int(_sid(d.get("permissions"))),
            position=int(d.get("position") or 0),
            colour=int(d.get("color") or 0),
        )


@dataclass
class Overwrite:
    id: str
    type: int  # 0 role, 1 member
    allow: int = 0
    deny: int = 0

    @classmethod
    def from_json(cls, d: dict[str, Any]) -> "Overwrite":
        t = d.get("type", 0)
        if isinstance(t, str):  # very old payloads used "role"/"member"
            t = 1 if t == "member" else 0
        return cls(_sid(d.get("id")), int(t), snowflake_int(_sid(d.get("allow"))), snowflake_int(_sid(d.get("deny"))))


@dataclass
class Guild:
    id: str
    name: str
    owner_id: str = ""
    roles: dict[str, Role] = field(default_factory=dict)
    my_roles: list[str] | None = None  # None = unknown -> don't hide channels

    @classmethod
    def from_json(cls, d: dict[str, Any]) -> "Guild":
        props = d.get("properties") if isinstance(d.get("properties"), dict) else {}
        name = d.get("name") or props.get("name") or "(unavailable)"
        owner = d.get("owner_id") or props.get("owner_id") or ""
        roles = {r.id: r for r in (Role.from_json(x) for x in d.get("roles") or [] if isinstance(x, dict))}
        return cls(id=_sid(d.get("id")), name=name, owner_id=_sid(owner), roles=roles)


@dataclass
class Channel:
    id: str
    name: str
    type: int
    guild_id: str
    position: int = 0
    parent_id: str | None = None
    recipients: list[User] = field(default_factory=list)
    overwrites: list[Overwrite] = field(default_factory=list)
    last_message_id: str | None = None
    topic: str = ""

    @property
    def is_text(self) -> bool:
        return self.type in TEXT_TYPES

    @property
    def is_voice(self) -> bool:
        return self.type in VOICE_TYPES

    @property
    def is_category(self) -> bool:
        return self.type == CATEGORY_TYPE

    @property
    def is_dm(self) -> bool:
        return self.type in DM_TYPES or self.guild_id == DM_GUILD_ID

    @property
    def label(self) -> str:
        if self.name:
            return self.name
        if self.recipients:
            return ", ".join(u.display for u in self.recipients)
        return self.id

    @classmethod
    def from_json(cls, d: dict[str, Any], guild_id: str | None = None) -> "Channel":
        ctype = int(d.get("type") or 0)
        gid = guild_id or d.get("guild_id")
        if ctype in DM_TYPES:
            gid = DM_GUILD_ID
        recipients = [User.from_json(u) for u in d.get("recipients") or [] if isinstance(u, dict)]
        return cls(
            id=_sid(d.get("id")),
            name=d.get("name") or "",
            type=ctype,
            guild_id=_sid(gid or DM_GUILD_ID),
            position=int(d.get("position") or 0),
            parent_id=_sid(d["parent_id"]) if d.get("parent_id") else None,
            recipients=recipients,
            overwrites=[Overwrite.from_json(o) for o in d.get("permission_overwrites") or [] if isinstance(o, dict)],
            last_message_id=_sid(d.get("last_message_id")) or None,
            topic=d.get("topic") or "",
        )


@dataclass
class Reaction:
    emoji: str
    count: int = 1
    me: bool = False

    @classmethod
    def from_json(cls, d: dict[str, Any]) -> "Reaction":
        e = d.get("emoji") or {}
        name = e.get("name") or "?"
        emoji = name if not e.get("id") else f":{name}:"
        return cls(emoji=emoji, count=int(d.get("count") or 1), me=bool(d.get("me")))


@dataclass
class ReplyRef:
    message_id: str
    author: str
    snippet: str


@dataclass
class Message:
    id: str
    channel_id: str
    author: User
    content: str
    timestamp: datetime
    edited: bool = False
    attachments: list[str] = field(default_factory=list)
    mentions: list[str] = field(default_factory=list)
    guild_id: str | None = None
    reactions: list[Reaction] = field(default_factory=list)
    reply_to: ReplyRef | None = None
    type: int = 0

    @classmethod
    def from_json(cls, d: dict[str, Any]) -> "Message":
        content = d.get("content") or ""
        if not content and d.get("embeds"):
            titles = [e.get("title") or e.get("description") or "embed" for e in d["embeds"] if isinstance(e, dict)]
            content = " | ".join(f"[{t}]" for t in titles)
        if not content and d.get("sticker_items"):
            content = " ".join(f"[sticker: {s.get('name', '?')}]" for s in d["sticker_items"] if isinstance(s, dict))
        attachments = []
        for a in d.get("attachments") or []:
            if isinstance(a, dict):
                name = a.get("filename", "file")
                url = a.get("url") or ""
                attachments.append(f"{name} {url}".strip())
        reply = None
        ref = d.get("referenced_message")
        if isinstance(ref, dict):
            reply = ReplyRef(_sid(ref.get("id")), User.from_json(ref.get("author")).display,
                             " ".join((ref.get("content") or "").split())[:80])
        elif isinstance(d.get("message_reference"), dict) and d.get("type") == 19:
            reply = ReplyRef(_sid(d["message_reference"].get("message_id")), "?", "(original message not loaded)")
        return cls(
            id=_sid(d.get("id")),
            channel_id=_sid(d.get("channel_id")),
            author=User.from_json(d.get("author")),
            content=content,
            timestamp=parse_time(d.get("timestamp")),
            edited=bool(d.get("edited_timestamp")),
            attachments=attachments,
            mentions=[_sid(u.get("id")) for u in d.get("mentions") or [] if isinstance(u, dict)],
            guild_id=_sid(d.get("guild_id")) or None,
            reactions=[Reaction.from_json(r) for r in d.get("reactions") or [] if isinstance(r, dict)],
            reply_to=reply,
            type=int(d.get("type") or 0),
        )


@dataclass
class Member:
    user: User
    status: str = "offline"
    nick: str | None = None
    roles: list[str] = field(default_factory=list)
    group: str = ""  # sidebar group (role name / Online / Offline)

    @property
    def display(self) -> str:
        return self.nick or self.user.display


def sort_channels(channels: list[Channel]) -> list[Channel]:
    """Order channels the way Discord shows them: uncategorised first, then by category.
    DMs are ordered by most recent activity."""
    if channels and all(c.is_dm for c in channels):
        return sorted(channels, key=lambda c: snowflake_int(c.last_message_id), reverse=True)
    cats = {c.id: c for c in channels if c.is_category}
    loose = sorted(
        (c for c in channels if not c.is_category and c.parent_id not in cats),
        key=lambda c: (c.is_voice, c.position, c.id),
    )
    ordered: list[Channel] = list(loose)
    for cat in sorted(cats.values(), key=lambda c: (c.position, c.id)):
        children = sorted((c for c in channels if c.parent_id == cat.id), key=lambda c: (c.is_voice, c.position, c.id))
        if children:
            ordered.append(cat)
            ordered.extend(children)
    return ordered
