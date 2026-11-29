"""Images and GIFs in the terminal.

* ``decode``           — safe decoding (size/pixel/frame limits) into RGB frames + durations
* ``HalfBlockImage``   — Rich renderable: truecolor "▀" half-blocks (2 pixels per cell),
                         works in any modern terminal, over SSH, inside the TUI
* ``ascii_art``        — monochrome fallback for 16-colour consoles (Linux VT)
* ``kitty_escape`` / ``iterm2_escape`` / ``sixel_escape`` — real pixels for the
                         full-screen viewer when the terminal supports a graphics protocol
* ``detect_graphics``  — which protocol the terminal speaks (override: XX_KAORI_GRAPHICS)
* ``MediaCache``       — background downloads with an on-disk cache (~/.cache/xx-kaori/media)

Only images are decoded (Pillow); nothing is executed. Downloads go through the
same network guard as everything else: Discord's media CDN hosts are allowed
only while image loading is enabled (see config ``[media]``).
"""

from __future__ import annotations

import asyncio
import base64
import hashlib
import io
import os
import time
import warnings
from dataclasses import dataclass, field
from pathlib import Path
from typing import Awaitable, Callable, Mapping

from PIL import Image, ImageOps, ImageSequence
from rich.segment import Segment
from rich.style import Style
from rich.text import Text

MAX_BYTES = 25 * 1024 * 1024
MAX_PIXELS = 40_000_000          # per frame (decompression-bomb guard)
MAX_FRAMES = 240
MAX_DECODE_SIDE = 480            # frames are downscaled to this while decoding
UPLOAD_LIMIT = 10 * 1024 * 1024  # Discord's default upload limit
IMAGE_MODES = ("auto", "ascii", "hide")
GRAPHICS = ("kitty", "iterm2", "sixel")

Image.MAX_IMAGE_PIXELS = MAX_PIXELS


class MediaError(ValueError):
    pass


@dataclass
class Decoded:
    frames: list[Image.Image]
    durations: list[float]      # seconds per frame
    width: int
    height: int
    format: str = ""

    @property
    def animated(self) -> bool:
        return len(self.frames) > 1


# ---------------------------------------------------------------------------- decoding
def sniff(data: bytes) -> str | None:
    if data[:8] == b"\x89PNG\r\n\x1a\n":
        return "png"
    if data[:3] == b"\xff\xd8\xff":
        return "jpeg"
    if data[:6] in (b"GIF87a", b"GIF89a"):
        return "gif"
    if data[:4] == b"RIFF" and data[8:12] == b"WEBP":
        return "webp"
    return None


def decode(data: bytes, max_side: int = MAX_DECODE_SIDE) -> Decoded:
    """Decode PNG/JPEG/GIF/WebP bytes. Raises MediaError on anything else or oversized input."""
    if len(data) > MAX_BYTES:
        raise MediaError("image too large")
    fmt = sniff(data)
    if fmt is None:
        raise MediaError("not a PNG/JPEG/GIF/WebP image")
    try:
        with warnings.catch_warnings():
            warnings.simplefilter("error", Image.DecompressionBombWarning)
            img = Image.open(io.BytesIO(data))
            width, height = img.size
            if width * height > MAX_PIXELS:
                raise MediaError("image has too many pixels")
            frames: list[Image.Image] = []
            durations: list[float] = []
            for i, frame in enumerate(ImageSequence.Iterator(img)):
                if i >= MAX_FRAMES:
                    break
                rgb = frame.convert("RGBA")
                bg = Image.new("RGBA", rgb.size, (0, 0, 0, 255))
                rgb = Image.alpha_composite(bg, rgb).convert("RGB")
                rgb.thumbnail((max_side, max_side))
                frames.append(rgb)
                durations.append(max(0.02, (frame.info.get("duration") or 100) / 1000.0))
    except MediaError:
        raise
    except (OSError, ValueError, Image.DecompressionBombError, Image.DecompressionBombWarning, EOFError) as exc:
        raise MediaError(f"cannot decode image: {exc}") from exc
    if not frames:
        raise MediaError("image has no frames")
    return Decoded(frames, durations, width, height, fmt)


def fit(img: Image.Image, cols: int, rows: int) -> Image.Image:
    """Resize to fit ``cols`` x ``rows`` terminal cells with 2 vertical pixels per cell."""
    cols, rows = max(1, cols), max(1, rows)
    w, h = img.size
    scale = min(cols / w, (rows * 2) / h, 1.0 if w <= cols and h <= rows * 2 else 10.0)
    size = (max(1, int(w * scale)), max(2, int(h * scale)))
    return img.resize(size, Image.Resampling.LANCZOS if max(size) < max(w, h) else Image.Resampling.NEAREST)


class HalfBlockImage:
    """Rich renderable: each cell shows two pixels via '▀' (fg = top, bg = bottom)."""

    def __init__(self, img: Image.Image, cols: int, rows: int) -> None:
        self.img = fit(img.convert("RGB"), cols, rows)

    @property
    def size(self) -> tuple[int, int]:
        w, h = self.img.size
        return w, (h + 1) // 2

    def __rich_console__(self, console, options):
        img = self.img
        w, h = img.size
        px = img.load()
        for y in range(0, h, 2):
            for x in range(w):
                top = px[x, y]
                bot = px[x, y + 1] if y + 1 < h else (0, 0, 0)
                yield Segment("▀", Style(color=f"rgb({top[0]},{top[1]},{top[2]})",
                                         bgcolor=f"rgb({bot[0]},{bot[1]},{bot[2]})"))
            yield Segment.line()

    def __rich_measure__(self, console, options):
        from rich.measure import Measurement

        return Measurement(self.img.size[0], self.img.size[0])


ASCII_RAMP = " .:-=+*#%@"


def ascii_art(img: Image.Image, cols: int, rows: int) -> str:
    """Monochrome characters (cells are ~2x taller than wide)."""
    cols, rows = max(1, cols), max(1, rows)
    gray = ImageOps.grayscale(img)
    w, h = gray.size
    scale = min(cols / w, rows / (h / 2), 1.0)
    size = (max(1, int(w * scale)), max(1, int(h * scale / 2)))
    gray = gray.resize(size)
    px = gray.load()
    ramp = ASCII_RAMP
    lines = []
    for y in range(size[1]):
        lines.append("".join(ramp[px[x, y] * (len(ramp) - 1) // 255] for x in range(size[0])).rstrip())
    return "\n".join(lines)


def preview(decoded: Decoded, mode: str, cols: int, rows: int, frame: int = 0):
    """Renderable for a chat preview: half-blocks (auto) or ASCII text."""
    img = decoded.frames[frame % len(decoded.frames)]
    if mode == "ascii":
        return Text(ascii_art(img, cols, rows))
    return HalfBlockImage(img, cols, rows)


# ---------------------------------------------------------------------------- graphics protocols
def detect_graphics(environ: Mapping[str, str] | None = None) -> str | None:
    env = os.environ if environ is None else environ
    forced = env.get("XX_KAORI_GRAPHICS", "").lower()
    if forced in GRAPHICS:
        return forced
    if forced in ("none", "off", "halfblock"):
        return None
    term = env.get("TERM", "").lower()
    prog = env.get("TERM_PROGRAM", "").lower()
    if env.get("KITTY_WINDOW_ID") or term == "xterm-kitty" or prog == "ghostty" or term == "xterm-ghostty":
        return "kitty"
    if prog in ("iterm.app", "wezterm") or env.get("LC_TERMINAL", "").lower() == "iterm2":
        return "iterm2"
    if "sixel" in term or term.startswith("foot") or term == "mlterm" or prog == "contour":
        return "sixel"
    return None


def _png(img: Image.Image) -> bytes:
    buf = io.BytesIO()
    img.save(buf, format="PNG")
    return buf.getvalue()


def kitty_escape(img: Image.Image, cols: int, rows: int) -> str:
    """Kitty graphics protocol: transmit+display a PNG, chunked base64 (<=4096 bytes)."""
    data = base64.standard_b64encode(_png(img)).decode()
    chunks = [data[i:i + 4096] for i in range(0, len(data), 4096)] or [""]
    out = []
    for i, chunk in enumerate(chunks):
        more = 1 if i < len(chunks) - 1 else 0
        head = f"a=T,f=100,c={cols},r={rows},q=2,m={more}" if i == 0 else f"m={more}"
        out.append(f"\x1b_G{head};{chunk}\x1b\\")
    return "".join(out)


def iterm2_escape(img: Image.Image, cols: int) -> str:
    data = _png(img)
    b64 = base64.standard_b64encode(data).decode()
    return f"\x1b]1337;File=inline=1;size={len(data)};width={cols};preserveAspectRatio=1:{b64}\x07"


def sixel_escape(img: Image.Image, max_colors: int = 64) -> str:
    """Minimal Sixel encoder (palette quantised, RLE-compressed)."""
    pal_img = img.convert("RGB").quantize(colors=max_colors, method=Image.Quantize.MEDIANCUT)
    palette = pal_img.getpalette()[: max_colors * 3]
    w, h = pal_img.size
    px = pal_img.load()
    out = ['\x1bPq"1;1;%d;%d' % (w, h)]
    used = sorted({px[x, y] for y in range(h) for x in range(w)})
    for c in used:
        r, g, b = palette[c * 3: c * 3 + 3]
        out.append(f"#{c};2;{r * 100 // 255};{g * 100 // 255};{b * 100 // 255}")
    for band in range(0, h, 6):
        for c in used:
            line = []
            for x in range(w):
                bits = 0
                for dy in range(6):
                    y = band + dy
                    if y < h and px[x, y] == c:
                        bits |= 1 << dy
                line.append(chr(63 + bits))
            row = "".join(line)
            if row.strip("?"):
                out.append(f"#{c}" + _rle(row) + "$")
        out.append("-")
    out.append("\x1b\\")
    return "".join(out)


def _rle(row: str) -> str:
    out, i = [], 0
    while i < len(row):
        j = i
        while j < len(row) and row[j] == row[i]:
            j += 1
        n = j - i
        out.append(f"!{n}{row[i]}" if n > 3 else row[i] * n)
        i = j
    return "".join(out)


def graphics_escape(protocol: str, img: Image.Image, cols: int, rows: int) -> str:
    fitted = img.copy()
    fitted.thumbnail((cols * 10, rows * 20))  # ~10x20 px cells
    if protocol == "kitty":
        return kitty_escape(fitted, cols, rows)
    if protocol == "iterm2":
        return iterm2_escape(fitted, cols)
    if protocol == "sixel":
        return sixel_escape(fitted)
    raise MediaError(f"unknown graphics protocol {protocol!r}")


# ---------------------------------------------------------------------------- uploads
def check_upload(path: Path) -> str:
    """Validate a file to send; returns a content type. Raises MediaError with a readable reason."""
    if not path.is_file():
        raise MediaError(f"{path} is not a file")
    size = path.stat().st_size
    if size == 0:
        raise MediaError("the file is empty")
    if size > UPLOAD_LIMIT:
        raise MediaError(f"{size / 1048576:.1f} MB is over Discord's 10 MB upload limit")
    with path.open("rb") as fh:
        head = fh.read(16)
    kind = sniff(head)
    return {"png": "image/png", "jpeg": "image/jpeg", "gif": "image/gif", "webp": "image/webp"}.get(
        kind or "", "application/octet-stream")


# ---------------------------------------------------------------------------- cache
def default_cache_dir(environ: Mapping[str, str] | None = None) -> Path:
    env = os.environ if environ is None else environ
    base = env.get("XDG_CACHE_HOME") or str(Path.home() / ".cache")
    return Path(base) / "xx-kaori" / "media"


Fetcher = Callable[[str], Awaitable[bytes]]


@dataclass
class MediaCache:
    """Downloads in the background (max ``concurrency`` at once), de-duplicates in-flight
    requests, keeps bytes on disk and decoded frames in a small memory LRU."""

    fetcher: Fetcher
    directory: Path | None = None
    concurrency: int = 3
    max_disk_bytes: int = 200 * 1024 * 1024
    memory_items: int = 64
    _inflight: dict[str, asyncio.Future] = field(default_factory=dict)
    _decoded: dict[str, Decoded] = field(default_factory=dict)
    _errors: dict[str, str] = field(default_factory=dict)
    _sem: asyncio.Semaphore | None = None

    def key(self, url: str) -> str:
        return hashlib.sha256(url.encode()).hexdigest()[:40]

    def path_for(self, url: str) -> Path | None:
        return self.directory / self.key(url) if self.directory else None

    def cached(self, url: str) -> Decoded | None:
        d = self._decoded.get(url)
        if d is not None:  # refresh LRU position
            self._decoded.pop(url)
            self._decoded[url] = d
        return d

    def error(self, url: str) -> str | None:
        return self._errors.get(url)

    async def get(self, url: str) -> Decoded:
        if url in self._decoded:
            return self.cached(url)  # type: ignore[return-value]
        if url in self._inflight:
            return await asyncio.shield(self._inflight[url])
        fut: asyncio.Future = asyncio.get_running_loop().create_future()
        self._inflight[url] = fut
        try:
            data = await self._bytes(url)
            decoded = await asyncio.to_thread(decode, data)
            self._decoded[url] = decoded
            while len(self._decoded) > self.memory_items:
                self._decoded.pop(next(iter(self._decoded)))
            self._errors.pop(url, None)
            fut.set_result(decoded)
            return decoded
        except BaseException as exc:
            self._errors[url] = str(exc) or exc.__class__.__name__
            if not fut.done():
                fut.set_exception(exc if isinstance(exc, Exception) else MediaError("cancelled"))
                fut.exception()  # mark retrieved
            raise
        finally:
            self._inflight.pop(url, None)

    async def raw(self, url: str) -> bytes:
        return await self._bytes(url)

    async def _bytes(self, url: str) -> bytes:
        path = self.path_for(url)
        if path is not None and path.is_file():
            os.utime(path)
            return await asyncio.to_thread(path.read_bytes)
        if self._sem is None:
            self._sem = asyncio.Semaphore(self.concurrency)
        async with self._sem:
            data = await self.fetcher(url)
        if len(data) > MAX_BYTES:
            raise MediaError("image too large")
        if path is not None:
            await asyncio.to_thread(self._store, path, data)
        return data

    def _store(self, path: Path, data: bytes) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        os.chmod(path.parent, 0o700)
        tmp = path.with_suffix(".tmp")
        tmp.write_bytes(data)
        os.replace(tmp, path)
        self.prune()

    def prune(self) -> None:
        if self.directory is None or not self.directory.is_dir():
            return
        files = sorted((p for p in self.directory.iterdir() if p.is_file()), key=lambda p: p.stat().st_mtime)
        total = sum(p.stat().st_size for p in files)
        while files and total > self.max_disk_bytes:
            victim = files.pop(0)
            total -= victim.stat().st_size
            victim.unlink(missing_ok=True)


def demo_image(seed: int = 0, size: tuple[int, int] = (96, 64), frames: int = 1) -> bytes:
    """Generated PNG/GIF used by the offline demo (no network needed)."""
    out = []
    w, h = size
    for f in range(frames):
        img = Image.new("RGB", size)
        px = img.load()
        for y in range(h):
            for x in range(w):
                px[x, y] = ((x * 255 // w + seed * 40 + f * 20) % 256, (y * 255 // h + f * 30) % 256,
                            (128 + seed * 60 + (x + y + f * 6) * 2) % 256)
        out.append(img)
    buf = io.BytesIO()
    if frames > 1:
        out[0].save(buf, format="GIF", save_all=True, append_images=out[1:], duration=90, loop=0)
    else:
        out[0].save(buf, format="PNG")
    return buf.getvalue()


def now() -> float:
    return time.monotonic()
