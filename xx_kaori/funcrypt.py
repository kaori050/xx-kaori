"""Fun, *not secure* message "encryption" for chat jokes.

Nothing here is real cryptography. Anyone who knows the format can read
these messages; XOR with a short password is trivially breakable. It exists
so you can drop playful scrambled messages in a channel and have XX Kaori
decode them automatically for people who know the mode / key.

Wire format (plain printable text, safe for any terminal or Discord):

    [ENC:ROT13] Cevirg, zve!
    [ENC:CAESAR+5] Mjqqt
    [ENC:XOR] dGMxOm…          (urlsafe base64, no padding)
    [ENC:B64] 0J_RgNC40LLQtdGC
    [ENC:REV] !ереП
    [ENC:LEET] h3ll0 w0rld

Anything before the tag is kept as-is, so "echo: [ENC:B64] …" still decodes.
"""

from __future__ import annotations

import base64
import binascii
import re
import unicodedata
from dataclasses import dataclass, field
from typing import Callable, Iterable

MAX_MESSAGE_LEN = 2000  # Discord's limit for a normal message

# Canonical mode name -> tag name used on the wire.
MODES: dict[str, str] = {
    "rot13": "ROT13",
    "caesar": "CAESAR",
    "xor": "XOR",
    "base64": "B64",
    "reverse": "REV",
    "leet": "LEET",
}
ALIASES = {
    "rot": "rot13",
    "shift": "caesar",
    "b64": "base64",
    "rev": "reverse",
    "1337": "leet",
    "hacker": "leet",
}
TAG_TO_MODE = {tag: mode for mode, tag in MODES.items()}
NEEDS_KEY = {"xor"}
DEFAULT_CAESAR_SHIFT = 3

TAG_RE = re.compile(r"\[ENC:([A-Z0-9]{2,10})([+-]\d{1,4})?\] ?", re.S)

XOR_MAGIC = b"tc1:"  # lets us tell a right key from a wrong one


class FunCryptError(ValueError):
    """Bad mode/key/command usage (shown to the user, never a crash)."""


@dataclass
class Decoded:
    mode: str           # canonical mode name, or the raw tag if unknown
    tag: str            # tag as displayed, e.g. "ENC:XOR"
    ok: bool            # True -> ``text`` is the plaintext
    text: str           # plaintext if ok, otherwise the (sanitised) payload
    prefix: str = ""    # text that preceded the tag
    note: str = ""      # "decoded", "no key", "wrong key", "corrupted", "≈ decoded"


# ------------------------------------------------------------------ helpers
_BIDI_AND_INVISIBLE = {
    "‪", "‫", "‬", "‭", "‮",
    "⁦", "⁧", "⁨", "⁩", "‎", "‏",
}


def sanitize(text: str) -> str:
    """Replace control chars / bidi overrides that could mess up a terminal."""
    out = []
    for ch in text:
        if ch in "\n\t":
            out.append(ch)
        elif ch in _BIDI_AND_INVISIBLE or unicodedata.category(ch) in ("Cc", "Cs"):
            out.append("�")
        else:
            out.append(ch)
    return "".join(out)


def normalize_mode(name: str) -> str:
    key = name.strip().lower()
    key = ALIASES.get(key, key)
    if key not in MODES:
        raise FunCryptError(f"unknown mode {name!r}; available: {', '.join(available_modes())}")
    return key


def available_modes() -> list[str]:
    return list(MODES)


def _shift_char(ch: str, latin: int, cyrillic: int) -> str:
    o = ord(ch)
    if 0x61 <= o <= 0x7A:      # a-z
        return chr(0x61 + (o - 0x61 + latin) % 26)
    if 0x41 <= o <= 0x5A:      # A-Z
        return chr(0x41 + (o - 0x41 + latin) % 26)
    if 0x430 <= o <= 0x44F:    # а-я (ё is left alone)
        return chr(0x430 + (o - 0x430 + cyrillic) % 32)
    if 0x410 <= o <= 0x42F:    # А-Я
        return chr(0x410 + (o - 0x410 + cyrillic) % 32)
    return ch


def shift_text(text: str, latin: int, cyrillic: int | None = None) -> str:
    cyr = latin if cyrillic is None else cyrillic
    return "".join(_shift_char(c, latin, cyr) for c in text)


def rot13(text: str) -> str:
    """ROT13 for Latin, ROT16 for Cyrillic (both are self-inverse)."""
    return shift_text(text, 13, 16)


def _b64e(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).decode("ascii").rstrip("=")


_B64_RE = re.compile(r"^[A-Za-z0-9_-]*$")


def _b64d(text: str) -> bytes:
    text = "".join(text.split())
    if not _B64_RE.match(text):
        raise ValueError("not urlsafe base64")
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def _xor(data: bytes, key: bytes) -> bytes:
    return bytes(b ^ key[i % len(key)] for i, b in enumerate(data))


_LEET = {"a": "4", "e": "3", "i": "1", "o": "0", "s": "5", "t": "7", "b": "8", "g": "9",
         "а": "4", "е": "3", "о": "0", "з": "3", "ч": "4", "б": "6"}
_UNLEET = {"4": "a", "3": "e", "1": "i", "0": "o", "5": "s", "7": "t", "8": "b", "9": "g", "6": "б"}


def leet(text: str) -> str:
    out = []
    for ch in text:
        if ch.isdigit() or ch == "\\":
            out.append("\\" + ch)  # escape originals so they survive decoding
        else:
            out.append(_LEET.get(ch.lower(), ch))
    return "".join(out)


def unleet(text: str) -> str:
    out, i = [], 0
    while i < len(text):
        ch = text[i]
        if ch == "\\" and i + 1 < len(text):
            out.append(text[i + 1])
            i += 2
            continue
        out.append(_UNLEET.get(ch, ch))
        i += 1
    return "".join(out)


# ------------------------------------------------------------------ public API
def encode(mode: str, text: str, key: str | None = None) -> str:
    """Return the wire string for ``text`` in ``mode``. Raises FunCryptError."""
    mode = normalize_mode(mode)
    if not text:
        raise FunCryptError("nothing to encode")
    if mode == "rot13":
        wire = f"[ENC:ROT13] {rot13(text)}"
    elif mode == "caesar":
        shift = DEFAULT_CAESAR_SHIFT if key in (None, "") else _parse_shift(key)
        wire = f"[ENC:CAESAR{shift:+d}] {shift_text(text, shift)}"
    elif mode == "xor":
        if not key:
            raise FunCryptError("xor needs a key: /s xor <key> <text>")
        wire = f"[ENC:XOR] {_b64e(_xor(XOR_MAGIC + text.encode('utf-8'), key.encode('utf-8')))}"
    elif mode == "base64":
        wire = f"[ENC:B64] {_b64e(text.encode('utf-8'))}"
    elif mode == "reverse":
        wire = f"[ENC:REV] {text[::-1]}"
    else:  # leet
        wire = f"[ENC:LEET] {leet(text)}"
    if len(wire) > MAX_MESSAGE_LEN:
        raise FunCryptError(f"encoded message is {len(wire)} chars, limit is {MAX_MESSAGE_LEN}")
    return wire


def _parse_shift(key: str) -> int:
    try:
        shift = int(key)
    except ValueError:
        raise FunCryptError(f"caesar shift must be an integer, got {key!r}") from None
    if not -1000 <= shift <= 1000:
        raise FunCryptError("caesar shift must be between -1000 and 1000")
    return shift


def is_encrypted(content: str) -> bool:
    return TAG_RE.search(content) is not None


def decode(content: str, keys: Iterable[str] = ()) -> Decoded | None:
    """Decode a received message. Returns None if it carries no tag.

    Never raises: any failure yields ``ok=False`` with the raw payload.
    """
    m = TAG_RE.search(content)
    if m is None:
        return None
    tag_name, arg = m.group(1), m.group(2)
    prefix, payload = content[: m.start()], content[m.end():]
    mode = TAG_TO_MODE.get(tag_name, tag_name.lower())
    tag = f"ENC:{tag_name}{arg or ''}"

    def fail(note: str) -> Decoded:
        return Decoded(mode, tag, False, sanitize(payload), sanitize(prefix), note)

    try:
        if mode == "rot13":
            text, note = rot13(payload), "decoded"
        elif mode == "caesar":
            shift = int(arg) if arg else DEFAULT_CAESAR_SHIFT
            text, note = shift_text(payload, -shift), "decoded"
        elif mode == "base64":
            try:
                text = _b64d(payload).decode("utf-8")
            except (binascii.Error, ValueError):
                return fail("corrupted")
            note = "decoded"
        elif mode == "reverse":
            text, note = payload[::-1], "decoded"
        elif mode == "leet":
            text, note = unleet(payload), "≈ decoded"
        elif mode == "xor":
            try:
                raw = _b64d(payload)
            except (binascii.Error, ValueError):
                return fail("corrupted")
            keys = [k for k in keys if k]
            if not keys:
                return fail("no key")
            for k in keys:
                plain = _xor(raw, k.encode("utf-8"))
                if plain.startswith(XOR_MAGIC):
                    try:
                        text = plain[len(XOR_MAGIC):].decode("utf-8")
                    except UnicodeDecodeError:
                        continue
                    note = "decoded"
                    break
            else:
                return fail("wrong key")
        else:
            return fail("unknown mode")
    except Exception:  # belt and braces: rendering must never crash
        return fail("corrupted")
    return Decoded(mode, tag, True, sanitize(text), sanitize(prefix), note)


# ------------------------------------------------------------------ commands
@dataclass
class Spec:
    mode: str
    key: str | None
    rest: str


def parse_spec(line: str, *, want_count: bool = False) -> tuple[Spec, int | None]:
    """Parse ``mode[:key] [key-if-xor] rest…``.

    With ``want_count`` the remainder may be a single integer = number of
    messages to keep the mode armed for.
    """
    parts = line.strip().split(maxsplit=1)
    if not parts:
        raise FunCryptError(f"missing mode; available: {', '.join(available_modes())}")
    head, rest = parts[0], parts[1] if len(parts) > 1 else ""
    name, _, key = head.partition(":")
    mode = normalize_mode(name)
    key = key or None
    if mode in NEEDS_KEY and key is None:
        kp = rest.split(maxsplit=1)
        if not kp:
            raise FunCryptError(f"{mode} needs a key, e.g. {mode}:secret or {mode} secret")
        key, rest = kp[0], kp[1] if len(kp) > 1 else ""
    if mode == "caesar" and key is not None:
        _parse_shift(key)
    count = None
    if want_count:
        rest = rest.strip()
        if rest:
            try:
                count = int(rest)
            except ValueError:
                raise FunCryptError(f"message count must be an integer, got {rest!r}") from None
            if count < 1:
                raise FunCryptError("message count must be at least 1")
            rest = ""
    return Spec(mode, key, rest), count


@dataclass
class CipherSession:
    """Per-app state: known keys, armed "fun mode", display toggle."""

    keys: list[str] = field(default_factory=list)
    armed: Spec | None = None
    remaining: int | None = None   # None = until /enc off
    show_decoded: bool = True
    on_change: Callable[[], None] | None = None

    def _changed(self) -> None:
        if self.on_change:
            self.on_change()

    def add_key(self, key: str) -> bool:
        if key and key not in self.keys:
            self.keys.append(key)
            self._changed()
            return True
        return False

    def clear_keys(self) -> None:
        self.keys.clear()
        self._changed()

    def arm(self, spec: Spec, count: int | None) -> None:
        if spec.mode in NEEDS_KEY and spec.key:
            self.add_key(spec.key)
        self.armed, self.remaining = spec, count
        self._changed()

    def disarm(self) -> None:
        self.armed, self.remaining = None, None
        self._changed()

    def encode_once(self, spec: Spec, text: str) -> str:
        wire = encode(spec.mode, text, spec.key)
        if spec.mode in NEEDS_KEY and spec.key:
            self.add_key(spec.key)  # so our own message decodes for us
        return wire

    def outgoing(self, text: str) -> str:
        """Apply the armed mode (if any) to a normal message."""
        if self.armed is None:
            return text
        wire = encode(self.armed.mode, text, self.armed.key)
        if self.remaining is not None:
            self.remaining -= 1
            if self.remaining <= 0:
                self.armed, self.remaining = None, None
        self._changed()
        return wire

    def outgoing_many(self, chunks: list[str]) -> list[str]:
        """Like ``outgoing`` for a message split into chunks; counts as one message."""
        if self.armed is None:
            return list(chunks)
        spec = self.armed
        wires = [encode(spec.mode, c, spec.key) for c in chunks]
        if self.remaining is not None:
            self.remaining -= 1
            if self.remaining <= 0:
                self.armed, self.remaining = None, None
        self._changed()
        return wires

    def incoming(self, content: str) -> Decoded | None:
        dec = decode(content, self.keys)
        if dec is not None and not self.show_decoded:
            m = TAG_RE.search(content)
            raw = content[m.end():] if m else content
            return Decoded(dec.mode, dec.tag, False, sanitize(raw), dec.prefix, "raw")
        return dec

    def status(self) -> str:
        if self.armed is None:
            return ""
        label = MODES[self.armed.mode]
        if self.armed.mode == "caesar" and self.armed.key:
            label += f"{int(self.armed.key):+d}"
        left = "∞" if self.remaining is None else str(self.remaining)
        return f"ENC:{label} ×{left}"


def mask_key(key: str) -> str:
    if len(key) <= 2:
        return "*" * len(key)
    return key[0] + "*" * (len(key) - 2) + key[-1]
