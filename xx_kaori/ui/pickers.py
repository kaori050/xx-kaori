"""Small dialogs: text prompt, image file picker, GIF picker."""

from __future__ import annotations

import asyncio
from pathlib import Path
from typing import Any, Iterable

from rich.text import Text
from textual import on, work
from textual.app import ComposeResult
from textual.binding import Binding
from textual.containers import Horizontal, Vertical
from textual.screen import ModalScreen
from textual.widgets import DirectoryTree, Input, OptionList, Static
from textual.widgets.option_list import Option

from ..models import IMAGE_EXTS


class PromptScreen(ModalScreen[str | None]):
    BINDINGS = [Binding("escape", "cancel", "Cancel")]

    def __init__(self, title: str, placeholder: str = "", value: str = "", password: bool = False) -> None:
        super().__init__()
        self.title_text, self.placeholder, self.value, self.password = title, placeholder, value, password

    def compose(self) -> ComposeResult:
        with Vertical(classes="dialog small-dialog"):
            yield Static(Text(self.title_text, style="bold"))
            yield Input(self.value, placeholder=self.placeholder, password=self.password, id="prompt-input")
            yield Static(Text("Enter = OK · Esc = cancel", style="italic"))

    def on_mount(self) -> None:
        self.call_after_refresh(lambda: self.query_one("#prompt-input", Input).focus())

    @on(Input.Submitted, "#prompt-input")
    def _ok(self, event: Input.Submitted) -> None:
        event.stop()
        self.dismiss(event.value)

    def action_cancel(self) -> None:
        self.dismiss(None)


class ImageTree(DirectoryTree):
    def filter_paths(self, paths: Iterable[Path]) -> Iterable[Path]:
        return [p for p in paths if not p.name.startswith(".")
                and (p.is_dir() or p.suffix.lower() in IMAGE_EXTS)]


class FilePickerScreen(ModalScreen[Path | None]):
    """Pick an image/GIF to send: browse with ↑/↓/Enter or type/paste a path."""

    BINDINGS = [Binding("escape", "cancel", "Cancel")]

    def __init__(self, start: Path | None = None) -> None:
        super().__init__()
        self.start = start if start and start.is_dir() else Path.home()

    def compose(self) -> ComposeResult:
        with Vertical(classes="dialog picker-dialog"):
            yield Static(Text("Attach an image or GIF", style="bold"))
            yield Input(placeholder="type or paste a path (Enter) — or browse below", id="file-path")
            yield ImageTree(str(self.start), id="file-tree")
            yield Static("", id="file-status")
            yield Static(Text("↑/↓ move · Enter open folder / pick file · Tab switch · Esc cancel", style="italic"))

    def on_mount(self) -> None:
        self.call_after_refresh(lambda: self.query_one("#file-tree").focus())

    def _pick(self, raw: str) -> None:
        path = Path(raw.strip().strip("'\"")).expanduser()
        if not path.is_file():
            self.query_one("#file-status", Static).update(Text(f"not a file: {path}", style="bold red"))
            return
        if path.suffix.lower() not in IMAGE_EXTS:
            self.query_one("#file-status", Static).update(Text("only PNG / JPG / GIF / WebP", style="bold red"))
            return
        self.dismiss(path)

    @on(Input.Submitted, "#file-path")
    def _typed(self, event: Input.Submitted) -> None:
        event.stop()
        self._pick(event.value)

    @on(DirectoryTree.FileSelected)
    def _selected(self, event: DirectoryTree.FileSelected) -> None:
        self._pick(str(event.path))

    def action_cancel(self) -> None:
        self.dismiss(None)


class GifPickerScreen(ModalScreen[tuple[str, Any] | None]):
    """Search GIFs (via API_BASE_URL/gifs/search) + your local GIF folder.
    Returns ("url", link) or ("file", Path)."""

    BINDINGS = [Binding("escape", "cancel", "Cancel")]

    def __init__(self, local_dir: Path | None) -> None:
        super().__init__()
        self.local_dir = local_dir
        self.results: list[tuple[str, Any, str]] = []  # (label, value, preview url)

    def compose(self) -> ComposeResult:
        with Vertical(classes="dialog picker-dialog"):
            yield Static(Text("Send a GIF", style="bold"))
            yield Input(placeholder="search GIFs (empty = trending + your folder)", id="gif-query")
            with Horizontal(id="gif-row"):
                yield OptionList(id="gif-list")
                yield Static("", id="gif-preview")
            yield Static("", id="gif-status")
            yield Static(Text("type to search · ↓ to the list · Enter sends · Esc cancels", style="italic"))

    def on_mount(self) -> None:
        self.call_after_refresh(lambda: self.query_one("#gif-query", Input).focus())
        self.search("")

    def _local(self, q: str) -> list[tuple[str, Any, str]]:
        if not self.local_dir or not self.local_dir.is_dir():
            return []
        files = sorted(p for p in self.local_dir.iterdir() if p.suffix.lower() in (".gif", ".webp", ".png"))
        return [(f"📁 {p.stem}", ("file", p), "") for p in files if not q or q.lower() in p.stem.lower()][:30]

    @work(exclusive=True, group="gif-search", exit_on_error=False)
    async def search(self, query: str) -> None:
        await asyncio.sleep(0.25)  # debounce typing
        status = self.query_one("#gif-status", Static)
        remote: list[tuple[str, Any, str]] = []
        search = getattr(self.app, "gif_search", None)
        if search is not None:
            status.update("searching…")
            try:
                remote = [(g.title, ("url", g.url), g.preview) for g in await search(query)]
                status.update("")
            except Exception as exc:
                status.update(Text(f"GIF search unavailable: {exc}", style="italic"))
        self.results = self._local(query) + remote
        ol = self.query_one("#gif-list", OptionList)
        ol.clear_options()
        if not self.results:
            ol.add_option(Option("no GIFs found", id="none", disabled=True))
            return
        ol.add_options(Option(label, id=str(i)) for i, (label, _, _) in enumerate(self.results))
        ol.highlighted = 0

    @on(Input.Changed, "#gif-query")
    def _changed(self, event: Input.Changed) -> None:
        self.search(event.value)

    @on(Input.Submitted, "#gif-query")
    def _to_list(self, event: Input.Submitted) -> None:
        event.stop()
        self.query_one("#gif-list", OptionList).focus()

    @on(OptionList.OptionHighlighted, "#gif-list")
    def _preview(self, event: OptionList.OptionHighlighted) -> None:
        if not event.option.id or event.option.id == "none":
            return
        _, value, preview = self.results[int(event.option.id)]
        hook = getattr(self.app, "preview_hook", None)
        box = self.query_one("#gif-preview", Static)
        if hook is None:
            return
        if value[0] == "file":
            box.update(hook(f"file://{value[1]}", box))
        elif preview:
            box.update(hook(preview, box))

    @on(OptionList.OptionSelected, "#gif-list")
    def _chosen(self, event: OptionList.OptionSelected) -> None:
        if event.option.id and event.option.id != "none":
            self.dismiss(self.results[int(event.option.id)][1])

    def action_cancel(self) -> None:
        self.dismiss(None)
