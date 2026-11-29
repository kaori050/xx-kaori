"""Full-screen image / GIF viewer.

Space = pause/play · ←/→ = previous/next frame · H = high quality (Kitty / iTerm2 /
Sixel graphics, when the terminal supports it) · O = open the original in a browser /
external viewer · Esc / Q = back.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

from rich.text import Text
from textual.app import ComposeResult
from textual.binding import Binding
from textual.containers import Vertical
from textual.screen import Screen
from textual.widgets import Static

from ..captcha import browser_command, open_in_browser
from ..media import Decoded, HalfBlockImage, ascii_art, detect_graphics, graphics_escape
from ..models import Media


class MediaViewer(Screen[None]):
    BINDINGS = [
        Binding("escape,q", "app.pop_screen", "Back"),
        Binding("space", "toggle", "Pause/Play"),
        Binding("left", "step(-1)", "Prev frame"),
        Binding("right", "step(1)", "Next frame"),
        Binding("h", "high_quality", "High quality"),
        Binding("o", "open_external", "Open original"),
    ]

    def __init__(self, media: Media, decoded: Decoded, mode: str = "auto", autoplay: bool = True,
                 local_file: Path | None = None) -> None:
        super().__init__()
        self.media = media
        self.decoded = decoded
        self.mode = mode
        self.playing = autoplay and decoded.animated
        self.frame = 0
        self.local_file = local_file
        self._timer = None

    def compose(self) -> ComposeResult:
        with Vertical(id="viewer-box"):
            yield Static("", id="viewer-image")
            yield Static("", id="viewer-info")

    def on_mount(self) -> None:
        self._draw()
        if self.decoded.animated:
            self._schedule()

    def on_resize(self) -> None:
        self._draw()

    def _schedule(self) -> None:
        if self._timer is not None:
            self._timer.stop()
        delay = self.decoded.durations[self.frame % len(self.decoded.durations)]
        self._timer = self.set_timer(delay, self._tick)

    def _tick(self) -> None:
        if self.playing:
            self.frame = (self.frame + 1) % len(self.decoded.frames)
            self._draw()
        self._schedule()

    def _draw(self) -> None:
        cols = max(10, self.size.width - 2)
        rows = max(4, self.size.height - 4)
        img = self.decoded.frames[self.frame % len(self.decoded.frames)]
        box = self.query_one("#viewer-image", Static)
        box.update(Text(ascii_art(img, cols, rows)) if self.mode == "ascii" else HalfBlockImage(img, cols, rows))
        d = self.decoded
        state = ""
        if d.animated:
            state = f"  frame {self.frame + 1}/{len(d.frames)} {'▶ playing' if self.playing else '⏸ paused'}"
        proto = detect_graphics()
        hq = f"[H] high quality ({proto})  " if proto else ""
        info = (f"{self.media.filename or self.media.url}  {d.width}×{d.height} {d.format.upper()}{state}\n"
                f"[Space] pause/play  [←/→] frame  {hq}[O] open original  [Esc] back")
        self.query_one("#viewer-info", Static).update(Text(info))

    def action_toggle(self) -> None:
        if self.decoded.animated:
            self.playing = not self.playing
            self._draw()

    def action_step(self, delta: int) -> None:
        if self.decoded.animated:
            self.playing = False
            self.frame = (self.frame + delta) % len(self.decoded.frames)
            self._draw()

    def action_high_quality(self) -> None:
        proto = detect_graphics()
        if proto is None:
            self.notify("this terminal has no graphics protocol (Kitty / iTerm2 / Sixel) — "
                        "half-block view is the best it can do", severity="warning")
            return
        img = self.decoded.frames[self.frame % len(self.decoded.frames)]
        cols, rows = max(10, self.app.size.width - 2), max(4, self.app.size.height - 3)
        escape = graphics_escape(proto, img, cols, rows)
        with self.app.suspend():
            sys.stdout.write("\x1b[2J\x1b[H" + escape + f"\n\n{self.media.filename}  — press Enter to go back")
            sys.stdout.flush()
            try:
                input()
            except EOFError:
                pass

    def action_open_external(self) -> None:
        if self.local_file is not None and self.local_file.is_file():
            cmd = browser_command(str(self.local_file))
            if cmd and (sys.platform == "darwin" or os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
                try:
                    subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                     start_new_session=True)
                    self.notify("opened in an external viewer")
                    return
                except OSError:
                    pass
        if self.media.url.startswith("https://") and open_in_browser(self.media.url):
            self.notify("opened in your browser")
            return
        self.app.copy_to_clipboard(self.media.url)
        self.notify(f"no graphical session here — link copied: {self.media.url[:80]}")
