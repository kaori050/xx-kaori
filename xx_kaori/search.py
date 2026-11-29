"""Local search over messages loaded in this session and over channel names.

Query syntax for /find:
    word "exact phrase"   all terms must match (case-insensitive)
    from:alice            author display name / username contains "alice"
    in:general / in:#gen  channel name contains "gen"
    is:saved              only bookmarked messages
    #name                 (alone) search channels instead of messages
Encrypted messages are matched against their decoded text when you can read them.
"""

from __future__ import annotations

import shlex
from dataclasses import dataclass, field
from typing import Callable, Iterable

from .funcrypt import Decoded
from .models import Channel, Message

MAX_HITS = 200


@dataclass
class Query:
    terms: list[str] = field(default_factory=list)
    author: str | None = None
    channel: str | None = None
    saved_only: bool = False
    channel_search: str | None = None

    @property
    def empty(self) -> bool:
        return not (self.terms or self.author or self.channel or self.saved_only)


@dataclass
class Hit:
    channel: Channel
    message: Message
    text: str  # what matched (decoded if applicable)


def parse_query(text: str) -> Query:
    text = text.strip()
    try:
        tokens = shlex.split(text)
    except ValueError:  # unbalanced quotes -> plain split
        tokens = text.split()
    q = Query()
    if len(tokens) == 1 and tokens[0].startswith("#") and len(tokens[0]) > 1:
        q.channel_search = tokens[0][1:].lower()
        return q
    for tok in tokens:
        low = tok.lower()
        if low.startswith("from:") and len(tok) > 5:
            q.author = low[5:].lstrip("@")
        elif low.startswith("in:") and len(tok) > 3:
            q.channel = low[3:].lstrip("#")
        elif low == "is:saved":
            q.saved_only = True
        else:
            q.terms.append(low)
    return q


def _searchable(msg: Message, decoder: Callable[[str], Decoded | None] | None) -> str:
    if decoder is not None:
        try:
            d = decoder(msg.content)
        except Exception:
            d = None
        if d is not None and d.ok:
            return d.prefix + d.text
    return msg.content


def search_messages(
    q: Query,
    messages: dict[str, list[Message]],
    channels: dict[str, Channel],
    decoder: Callable[[str], Decoded | None] | None = None,
    is_saved: Callable[[str], bool] | None = None,
) -> list[Hit]:
    hits: list[Hit] = []
    for channel_id, msgs in messages.items():
        channel = channels.get(channel_id)
        if channel is None:
            continue
        if q.channel and q.channel not in channel.label.lower():
            continue
        for msg in msgs:
            if q.author and q.author not in msg.author.display.lower() and q.author not in msg.author.username.lower():
                continue
            if q.saved_only and not (is_saved and is_saved(msg.id)):
                continue
            text = _searchable(msg, decoder)
            low = text.lower()
            if all(t in low for t in q.terms):
                hits.append(Hit(channel, msg, text))
    hits.sort(key=lambda h: h.message.timestamp, reverse=True)
    return hits[:MAX_HITS]


def fuzzy_score(needle: str, hay: str) -> int | None:
    """Substring beats subsequence; None = no match. Lower is better."""
    needle, hay = needle.lower(), hay.lower()
    if not needle:
        return 0
    idx = hay.find(needle)
    if idx >= 0:
        return idx
    pos, gaps = 0, 0
    for ch in needle:
        found = hay.find(ch, pos)
        if found < 0:
            return None
        gaps += found - pos
        pos = found + 1
    return 100 + gaps


def search_channels(term: str, channels: Iterable[Channel]) -> list[Channel]:
    scored = []
    for c in channels:
        if c.is_category:
            continue
        score = fuzzy_score(term, c.label)
        if score is not None:
            scored.append((score, c.label.lower(), c))
    scored.sort(key=lambda t: (t[0], t[1]))
    return [c for _, _, c in scored]


def snippet(text: str, terms: list[str], width: int = 70) -> str:
    flat = " ".join(text.split())
    if len(flat) <= width:
        return flat
    low = flat.lower()
    first = min((low.find(t) for t in terms if t and low.find(t) >= 0), default=0)
    start = max(0, first - width // 3)
    piece = flat[start:start + width]
    return ("…" if start else "") + piece + ("…" if start + width < len(flat) else "")
