"""Notification policy: terminal bell + channel highlight on mentions.

Everything is local: the bell is the terminal BEL character (``\\x07``),
the highlight is a CSS class on the channel row. Nothing is sent anywhere.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Any, Mapping

from .config import ConfigError
from .models import Message

LEVELS = ("all", "mentions", "off")


@dataclass
class Notifier:
    level: str = "mentions"     # what counts as notify-worthy
    bell: bool = True           # ring the terminal bell
    flash: bool = True          # highlight channel row + toast
    dm_always: bool = True      # DMs count as mentions
    keywords: list[str] = field(default_factory=list)

    @classmethod
    def from_config(cls, data: Mapping[str, Any]) -> "Notifier":
        n = cls()
        level = str(data.get("level", n.level))
        if level not in LEVELS:
            raise ConfigError(f"[notify].level={level!r}; expected one of {LEVELS}")
        n.level = level
        n.bell = bool(data.get("bell", n.bell))
        n.flash = bool(data.get("flash", n.flash))
        n.dm_always = bool(data.get("dm_always", n.dm_always))
        n.keywords = [str(k).lower() for k in data.get("keywords", []) if str(k).strip()]
        return n

    def reason(self, msg: Message, my_id: str | None, my_names: list[str], is_dm: bool) -> str | None:
        """Why this message deserves attention, or None."""
        if self.level == "off" or (my_id is not None and msg.author.id == my_id):
            return None
        if my_id is not None and (my_id in msg.mentions or f"<@{my_id}>" in msg.content):
            return "mention"
        content = msg.content.lower()
        for name in my_names:
            if name and re.search(rf"@{re.escape(name.lower())}\b", content):
                return "mention"
        if is_dm and self.dm_always:
            return "dm"
        for kw in self.keywords:
            if kw in content:
                return "keyword"
        if self.level == "all":
            return "message"
        return None

    def describe(self) -> str:
        return (
            f"notify={self.level} bell={'on' if self.bell else 'off'} "
            f"flash={'on' if self.flash else 'off'} keywords={','.join(self.keywords) or '-'}"
        )
