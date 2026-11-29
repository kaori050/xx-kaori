"""Local persistent state: bookmarks, local reactions, macros, perk overrides.

Stored as JSON in ``$XX_KAORI_DATA`` / ``[storage].path`` or
``$XDG_DATA_HOME/xx-kaori/state.json`` (default ``~/.local/share/...``).
The file is written atomically with 0600 permissions and is never uploaded
anywhere. ``Store(None)`` keeps everything in memory (tests, ``--demo``).
"""

from __future__ import annotations

import json
import os
import tempfile
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable

from .models import Channel, Message

SCHEMA_VERSION = 1
MAX_BOOKMARKS = 1000
MAX_REACTIONS_PER_MESSAGE = 20


def default_data_path(environ: dict[str, str] | None = None) -> Path:
    env = os.environ if environ is None else environ
    base = env.get("XDG_DATA_HOME") or str(Path.home() / ".local" / "share")
    return Path(base) / "xx-kaori" / "state.json"


@dataclass
class Bookmark:
    message_id: str
    channel_id: str
    guild_id: str
    channel_label: str
    author: str
    content: str
    timestamp: str
    saved_at: str
    note: str = ""


class Store:
    def __init__(self, path: Path | None) -> None:
        self.path = path
        self.load_error: str | None = None
        self.save_error: str | None = None
        self.on_error: Callable[[str], None] | None = None
        self.data: dict[str, Any] = self._empty()
        if path is not None:
            self.load()

    @staticmethod
    def _empty() -> dict[str, Any]:
        return {
            "version": SCHEMA_VERSION,
            "bookmarks": [],
            "reactions": {},
            "macros": {},
            "perks": {},
            "settings": {},
        }

    # ------------------------------------------------------------------ io
    def load(self) -> None:
        if self.path is None or not self.path.exists():
            return
        try:
            loaded = json.loads(self.path.read_text(encoding="utf-8"))
            if not isinstance(loaded, dict):
                raise ValueError("state file is not a JSON object")
        except (OSError, ValueError) as exc:
            # Keep the broken file for the user, start fresh instead of crashing.
            backup = self.path.with_suffix(".corrupt.json")
            try:
                self.path.replace(backup)
            except OSError:
                pass
            self.load_error = f"state file unreadable ({exc}); moved to {backup.name}"
            return
        for key, value in self._empty().items():
            if not isinstance(loaded.get(key), type(value)):
                loaded[key] = value
        self.data = loaded

    def save(self) -> bool:
        """Write to disk. Never raises on I/O problems: returns False and sets save_error."""
        if self.path is None:
            return True
        try:
            self._write()
        except OSError as exc:
            self.save_error = f"could not save {self.path}: {exc}"
            if self.on_error is not None:
                self.on_error(self.save_error)
            return False
        self.save_error = None
        return True

    def _write(self) -> None:
        assert self.path is not None
        self.path.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=self.path.parent, prefix=".state-", suffix=".json")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                json.dump(self.data, fh, ensure_ascii=False, indent=2)
            os.chmod(tmp, 0o600)
            os.replace(tmp, self.path)
        except BaseException:
            try:
                os.unlink(tmp)
            except OSError:
                pass
            raise

    # ------------------------------------------------------------------ bookmarks
    @property
    def bookmarks(self) -> list[Bookmark]:
        out = []
        for raw in self.data["bookmarks"]:
            try:
                out.append(Bookmark(**raw))
            except TypeError:
                continue
        return out

    def is_bookmarked(self, message_id: str) -> bool:
        return any(b.get("message_id") == message_id for b in self.data["bookmarks"])

    def add_bookmark(self, msg: Message, channel: Channel, note: str = "") -> bool:
        if self.is_bookmarked(msg.id):
            return False
        bm = Bookmark(
            message_id=msg.id,
            channel_id=msg.channel_id,
            guild_id=channel.guild_id,
            channel_label=channel.label,
            author=msg.author.display,
            content=msg.content,
            timestamp=msg.timestamp.isoformat(),
            saved_at=datetime.now(timezone.utc).isoformat(timespec="seconds"),
            note=note,
        )
        self.data["bookmarks"].append(asdict(bm))
        del self.data["bookmarks"][: max(0, len(self.data["bookmarks"]) - MAX_BOOKMARKS)]
        self.save()
        return True

    def remove_bookmark(self, message_id: str) -> bool:
        before = len(self.data["bookmarks"])
        self.data["bookmarks"] = [b for b in self.data["bookmarks"] if b.get("message_id") != message_id]
        changed = len(self.data["bookmarks"]) != before
        if changed:
            self.save()
        return changed

    # ------------------------------------------------------------------ reactions (local only)
    def reactions(self, message_id: str) -> list[str]:
        return list(self.data["reactions"].get(message_id, []))

    def toggle_reaction(self, message_id: str, emoji: str) -> bool:
        """Returns True if added, False if removed."""
        current: list[str] = self.data["reactions"].setdefault(message_id, [])
        if emoji in current:
            current.remove(emoji)
            added = False
        else:
            if len(current) >= MAX_REACTIONS_PER_MESSAGE:
                current.pop(0)
            current.append(emoji)
            added = True
        if not current:
            del self.data["reactions"][message_id]
        self.save()
        return added

    # ------------------------------------------------------------------ macros
    @property
    def macros(self) -> dict[str, str]:
        return dict(self.data["macros"])

    def set_macro(self, name: str, text: str) -> None:
        self.data["macros"][name.lower()] = text
        self.save()

    def delete_macro(self, name: str) -> bool:
        removed = self.data["macros"].pop(name.lower(), None) is not None
        if removed:
            self.save()
        return removed

    # ------------------------------------------------------------------ perks / settings
    def get_perk(self, key: str, default: Any = None) -> Any:
        return self.data["perks"].get(key, default)

    def set_perk(self, key: str, value: Any) -> None:
        if value is None:
            self.data["perks"].pop(key, None)
        else:
            self.data["perks"][key] = value
        self.save()

    def get_setting(self, key: str, default: Any = None) -> Any:
        return self.data["settings"].get(key, default)

    def set_setting(self, key: str, value: Any) -> None:
        self.data["settings"][key] = value
        self.save()
