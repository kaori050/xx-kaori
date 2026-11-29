"""Plain data models decoded from Discord-compatible JSON payloads."""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime
from typing import Any

# https://discord.com/developers/docs/resources/channel#channel-object-channel-types
TEXT_TYPES = {0, 1, 3, 5, 10, 11, 12, 15}  # text, DM, group DM, announcement, threads, forum
VOICE_TYPES = {2, 13}
CATEGORY_TYPE = 4
DM_GUILD_ID = "@me"


@dataclass
class User:
    id: str
    username: str
    global_name: str | None = None
    bot: bool = False

    @property
    def display(self) -> str:
        return self.global_name or self.username

    @classmethod
    def from_json(cls, d: dict[str, Any]) -> "User":
        return cls(
            id=str(d.get("id", "")),
            username=d.get("username") or "unknown",
            global_name=d.get("global_name"),
            bot=bool(d.get("bot", False)),
        )


@dataclass
class Guild:
    id: str
    name: str

    @classmethod
    def from_json(cls, d: dict[str, Any]) -> "Guild":
        return cls(id=str(d["id"]), name=d.get("name") or "(unavailable)")


@dataclass
class Channel:
    id: str
    name: str
    type: int
    guild_id: str
    position: int = 0
    parent_id: str | None = None
    recipients: list[User] = field(default_factory=list)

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
    def label(self) -> str:
        if self.name:
            return self.name
        if self.recipients:
            return ", ".join(u.display for u in self.recipients)
        return self.id

    @classmethod
    def from_json(cls, d: dict[str, Any], guild_id: str | None = None) -> "Channel":
        return cls(
            id=str(d["id"]),
            name=d.get("name") or "",
            type=int(d.get("type", 0)),
            guild_id=str(guild_id or d.get("guild_id") or DM_GUILD_ID),
            position=int(d.get("position") or 0),
            parent_id=str(d["parent_id"]) if d.get("parent_id") else None,
            recipients=[User.from_json(u) for u in d.get("recipients", [])],
        )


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

    @classmethod
    def from_json(cls, d: dict[str, Any]) -> "Message":
        ts_raw = d.get("timestamp") or "1970-01-01T00:00:00+00:00"
        try:
            ts = datetime.fromisoformat(ts_raw.replace("Z", "+00:00"))
        except ValueError:
            ts = datetime.fromtimestamp(0)
        content = d.get("content") or ""
        if not content and d.get("embeds"):
            titles = [e.get("title") or e.get("description") or "embed" for e in d["embeds"]]
            content = " | ".join(f"[{t}]" for t in titles)
        return cls(
            id=str(d.get("id", "")),
            channel_id=str(d.get("channel_id", "")),
            author=User.from_json(d.get("author") or {}),
            content=content,
            timestamp=ts,
            edited=bool(d.get("edited_timestamp")),
            attachments=[a.get("filename", "file") for a in d.get("attachments", [])],
            mentions=[str(u.get("id")) for u in d.get("mentions", [])],
            guild_id=str(d["guild_id"]) if d.get("guild_id") else None,
        )


def sort_channels(channels: list[Channel]) -> list[Channel]:
    """Order channels the way Discord shows them: uncategorised first, then by category."""
    cats = {c.id: c for c in channels if c.is_category}
    loose = sorted(
        (c for c in channels if not c.is_category and c.parent_id not in cats),
        key=lambda c: (c.is_voice, c.position, c.id),
    )
    ordered: list[Channel] = list(loose)
    for cat in sorted(cats.values(), key=lambda c: (c.position, c.id)):
        ordered.append(cat)
        ordered.extend(
            sorted(
                (c for c in channels if c.parent_id == cat.id),
                key=lambda c: (c.is_voice, c.position, c.id),
            )
        )
    return ordered
