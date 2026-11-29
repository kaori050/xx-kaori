"""Client-side channel visibility (VIEW_CHANNEL), like the official client does.

User-account READY payloads contain every channel of a guild, including the
ones you can't open. Without this, the channel list would be full of
channels that answer 403 "Missing Access".
"""

from __future__ import annotations

from .models import Channel, Guild

ADMINISTRATOR = 1 << 3
VIEW_CHANNEL = 1 << 10
ALL = (1 << 53) - 1


def base_permissions(guild: Guild, user_id: str) -> int | None:
    if guild.my_roles is None:
        return None  # unknown -> caller should not hide anything
    if guild.owner_id and guild.owner_id == user_id:
        return ALL
    everyone = guild.roles.get(guild.id)
    perms = everyone.permissions if everyone else 0
    for rid in guild.my_roles:
        role = guild.roles.get(rid)
        if role:
            perms |= role.permissions
    return ALL if perms & ADMINISTRATOR else perms


def channel_permissions(guild: Guild, user_id: str, channel: Channel) -> int | None:
    base = base_permissions(guild, user_id)
    if base is None or base == ALL:
        return base
    perms = base
    roles = set(guild.my_roles or [])
    everyone = next((o for o in channel.overwrites if o.id == guild.id), None)
    if everyone:
        perms = (perms & ~everyone.deny) | everyone.allow
    allow = deny = 0
    for o in channel.overwrites:
        if o.type == 0 and o.id in roles:
            allow |= o.allow
            deny |= o.deny
    perms = (perms & ~deny) | allow
    member = next((o for o in channel.overwrites if o.type == 1 and o.id == user_id), None)
    if member:
        perms = (perms & ~member.deny) | member.allow
    return perms


def can_view(guild: Guild | None, user_id: str, channel: Channel) -> bool:
    if guild is None or channel.is_dm:
        return True
    perms = channel_permissions(guild, user_id, channel)
    return True if perms is None else bool(perms & VIEW_CHANNEL)


def visible_channels(guild: Guild | None, user_id: str, channels: list[Channel]) -> list[Channel]:
    """Hide channels you can't view (threads follow their parent); hide empty categories."""
    by_id = {c.id: c for c in channels}

    def ok(c: Channel) -> bool:
        if c.is_thread:
            parent = by_id.get(c.parent_id or "")
            return parent is not None and can_view(guild, user_id, parent)
        return can_view(guild, user_id, c)

    shown = [c for c in channels if c.is_category or ok(c)]
    used_parents = {c.parent_id for c in shown if not c.is_category}
    return [c for c in shown if not c.is_category or c.id in used_parents]
