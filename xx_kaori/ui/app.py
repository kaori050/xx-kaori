"""Main TUI: servers | channels | messages + composer, plus all local perks."""

from __future__ import annotations

import asyncio
import logging
import re
import time
from datetime import datetime
from pathlib import Path
from typing import Any

from rich.text import Text
from textual import on, work
from textual.app import App, ComposeResult
from textual.binding import Binding
from textual.containers import Horizontal, Vertical
from textual.screen import ModalScreen
from textual.widgets import Input, ListView

from .. import fonts
from ..fonts import console_mode_active
from ..auth import SessionStore, remote_logout
from ..captcha import CaptchaChallenge, CaptchaSolution
from ..config import Config, ConfigError
from ..config_writer import set_value
from ..emotes import EmoteBook
from ..funcrypt import CipherSession, FunCryptError, mask_key, parse_spec
from ..models import DM_GUILD_ID, Channel, Guild, Member, Message, Profile, Reaction, User, sort_channels
from ..net.backend import AuthError, Backend, DiscordBackend, Event
from ..notify import LEVELS, Notifier
from ..perks import BADGE_STYLES, DISCORD_LIMIT, Badge, PerkSettings, parse_badge, split_message
from ..privacy import GUARD
from ..search import parse_query, search_channels, search_messages, snippet
from ..store import Store
from ..themes import THEME_ORDER, THEME_PREFIX, Palette, build_palettes, css_variables, next_theme, to_textual_theme
from .render import MessageRenderer
from pathlib import Path as _Path

from rich.console import RenderableType

from .. import media as media_mod
from ..funcrypt import Spec
from ..media import MediaCache, MediaError
from ..models import IMAGE_EXTS, Media, VoiceState
from ..voice import VoiceRoster, VoiceSession, detect_audio, state_icons
from .accounts_screen import AccountsScreen
from .captcha_screen import CaptchaScreen
from .media_viewer import MediaViewer
from .pickers import FilePickerScreen, GifPickerScreen, PromptScreen
from .settings_screen import SettingsScreen
from .login import LoginScreen
from .screens import HelpScreen, PickerScreen
from .widgets import (
    ChannelItem, ChannelList, ComposerInput, GuildItem, HintBar, MemberList, MessageLog, StatusBar, TopBar,
    TypingBar, VoicePanel,
)

log = logging.getLogger(__name__)

HINT = (
    "F1 help · Ctrl+K message (reply/edit/delete/react) · Ctrl+U members · Ctrl+P go to · Ctrl+F find · "
    "F12 account · F2 theme · F10 font"
)
PRESENCE_CHOICES = ("online", "idle", "dnd", "invisible")
TYPING_SHOW_SECONDS = 9.0
TYPING_SEND_EVERY = 8.0
MEMBERS_MIN_WIDTH = 120  # hide the member list below this
# Bindings that stay active while a dialog is open; everything else is ignored there.
MODAL_SAFE_ACTIONS = {"quit", "help", "cycle_theme", "set_theme", "cycle_font", "toggle_anim", "toggle_bell"}
LOGIN_SAFE_ACTIONS = {"quit", "cycle_theme", "set_theme", "cycle_font"}
NARROW_WIDTH = 100     # hide the server column below this
TINY_WIDTH = 70        # hide the channel column too
DEFAULT_QUICK_REACTIONS = [":fire:", ":skull:", ":joy:", ":thumbsup:", ":eyes:", ":heart:"]
ENCRYPTED_CHUNK_LIMIT = 1400  # leaves room for tag + base64 growth
MACRO_VAR_RE = re.compile(r"\{(me|channel|guild|time|date|extra)\}")


class KaoriApp(App[None]):
    CSS_PATH = Path(__file__).with_name("app.tcss")
    TITLE = "XX Kaori"
    ENABLE_COMMAND_PALETTE = False

    BINDINGS = [
        Binding("f1", "help", "Help", priority=True),
        Binding("f2", "cycle_theme", "Theme", priority=True),
        Binding("ctrl+t", "cycle_theme", "Theme", show=False, priority=True),
        Binding("f3", "macros", "Macros", show=False, priority=True),
        Binding("f4", "stickers", "Stickers", show=False, priority=True),
        Binding("f5", "attach", "Attach file", show=False, priority=True),
        Binding("f6", "gif", "GIF", show=False, priority=True),
        Binding("f7", "settings", "Settings", show=False, priority=True),
        # plain letters: only when you're not typing in an input field
        Binding("s", "settings", "Settings", show=False),
        Binding("a", "accounts", "Accounts", show=False),
        Binding("v", "voice", "Voice", show=False),
        Binding("f", "find_prompt", "Find", show=False),
        Binding("question_mark", "help", "Help", show=False),
        Binding("g", "gif", "GIF", show=False),
        Binding("u", "attach", "Attach", show=False),
        Binding("i", "focus('composer')", "Write", show=False),
        Binding("slash", "command_prompt", "Command", show=False),
        Binding("m", "voice_mute", "Mic", show=False),
        Binding("d", "voice_deaf", "Sound", show=False),
        Binding("p", "voice_ptt", "PTT", show=False),
        Binding("l", "voice_leave", "Leave voice", show=False),
        Binding("f8", "toggle_anim", "Animation", show=False, priority=True),
        Binding("f9", "toggle_bell", "Bell", show=False, priority=True),
        Binding("f10", "cycle_font", "Font", show=False, priority=True),
        Binding("ctrl+o", "cycle_font", "Font", show=False, priority=True),
        Binding("ctrl+k", "pick_message", "Message actions", show=False, priority=True),
        Binding("ctrl+f", "find_prompt", "Find", show=False, priority=True),
        Binding("ctrl+p", "goto_channel", "Go to", show=False, priority=True),
        Binding("ctrl+b", "saved", "Saved", show=False, priority=True),
        Binding("ctrl+u", "toggle_members", "Members", show=False, priority=True),
        Binding("f12", "account", "Account", show=False, priority=True),
        Binding("ctrl+g", "focus('guild-list')", "Servers", show=False, priority=True),
        Binding("ctrl+l", "focus('channel-list')", "Channels", show=False, priority=True),
        Binding("ctrl+e", "focus('composer')", "Input", show=False, priority=True),
        Binding("ctrl+q", "quit", "Quit", priority=True),
    ]

    def __init__(
        self,
        cfg: Config,
        backend: Backend | None = None,
        store: Store | None = None,
        sessions: SessionStore | None = None,
        backend_factory=None,
        media_dir: _Path | None = None,
    ) -> None:
        """``backend`` given -> use it (demo/tests). Otherwise log in to an account:
        DISCORD_TOKEN / [api].token, else the saved session, else the login screen."""
        self.cfg = cfg
        self.backend: Backend | None = backend
        self.backend_factory = backend_factory or (lambda token: DiscordBackend(cfg, token, self.solve_captcha))
        self._captcha_lock = asyncio.Lock()
        self._input_lock = asyncio.Lock()
        self.captcha_pending: CaptchaChallenge | None = None
        self.media_cache = MediaCache(self._fetch_media, media_dir)
        self._media_requested: set[str] = set()
        self.roster = VoiceRoster()
        self.voice: VoiceSession | None = None
        self._audio = None
        self.sessions = sessions if sessions is not None else SessionStore(None)
        self.offline = bool(getattr(backend, "offline", False))
        self.token: str | None = None
        self.store = store if store is not None else Store(None)
        self.store.on_error = lambda msg: self.notify(msg, severity="error", timeout=8)
        self.palettes: dict[str, Palette] = build_palettes(cfg.theme_overrides)
        self.theme_names = list(THEME_ORDER) + [n for n in self.palettes if n not in THEME_ORDER]
        if cfg.theme not in self.palettes:
            raise ValueError(f"unknown theme {cfg.theme!r}; available: {self.theme_names}")
        self.theme_name = cfg.theme

        # Local perks / emotes / notifications (config first, then persisted overrides).
        self.perks = PerkSettings.from_config(cfg.perks)
        self.emotes = EmoteBook.from_config(cfg.emotes)
        self.notifier = Notifier.from_config(cfg.notify)
        self._apply_stored_preferences()
        self.console_mode = console_mode_active(cfg)
        if self.console_mode:  # plain Linux VT / no-GUI console: ASCII-safe, calm rendering
            if cfg.font_style in ("default", "nerd-icons"):
                cfg.font_style = "retro-ascii"
            self.emotes.style = "ascii"
            self.perks.animate = False
        self.typo = fonts.get_font_style(cfg.font_style)
        self.symbols = self.typo.apply_symbols(cfg.symbols)
        self.quick_reactions = [
            self.emotes.expand(r) for r in cfg.emotes.get("quick_reactions", DEFAULT_QUICK_REACTIONS)
        ]

        super().__init__()
        for name, palette in self.palettes.items():
            self.register_theme(to_textual_theme(name, palette, cfg.border))
        self.theme = THEME_PREFIX + self.theme_name

        self.me: User | None = None
        self.profile: Profile | None = None
        self.status = "starting"
        self.guilds: list[Guild] = []
        self.channels: dict[str, list[Channel]] = {}
        self.channel_index: dict[str, Channel] = {}
        self.messages: dict[str, list[Message]] = {}
        # Live events for channels whose history isn't loaded yet (merged on load).
        self.pending: dict[str, list[Message]] = {}
        self.users: dict[str, User] = {}
        self.unread: set[str] = set()
        self.mentions: set[str] = set()
        self.active_guild: str | None = None
        self.active_channel: Channel | None = None
        self.frame = 0
        self.reply_to: Message | None = None
        self.editing: Message | None = None
        self.typing_now: dict[str, dict[str, tuple[str, float]]] = {}  # channel -> user -> (name, until)
        self._last_typing_sent = 0.0
        self.history_done: set[str] = set()
        self._loading_older = False
        self.show_members = True
        self.member_lists: dict[str, list[Member]] = {}  # channel id -> members

        self.cipher = CipherSession(on_change=self._on_cipher_change)
        self._known_keys: tuple[str, ...] = ()
        self.renderer = MessageRenderer(
            palette=self.palette,
            perks=self.perks,
            emotes=self.emotes,
            decoder=self.cipher.incoming,
            reactions=self.store.reactions,
            is_saved=self.store.is_bookmarked,
            names=lambda uid: self.users[uid].display if uid in self.users else None,
            channel_names=lambda cid: self.channel_index[cid].label if cid in self.channel_index else None,
            lock_symbol=self.symbols.encrypted,
            badges=self.perks.badges,
            typo=self.typo,
            compact=cfg.density == "compact",
            images="ascii" if (self.console_mode and cfg.images == "auto") else cfg.images,
        )
        if cfg.default_encryption != "off":
            key = cfg.default_xor_key if cfg.default_encryption == "xor" else None
            self.cipher.arm(Spec(cfg.default_encryption, key, ""), None)

    def _apply_stored_preferences(self) -> None:
        stored_badges = self.store.get_perk("badges")
        if isinstance(stored_badges, list):
            try:
                self.perks.badges = [parse_badge(b) for b in stored_badges]
            except ValueError:
                pass
        for key in ("status", "banner"):
            value = self.store.get_perk(key)
            if isinstance(value, str):
                setattr(self.perks, key, value)
        anim = self.store.get_setting("animate")
        if isinstance(anim, bool):
            self.perks.animate = anim
        bell = self.store.get_setting("bell")
        if isinstance(bell, bool):
            self.notifier.bell = bell
        level = self.store.get_setting("notify")
        if level in LEVELS:
            self.notifier.level = level
        keywords = self.store.get_setting("keywords")
        if isinstance(keywords, list):
            self.notifier.keywords = [str(k).lower() for k in keywords]

    # ------------------------------------------------------------- screens
    @property
    def main(self):
        """The main chat screen. ``App.query`` would search the *active* screen, which is
        a dialog while one is open (or nothing during shutdown)."""
        return self.screen_stack[0] if self.screen_stack else self.screen

    @property
    def ui_ready(self) -> bool:
        return self.is_mounted and bool(self.screen_stack) and bool(self.main.query(TopBar))

    # ------------------------------------------------------------- theming
    def get_theme_variable_defaults(self) -> dict[str, str]:
        return css_variables(self.palettes[self.theme_name], self.cfg.border)

    @property
    def palette(self) -> Palette:
        return self.palettes[self.theme_name]

    def apply_theme(self, name: str) -> None:
        if name not in self.palettes:
            self.notify(f"unknown theme {name!r}; try: {', '.join(self.theme_names)}", severity="error")
            return
        self.theme_name = name
        self.theme = THEME_PREFIX + name
        self.renderer.palette = self.palette
        self._rerender_messages()
        self._refresh_bars()
        self.persist("ui", "theme", name)

    # ------------------------------------------------------------- fonts
    def apply_font(self, name: str, *, save: bool = True) -> bool:
        try:
            typo = fonts.get_font_style(name)
        except ConfigError as exc:
            self.notify(str(exc), severity="error")
            return False
        self.typo = typo
        self.symbols = typo.apply_symbols(self.cfg.symbols)
        self.renderer.typo = typo
        self.renderer.lock_symbol = self.symbols.encrypted
        for item in self.main.query(GuildItem):
            item.set_symbols(self.symbols)
        for item in self.main.query(ChannelItem):
            item.set_symbols(self.symbols)
        self._refresh_titles()
        self._rerender_messages()
        self._refresh_bars()
        if save:
            self.persist("fonts", "style", typo.name)
        hint = " (terminal needs a Nerd Font: /termfont)" if typo.needs_nerd_font else ""
        self.notify(f"font style: {typo.name}{hint}")
        return True

    def action_cycle_font(self) -> None:
        self.apply_font(fonts.next_font_style(self.typo.name))

    def _refresh_titles(self) -> None:
        if not self.ui_ready:
            return
        self.main.query_one("#guilds").border_title = self.typo.title("Servers")
        guild_title = next((g.name for g in self.guilds if g.id == self.active_guild), None)
        if guild_title is None:
            guild_title = "Direct Messages" if self.active_guild == DM_GUILD_ID else "Channels"
        self.main.query_one("#channels").border_title = self.typo.title(guild_title)
        if self.active_channel is not None:
            c = self.active_channel
            prefix = self.symbols.dm if c.guild_id == DM_GUILD_ID else self.symbols.text_channel
            self.main.query_one("#chat").border_title = f"{prefix} {self.typo.title(c.label)}"
        else:
            self.main.query_one("#chat").border_title = self.typo.title("Messages")
        self._on_cipher_change()

    def on_resize(self, event) -> None:
        if not self.ui_ready:
            return
        self._apply_layout(event.size.width)

    def _apply_layout(self, width: int | None = None) -> None:
        width = width if width is not None else self.size.width
        self.main.query_one("#guilds").display = width >= NARROW_WIDTH
        self.main.query_one("#channels").display = width >= TINY_WIDTH
        self.main.query_one("#members").display = self.show_members and width >= MEMBERS_MIN_WIDTH

    def check_action(self, action: str, parameters: tuple[object, ...]) -> bool | None:
        # Global shortcuts must not stack dialogs (e.g. Ctrl+K inside a picker).
        if isinstance(self.screen, (LoginScreen, CaptchaScreen)):
            return action in LOGIN_SAFE_ACTIONS
        if isinstance(self.screen, ModalScreen) and action not in MODAL_SAFE_ACTIONS:
            return False
        return True

    def persist(self, section: str, key: str, value: str | int | float | bool) -> None:
        """Write a setting back to config.toml (keeps comments). Silent no-op without a path."""
        if not self.cfg.config_path:
            return
        try:
            set_value(Path(self.cfg.config_path), section, key, value)
        except (OSError, ConfigError) as exc:
            self.notify(f"could not save to config: {exc}", severity="error")

    def action_cycle_theme(self) -> None:
        self.apply_theme(next_theme(self.theme_name, self.theme_names))

    def action_set_theme(self, name: str) -> None:
        self.apply_theme(name)

    def action_focus(self, widget_id: str) -> None:
        self.main.query_one(f"#{widget_id}").focus()

    # ------------------------------------------------------------- layout
    def compose(self) -> ComposeResult:
        yield TopBar(id="topbar")
        with Horizontal(id="body"):
            with Vertical(id="guilds", classes="pane") as guilds:
                guilds.border_title = "Servers"
                yield ListView(id="guild-list")
            with Vertical(id="channels", classes="pane") as channels:
                channels.border_title = "Channels"
                yield ChannelList(id="channel-list")
            with Vertical(id="chat", classes="pane") as chat:
                chat.border_title = "Messages"
                yield MessageLog(self.renderer, self.media_view, id="messages")
                yield TypingBar(id="typing")
                yield ComposerInput(placeholder="Message… (F1 / /help for commands)", id="composer")
            with Vertical(id="members", classes="pane") as members:
                members.border_title = "Members"
                yield MemberList(id="member-list")
        yield VoicePanel(id="voice-panel")
        yield HintBar(id="hints")
        yield StatusBar(id="statusbar")

    def on_mount(self) -> None:
        self._refresh_titles()
        self._refresh_bars()
        self.set_interval(self.perks.animation_interval, self._tick)
        self.set_interval(1.0, self._expire_typing)
        self._apply_layout()
        self.main.query_one(VoicePanel).display = False
        self.watch(self.main, "focused", lambda *_: self._refresh_hints(), init=False)
        self.main.query_one("#composer", Input).focus()
        if self.store.load_error:
            self.log_view.system(self.store.load_error, error=True)
        if self.backend is not None:
            self.startup()
            return
        token = self.cfg.token or (self.sessions.current.token if self.sessions.current else "")
        if token:
            self.connect(token)
        else:
            self.show_login()

    # ------------------------------------------------------------- on-screen key hints
    def _refresh_hints(self) -> None:
        if not self.ui_ready:
            return
        focused = self.main.focused
        fid = getattr(focused, "id", None)
        if fid == "composer":
            hints = [("Enter", "Send"), ("Esc", "Messages"), ("F5", "Attach"), ("F6", "GIF"), ("↑", "History"),
                     ("Tab", "Panels")]
        elif fid == "messages":
            hints = [("↑↓", "Select"), ("Enter", "Actions"), ("R", "Reply"), ("E", "Edit"), ("O", "Open media"),
                     ("I", "Write"), ("S", "Settings"), ("A", "Accounts"), ("F", "Find"), ("?", "Help")]
        elif fid == "channel-list":
            hints = [("↑↓", "Move"), ("Enter", "Open / join voice"), ("R", "Mark read"), ("Tab", "Panels"),
                     ("S", "Settings"), ("A", "Accounts"), ("V", "Voice"), ("?", "Help")]
        else:
            hints = [("Tab", "Panels"), ("Enter", "Open"), ("S", "Settings"), ("A", "Accounts"), ("V", "Voice"),
                     ("F", "Find"), ("?", "Help")]
        if self.voice is not None and fid != "composer":
            hints += [("M", "Mic"), ("D", "Sound"), ("L", "Leave")]
        self.main.query_one(HintBar).show_hints(hints, self.palette)

    def on_descendant_focus(self, event) -> None:
        self._refresh_hints()

    def action_command_prompt(self) -> None:
        composer = self.main.query_one("#composer", Input)
        composer.value = "/"
        composer.cursor_position = 1
        composer.focus()

    # ------------------------------------------------------------- images & GIFs
    async def _fetch_media(self, url: str) -> bytes:
        if url.startswith("file://"):
            path = _Path(url[7:])
            if path.suffix.lower() in IMAGE_EXTS and path.is_file():
                return await asyncio.to_thread(path.read_bytes)
            raise MediaError("not a local image")
        if self.backend is None:
            raise MediaError("not connected")
        return await self.backend.fetch_media(url)

    def _preview_size(self) -> tuple[int, int]:
        cols = max(16, min(48, self.renderer.width - 6))
        return cols, (5 if self.renderer.compact else 8)

    def media_view(self, m: Media) -> RenderableType:
        """Renderable for an inline preview; starts a background download when needed."""
        p = self.palette
        kind = "GIF" if m.is_gif else "image"
        if self.renderer.images == "hide":
            return Text(f"[{kind} hidden — O opens it]", style=p.muted)
        decoded = self.media_cache.cached(m.fetch_url)
        if decoded is not None:
            cols, rows = self._preview_size()
            body = media_mod.preview(decoded, self.renderer.images, cols, rows)
            caption = Text(f"{kind} {m.filename}  " + ("▶ O plays it" if decoded.animated else "O opens it"),
                           style=p.muted)
            from rich.console import Group

            return Group(body, caption)
        err = self.media_cache.error(m.fetch_url)
        if err:
            return Text(f"[{kind} unavailable: {err[:60]} — O opens the link]", style=p.muted)
        self._load_media(m.fetch_url)
        return Text(f"⏳ loading {kind}…", style=p.muted)

    def _load_media(self, url: str, box=None, ) -> None:
        if url in self._media_requested and box is None:
            return
        self._media_requested.add(url)

        async def job() -> None:
            try:
                await self.media_cache.get(url)
            except Exception as exc:
                log.info("media %s failed: %s", url[:60], exc)
            if self.ui_ready:
                self.log_view.refresh_media(url)
                if box is not None and box.is_attached:
                    box.update(self.preview_hook(url, None))

        self.run_worker(job(), group="media", exit_on_error=False)

    def preview_hook(self, url: str, box) -> RenderableType:
        """Preview for pickers (GIF search results, local GIFs)."""
        decoded = self.media_cache.cached(url)
        if decoded is not None:
            return media_mod.preview(decoded, self.renderer.images, 30, 8)
        err = self.media_cache.error(url)
        if err:
            return Text(f"(no preview: {err[:40]})")
        if box is not None:
            self._load_media(url, box)
        return Text("⏳ loading preview…")

    async def open_media(self, msg: Message, index: int = 0) -> None:
        if not msg.media:
            self.notify("this message has no image or GIF")
            return
        m = msg.media[min(index, len(msg.media) - 1)]
        try:
            decoded = await self.media_cache.get(m.fetch_url)
        except Exception as exc:
            self.notify(f"can't show it here ({exc}) — opening the link instead", severity="warning")
            from ..captcha import open_in_browser

            if not open_in_browser(m.url):
                self.copy_to_clipboard(m.url)
                self.notify(f"link copied: {m.url[:80]}")
            return
        local = self.media_cache.path_for(m.fetch_url)
        if m.fetch_url.startswith("file://"):
            local = _Path(m.fetch_url[7:])
        mode = "ascii" if self.console_mode or self.renderer.images == "ascii" else "auto"
        self.push_screen(MediaViewer(m, decoded, mode, self.cfg.gif_autoplay, local))

    def on_message_log_action(self, event: MessageLog.Action) -> None:
        msg, action = event.message, event.action
        if action == "reply":
            self.start_reply(msg)
        elif action == "edit":
            self.start_edit(msg)
        elif action == "delete":
            self.confirm_delete(msg)
        elif action == "open":
            self.run_worker(self.open_media(msg), exit_on_error=False)
        elif action == "copy":
            self._message_action(msg, ("copy", None))
        elif action == "bookmark":
            self._message_action(msg, ("save", None))

    @on(ListView.Selected, "#messages")
    def _message_selected(self, event: ListView.Selected) -> None:
        entry = getattr(event.item, "entry", None)
        if entry is not None and entry.msg is not None:
            self._message_chosen(entry.msg)

    async def gif_search(self, query: str):
        if self.backend is None:
            return []
        return await self.backend.search_gifs(query)

    def _gif_dir(self) -> _Path:
        if self.cfg.gif_dir:
            return _Path(self.cfg.gif_dir).expanduser()
        import os as _os

        base = _os.environ.get("XDG_DATA_HOME") or str(_Path.home() / ".local" / "share")
        return _Path(base) / "xx-kaori" / "gifs"

    def action_attach(self) -> None:
        if self.active_channel is None:
            self.notify("open a channel first", severity="warning")
            return
        self.push_screen(FilePickerScreen(_Path.cwd()),
                         lambda path: self.run_worker(self.send_files([path]), exit_on_error=False) if path else None)

    def action_gif(self) -> None:
        if self.active_channel is None:
            self.notify("open a channel first", severity="warning")
            return

        def chosen(choice) -> None:
            if not choice:
                return
            kind, value = choice
            if kind == "url":
                self.run_worker(self.send_text(value, raw=True), exit_on_error=False)
            else:
                self.run_worker(self.send_files([value]), exit_on_error=False)

        self.push_screen(GifPickerScreen(self._gif_dir()), chosen)

    @staticmethod
    def _dropped_file(text: str) -> _Path | None:
        """A pasted / drag-and-dropped image path (terminals paste the path as text)."""
        raw = text.strip().strip("'\"").replace("\\ ", " ")
        if not raw.startswith(("/", "~", "./")) or "\n" in raw:
            return None
        path = _Path(raw).expanduser()
        return path if path.suffix.lower() in IMAGE_EXTS and path.is_file() else None

    async def send_files(self, paths: list[_Path], caption: str = "") -> None:
        if self.active_channel is None or self.backend is None:
            self.notify("open a channel first", severity="warning")
            return
        try:
            for p in paths:
                media_mod.check_upload(p)
        except MediaError as exc:
            self.log_view.system(f"not sent: {exc}", error=True)
            return
        composer = self.main.query_one("#composer", Input)
        if not caption and composer.value and not composer.value.startswith("/"):
            caption, composer.value = composer.value, ""
        reply_id = self.reply_to.id if self.reply_to is not None else None
        self.notify(f"uploading {', '.join(p.name for p in paths)}…")
        try:
            msg = await self.backend.send(self.active_channel.id, caption, reply_id, files=paths)
        except Exception as exc:
            self.log_view.system(f"upload failed: {exc}", error=True)
            return
        if reply_id:
            self.reply_to = None
            self._refresh_compose_mode()
        self._add_message(msg)

    # ------------------------------------------------------------- voice
    @property
    def audio(self):
        if self._audio is None:
            self._audio = detect_audio()
        return self._audio

    def _voice_names(self, channel_id: str) -> list[str]:
        ascii_only = self.console_mode or self.typo.name == "retro-ascii"
        out = []
        for s in self.roster.in_channel(channel_id):
            name = s.name or (self.users[s.user_id].display if s.user_id in self.users else s.user_id)
            icons = state_icons(s, ascii_only)
            out.append(f"{name} {icons}".rstrip())
        return out

    def _refresh_voice(self) -> None:
        if not self.ui_ready:
            return
        for item in self.main.query(ChannelItem):
            if item.channel.is_voice:
                item.set_voice(self._voice_names(item.channel.id))
        members = self._voice_names(self.voice.channel_id) if self.voice else []
        self.main.query_one(VoicePanel).show_session(self.voice, members, self.palette)
        self._refresh_hints()

    async def join_voice(self, channel: Channel) -> None:
        if self.backend is None:
            return
        if self.voice is not None and self.voice.channel_id == channel.id:
            self.notify(f"already in {channel.label}")
            return
        session = VoiceSession(channel.guild_id, channel.id, channel.label,
                               activation=self.cfg.voice_activation, detail=self.audio.reason())
        try:
            await self.backend.voice_join(channel.guild_id, channel.id, session.self_mute, session.self_deaf)
        except Exception as exc:
            self.notify(f"can't join voice: {exc}", severity="error")
            return
        session.status = "monitoring"
        self.voice = session
        if self.me is not None:
            self.roster.update(VoiceState(self.me.id, channel.id, channel.guild_id, session.self_mute,
                                          session.self_deaf, name=self.me.display))
        self._refresh_voice()
        self.notify(f"joined {channel.label} in monitoring mode ({self.audio.reason()})", timeout=6)

    def action_voice(self) -> None:
        if self.voice is not None:
            items = [("🎙 Toggle microphone [M]", "mute"), ("🔇 Toggle sound [D]", "deaf"),
                     ("⇄ Voice activity / push-to-talk [P]", "ptt"), ("⎋ Leave voice [L]", "leave")]
            self.push_screen(PickerScreen(f"Voice: {self.voice.channel_name} — {self.voice.detail}", items,
                                          filterable=False),
                             lambda c: getattr(self, f"action_voice_{c}")() if c else None)
            return
        voice_channels = [c for c in self.channel_index.values() if c.is_voice]
        if not voice_channels:
            self.notify("no voice channels here")
            return
        items = [(f"♪ {c.label}" + (f"  ({len(self.roster.in_channel(c.id))})" if self.roster.in_channel(c.id) else ""),
                  c.id) for c in voice_channels]
        self.push_screen(PickerScreen("Join a voice channel", items),
                         lambda cid: self.run_worker(self.join_voice(self.channel_index[cid]), exit_on_error=False)
                         if cid else None)

    async def _push_voice_flags(self) -> None:
        if self.voice is None or self.backend is None:
            return
        try:
            await self.backend.voice_flags(self.voice.guild_id, self.voice.channel_id,
                                           self.voice.self_mute, self.voice.self_deaf)
        except Exception as exc:
            self.notify(f"voice update failed: {exc}", severity="error")
        self._refresh_voice()

    def action_voice_mute(self) -> None:
        if self.voice is None:
            self.notify("not in a voice channel — press V to join one")
            return
        self.voice.toggle_mute()
        if not self.voice.self_mute and not self.audio.transport:
            self.notify("others now see you unmuted, but no audio is sent in monitoring mode", severity="warning")
        self.run_worker(self._push_voice_flags(), exit_on_error=False)

    def action_voice_deaf(self) -> None:
        if self.voice is None:
            self.notify("not in a voice channel — press V to join one")
            return
        self.voice.toggle_deaf()
        self.run_worker(self._push_voice_flags(), exit_on_error=False)

    def action_voice_ptt(self) -> None:
        if self.voice is None:
            self.notify("not in a voice channel — press V to join one")
            return
        self.voice.toggle_activation()
        self.cfg.voice_activation = self.voice.activation
        self.persist("voice", "activation", self.voice.activation)
        self._refresh_voice()

    def action_voice_leave(self) -> None:
        if self.voice is None:
            self.notify("not in a voice channel")
            return
        session, self.voice = self.voice, None
        if self.me is not None:
            self.roster.update(VoiceState(self.me.id, None, session.guild_id))
        self._refresh_voice()
        if self.backend is not None:
            self.run_worker(self.backend.voice_leave(session.guild_id), exit_on_error=False)
        self.notify(f"left {session.channel_name}")

    def _on_voice_state(self, state: VoiceState) -> None:
        if not state.name and state.user_id in self.users:
            state.name = self.users[state.user_id].display
        self.roster.update(state)
        if self.me is not None and state.user_id == self.me.id and self.voice is not None:
            if state.channel_id is None:
                self.voice = None  # disconnected / kicked
                self.notify("you left the voice channel")
            elif state.channel_id != self.voice.channel_id:
                chan = self.channel_index.get(state.channel_id)
                self.voice.channel_id = state.channel_id
                self.voice.channel_name = chan.label if chan else state.channel_id
        self._refresh_voice()

    # ------------------------------------------------------------- read state
    def action_mark_read(self) -> None:
        lv = self.main.query_one("#channel-list", ListView)
        item = lv.highlighted_child
        if not isinstance(item, ChannelItem) or item.channel.is_category:
            return
        c = item.channel
        self.unread.discard(c.id)
        self.mentions.discard(c.id)
        item.set_unread(False)
        item.set_mention(False)
        self._refresh_guild_mentions()
        last = c.last_message_id or (self.messages.get(c.id) or [None])[-1]
        last_id = last if isinstance(last, str) else getattr(last, "id", None)
        if last_id and self.backend is not None:
            self.run_worker(self.backend.ack(c.id, last_id), exit_on_error=False)
        self.notify(f"marked {c.label} as read")

    # ------------------------------------------------------------- accounts
    def action_accounts(self) -> None:
        if isinstance(self.screen, (AccountsScreen, LoginScreen)):
            return
        status = self.status if self.status in ("online", "idle", "dnd", "invisible") else "online"
        self.push_screen(AccountsScreen(self.sessions, self.me.id if self.me else None, status),
                         self._accounts_result)

    def _accounts_result(self, result: tuple[str, str] | None) -> None:
        if result is None:
            return
        kind, uid = result
        if kind == "switch":
            self.run_worker(self.switch_account(uid), exit_on_error=False)
        elif kind == "add":
            self.run_worker(self.cmd_login(""), exit_on_error=False)
        elif kind == "remove":
            acc = next((a for a in self.sessions.accounts if a.user_id == uid), None)
            if acc is None:
                return
            self.push_screen(
                PickerScreen(f"Remove {acc.handle} from this computer? (the account itself is not touched)",
                             [("✕ Yes, remove it", "yes"), ("Cancel", "no")], filterable=False),
                lambda c: self.run_worker(self.remove_account(uid), exit_on_error=False) if c == "yes" else None)

    async def remove_account(self, user_id: str) -> None:
        active = self.me is not None and self.me.id == user_id
        self.sessions.forget(user_id)
        if not active:
            self.notify("account removed")
            return
        await self.disconnect()
        self.token = None
        nxt = self.sessions.accounts[0] if self.sessions.accounts else None
        if nxt is not None:
            self.sessions.switch(nxt.user_id)
            self.connect(nxt.token)
        else:
            self.show_login("account removed — log in again")

    # ------------------------------------------------------------- settings
    def settings_values(self) -> dict[str, Any]:
        c = self.cfg
        return {
            "theme": self.theme_name, "font": self.typo.name, "density": c.density, "images": c.images,
            "gif_autoplay": c.gif_autoplay, "load_media": c.load_media,
            "default_encryption": c.default_encryption, "default_xor_key": c.default_xor_key,
            "notify_level": self.notifier.level, "bell": self.notifier.bell, "flash": self.notifier.flash,
            "voice_input": c.voice_input, "voice_output": c.voice_output, "voice_volume": c.voice_volume,
            "voice_activation": c.voice_activation, "api_base_url": c.api_base_url,
            "auto_open_captcha_browser": c.auto_open_captcha_browser, "strict_api_only": c.strict_api_only,
        }

    def action_settings(self) -> None:
        if isinstance(self.screen, (SettingsScreen, LoginScreen)):
            return
        audio = self.audio
        note = ("Audio: " + audio.reason() + (f" ({audio.error})" if audio.error else "")
                + ". Device choices are saved for when audio is available.")
        self.push_screen(SettingsScreen(self.settings_values(), (audio.input_devices, audio.output_devices), note))

    def apply_setting(self, name: str, value: Any) -> str | None:
        """Apply one setting now and save it to config.toml. Returns an error message or None."""
        c = self.cfg
        if name == "theme":
            self.apply_theme(value)
        elif name == "font":
            self.apply_font(value)
        elif name == "density":
            c.density = value
            self.renderer.compact = value == "compact"
            self._rerender_messages()
            self.persist("ui", "density", value)
        elif name == "images":
            c.images = value
            self.renderer.images = value
            self._rerender_messages()
            self.persist("ui", "images", value)
        elif name in ("gif_autoplay",):
            c.gif_autoplay = bool(value)
            self.persist("chat", "gif_autoplay", bool(value))
        elif name == "load_media":
            c.load_media = bool(value)
            self.media_cache._errors.clear()
            self._media_requested.clear()
            self._rerender_messages()
            self.persist("media", "load", bool(value))
        elif name == "default_xor_key":
            c.default_xor_key = str(value)
            self.persist("chat", "default_xor_key", str(value))
            if c.default_encryption == "xor":
                return self.apply_setting("default_encryption", "xor")
        elif name == "default_encryption":
            if value == "xor" and not c.default_xor_key:
                return "set an XOR key first (field below), then choose XOR"
            c.default_encryption = value
            if value == "off":
                self.cipher.disarm()
            else:
                self.cipher.arm(Spec(value, c.default_xor_key if value == "xor" else None, ""), None)
            self.persist("chat", "default_encryption", value)
        elif name == "notify_level":
            self.notifier.level = value
            self.store.set_setting("notify", value)
            self.persist("notify", "level", value)
        elif name in ("bell", "flash"):
            setattr(self.notifier, name, bool(value))
            self.store.set_setting(name, bool(value)) if name == "bell" else None
            self.persist("notify", name, bool(value))
            self._refresh_topbar()
        elif name in ("voice_input", "voice_output", "voice_volume", "voice_activation"):
            setattr(c, name, value)
            self.persist("voice", name.removeprefix("voice_"), value)
            if name == "voice_activation" and self.voice is not None:
                self.voice.activation = value
                self._refresh_voice()
        elif name == "api_base_url":
            trial = Config(api_base_url=str(value).rstrip("/"))
            try:
                trial.validate()
            except ConfigError as exc:
                return str(exc)
            c.api_base_url = trial.api_base_url
            if c.gateway_auto:
                c.discovered_gateway_url = ""
            if GUARD.installed:
                GUARD.allow([c.api_host])
            self.persist("api", "base_url", c.api_base_url)
            self.notify("API_BASE_URL saved — used from the next (re)connect")
        elif name == "auto_open_captcha_browser":
            c.auto_open_captcha_browser = bool(value)
            self.persist("captcha", "auto_open_browser", bool(value))
        elif name == "strict_api_only":
            c.strict_api_only = bool(value)
            if value:
                from ..privacy import lock_down

                lock_down(list(c.allowed_hosts) + ([*c.media_hosts] if c.media_enabled else []))
            else:
                GUARD.uninstall()
            self.persist("privacy", "strict_api_only", bool(value))
            self._refresh_bars()
        else:
            return f"unknown setting {name}"
        return None

    def reconnect_soon(self) -> None:
        self.run_worker(self.cmd_reconnect(""), exit_on_error=False)

    def _encrypt_message(self, msg: Message) -> None:
        modes = [("ROT13", "rot13"), ("Base64", "base64"), ("Reverse", "reverse"), ("Leet", "leet"),
                 ("XOR with a key…", "xor")]

        def chosen(mode: str | None) -> None:
            if not mode:
                return
            if mode == "xor":
                self.push_screen(PromptScreen("XOR key", "key", password=True),
                                 lambda key: self._do_encrypt(msg, "xor", key) if key else None)
            else:
                self._do_encrypt(msg, mode, None)

        self.push_screen(PickerScreen("Encrypt this message as…", modes, filterable=False), chosen)

    def _do_encrypt(self, msg: Message, mode: str, key: str | None) -> None:
        try:
            wire = self.cipher.encode_once(Spec(mode, key, ""), msg.content)
        except FunCryptError as exc:
            self.notify(str(exc), severity="error")
            return
        self.editing = msg
        self.run_worker(self.finish_edit(wire), exit_on_error=False)

    # ------------------------------------------------------------- CAPTCHA
    async def solve_captcha(self, challenge: CaptchaChallenge, action: str) -> CaptchaSolution | None:
        """CaptchaHandler for the REST client: ask the human, return their solution (or None).

        Must be awaited from a worker / background task, never from the App's own message
        handlers (the dialog needs the App's message loop to receive keystrokes)."""
        async with self._captcha_lock:  # one dialog at a time
            self.captcha_pending = challenge
            self.notify(f"Discord wants a CAPTCHA to {action}", severity="warning", timeout=6)
            future: asyncio.Future[CaptchaSolution | None] = asyncio.get_running_loop().create_future()

            def done(result: CaptchaSolution | None) -> None:
                if not future.done():
                    future.set_result(result)

            self.push_screen(CaptchaScreen(self.cfg, challenge, action), done)
            try:
                result = await future
            finally:
                self.captcha_pending = None
            if result is None:
                self.notify(f"CAPTCHA cancelled — {action} was not done", severity="warning")
            return result

    # ------------------------------------------------------------- account lifecycle
    def show_login(self, notice: str = "") -> None:
        self.status = "logged out"
        self._refresh_bars()
        self.push_screen(LoginScreen(self.cfg, self.sessions, notice), self._logged_in)

    def _logged_in(self, result: tuple[Profile, str] | None) -> None:
        if result is None:
            return
        _profile, token = result
        self.connect(token)

    def connect(self, token: str) -> None:
        self.token = token
        try:
            self.backend = self.backend_factory(token)
        except ValueError as exc:
            self.show_login(str(exc))
            return
        self.offline = bool(getattr(self.backend, "offline", False))
        self.startup()

    async def disconnect(self) -> None:
        backend, self.backend = self.backend, None
        if backend is not None:
            try:
                await backend.stop()
            except Exception:
                log.exception("backend stop failed")
        self._reset_state()
        await self.main.query_one("#guild-list", ListView).clear()
        await self.main.query_one("#channel-list", ListView).clear()
        self.log_view.render_all([])
        self.main.query_one(MemberList).show_members([], self.palette, self.symbols)

    def _reset_state(self) -> None:
        self.me = self.profile = None
        self.guilds, self.channels, self.channel_index = [], {}, {}
        self.messages, self.pending, self.users = {}, {}, {}
        self.unread, self.mentions, self.history_done = set(), set(), set()
        self.active_guild = self.active_channel = None
        self.reply_to = self.editing = None
        self.typing_now, self.member_lists = {}, {}
        self.renderer.my_id = None
        self.roster.clear()
        self.voice = None
        self._refresh_voice()
        self._refresh_compose_mode()

    @property
    def log_view(self) -> MessageLog:
        return self.main.query_one(MessageLog)

    def _tick(self) -> None:
        if self.perks.any_animated and self.ui_ready:
            self.frame += 1
            self._refresh_topbar()

    def _status_text(self) -> Text | None:
        if not self.perks.status:
            return None
        t = Text()
        for chunk, is_emote in self.emotes.segments(self.perks.status):
            t.append(chunk, style=f"bold {self.palette.accent}" if is_emote else f"italic {self.palette.text}")
        return t

    def _refresh_topbar(self) -> None:
        if not self.ui_ready:
            return
        self.main.query_one(TopBar).show(
            user=self.me.display if self.me else "…",
            status=self.status,
            theme=self.theme_name,
            api_host="offline" if self.offline else self.cfg.api_host,
            palette=self.palette,
            symbols=self.symbols,
            badges=self.perks.badges,
            custom_status=self._status_text(),
            frame=self.frame,
            animate=self.perks.animate,
            bell=self.notifier.bell,
            typo=self.typo,
        )

    def _refresh_bars(self) -> None:
        if not self.ui_ready:
            return
        self._refresh_topbar()
        hosts = [] if self.offline else sorted(self.cfg.allowed_hosts)
        self.main.query_one(StatusBar).show("F1 help · F7 settings", self.palette, hosts,
                                            strict=GUARD.installed or self.offline)
        self._refresh_hints()

    # ------------------------------------------------------------- startup
    @work(exclusive=True, group="startup")
    async def startup(self) -> None:
        if self.backend is None:
            return
        self.status = "connecting"
        self._refresh_bars()
        try:
            self.profile = await self.backend.start(self.on_backend_event)
            self.me = self.profile.user
            self.guilds = await self.backend.guilds()
        except AuthError as exc:
            await self._session_rejected(str(exc))
            return
        except Exception as exc:
            log.exception("startup failed")
            self.status = "error"
            self.log_view.system(f"startup failed: {exc} — /reconnect to retry, /logout to switch account",
                                 error=True)
            self._refresh_bars()
            return
        self.users[self.me.id] = self.me
        self.renderer.my_id = self.me.id
        try:
            for state in self.backend.voice_states():
                self.roster.update(state)
        except Exception:
            log.exception("voice states unavailable")
        if self.token:
            self.sessions.set_status(self.me.id, "online")
        self._refresh_bars()
        await self._populate_guilds()
        if self.guilds:
            await self.select_guild(self.guilds[0].id)
        else:
            await self.select_guild(DM_GUILD_ID)
            self.log_view.system("this account isn't in any server yet — showing direct messages")
        self.preload_channels()

    async def _session_rejected(self, reason: str) -> None:
        if self.token and self.sessions.current and self.sessions.current.token == self.token:
            self.sessions.forget()
        await self.disconnect()
        self.token = None
        self.show_login(f"session ended: {reason} — please log in again")

    @work(exclusive=True, group="preload")
    async def preload_channels(self) -> None:
        """Fetch channel lists of other guilds so Ctrl+P / /find #name know them."""
        for guild in [Guild(DM_GUILD_ID, "Direct Messages")] + self.guilds[:100]:
            if self.backend is None:
                return
            if guild.id not in self.channels:
                try:
                    self._store_channels(guild.id, await self.backend.channels(guild.id))
                except Exception:
                    continue

    def _store_channels(self, guild_id: str, chans: list[Channel]) -> None:
        self.channels[guild_id] = sort_channels(chans)
        for c in chans:
            self.channel_index[c.id] = c
            if self.backend is not None and c.id != getattr(self.active_channel, "id", None):
                if self.backend.is_unread(c):
                    self.unread.add(c.id)
            for u in c.recipients:
                self.users.setdefault(u.id, u)

    async def _populate_guilds(self) -> None:
        lv = self.main.query_one("#guild-list", ListView)
        await lv.clear()
        entries = [Guild(DM_GUILD_ID, "Direct Messages")] + self.guilds
        await lv.extend(GuildItem(g, self.symbols) for g in entries)
        self._sync_guild_cursor()
        self._refresh_guild_mentions()

    def _sync_guild_cursor(self) -> None:
        lv = self.main.query_one("#guild-list", ListView)
        target = self.active_guild or (self.guilds[0].id if self.guilds else DM_GUILD_ID)
        for i, item in enumerate(lv.children):
            if isinstance(item, GuildItem) and item.guild.id == target:
                lv.index = i

    def _refresh_guild_mentions(self) -> None:
        hot = {self.channel_index[c].guild_id for c in self.mentions if c in self.channel_index}
        for item in self.main.query(GuildItem):
            item.set_mention(item.guild.id in hot)

    # ------------------------------------------------------------- navigation
    async def select_guild(self, guild_id: str, *, auto_channel: bool = True) -> None:
        self.active_guild = guild_id
        if guild_id not in self.channels:
            try:
                self._store_channels(guild_id, await self.backend.channels(guild_id))
            except Exception as exc:
                self.log_view.system(f"cannot load channels: {exc}", error=True)
                self.channels[guild_id] = []
        await self._populate_channels()
        self._sync_guild_cursor()
        if auto_channel:
            first = next((c for c in self.channels[guild_id] if c.is_text), None)
            if first is not None:
                await self.select_channel(first)

    async def _populate_channels(self) -> None:
        lv = self.main.query_one("#channel-list", ListView)
        await lv.clear()
        chans = self.channels.get(self.active_guild or "", [])
        if self.active_guild == DM_GUILD_ID:
            unread = [c for c in chans if c.id in self.unread or c.id in self.mentions]
            if unread:  # unread conversations first, in their own section
                rest = [c for c in chans if c not in unread]
                chans = ([Channel("hdr-unread", "Unread", 4, DM_GUILD_ID)] + unread
                         + [Channel("hdr-all", "All messages", 4, DM_GUILD_ID)] + rest)
        items = [ChannelItem(c, self.symbols) for c in chans]
        await lv.extend(items)
        self._refresh_voice()
        for item in items:
            item.set_unread(item.channel.id in self.unread)
            item.set_mention(item.channel.id in self.mentions)
        self._refresh_titles()

    async def select_channel(self, channel: Channel) -> None:
        if channel.is_voice:
            await self.join_voice(channel)
            return
        if not channel.is_text:
            return
        if self.active_channel is None or self.active_channel.id != channel.id:
            self.reply_to = self.editing = None
            self._refresh_compose_mode()
        self.active_channel = channel
        self.unread.discard(channel.id)
        self.mentions.discard(channel.id)
        lv = self.main.query_one("#channel-list", ListView)
        for i, item in enumerate(lv.children):
            if isinstance(item, ChannelItem):
                item.set_class(item.channel.id == channel.id, "-active")
                if item.channel.id == channel.id:
                    item.set_unread(False)
                    item.set_mention(False)
                    lv.index = i
        self._refresh_guild_mentions()
        self._refresh_titles()
        if channel.id not in self.messages:
            try:
                msgs = await self.backend.messages(channel.id, self.cfg.message_limit)
            except Exception as exc:
                # Don't cache the failure (so re-selecting retries) and don't leave
                # the previous channel's messages on screen under the new title.
                self.log_view.render_all([])
                self.log_view.system(f"cannot load messages: {exc} — select the channel again to retry",
                                     error=True)
                return
            known = {m.id for m in msgs}
            msgs = msgs + [m for m in self.pending.pop(channel.id, []) if m.id not in known]
            msgs.sort(key=lambda m: (m.timestamp, int(m.id) if m.id.isdigit() else 0))
            for m in msgs:
                self.users.setdefault(m.author.id, m.author)
            self.messages[channel.id] = msgs
            if len(msgs) < self.cfg.message_limit:
                self.history_done.add(channel.id)
        self._rerender_messages()
        self._render_typing()
        self.refresh_members()
        self._ack_latest(channel.id)

    def _ack_latest(self, channel_id: str) -> None:
        msgs = self.messages.get(channel_id) or []
        if msgs and self.backend is not None:
            backend, last = self.backend, msgs[-1].id
            self.run_worker(backend.ack(channel_id, last), group="ack", exclusive=False, exit_on_error=False)

    # ------------------------------------------------------------- members sidebar
    @work(exclusive=True, group="members", exit_on_error=False)
    async def refresh_members(self) -> None:
        chan, backend = self.active_channel, self.backend
        if chan is None or backend is None or not self.ui_ready:
            return
        try:
            members = await backend.members(chan.guild_id, chan.id)
        except Exception as exc:
            log.info("members failed: %s", exc)
            members = []
        if not members:  # fall back to people seen in this channel
            seen: dict[str, User] = {m.author.id: m.author for m in self.messages.get(chan.id, [])}
            members = [Member(u, backend.presence(u.id), group="Seen in channel") for u in seen.values()]
        self.member_lists[chan.id] = members
        self._render_members()

    def _render_members(self) -> None:
        if not self.ui_ready:
            return
        chan = self.active_channel
        members = self.member_lists.get(chan.id, []) if chan else []
        self.main.query_one(MemberList).show_members(members, self.palette, self.symbols)
        online = sum(1 for m in members if m.status != "offline")
        self.main.query_one("#members").border_title = self.typo.title(f"Members {online}/{len(members)}")

    def action_toggle_members(self) -> None:
        self.show_members = not self.show_members
        self._apply_layout()
        if self.show_members:
            self.refresh_members()

    # ------------------------------------------------------------- typing
    def _render_typing(self) -> None:
        if not self.ui_ready:
            return
        bar = self.main.query_one(TypingBar)
        chan = self.active_channel
        now = time.monotonic()
        names = [n for n, until in (self.typing_now.get(chan.id, {}).values() if chan else []) if until > now]
        bar.show_typing(names, self.palette)

    def _expire_typing(self) -> None:
        now = time.monotonic()
        changed = False
        for cid in list(self.typing_now):
            alive = {u: v for u, v in self.typing_now[cid].items() if v[1] > now}
            changed |= len(alive) != len(self.typing_now[cid])
            self.typing_now[cid] = alive
        if changed:
            self._render_typing()

    @on(Input.Changed, "#composer")
    def _composer_changed(self, event: Input.Changed) -> None:
        value = event.value
        if (not value or value.startswith("/") or self.backend is None or self.active_channel is None
                or self.editing is not None):
            return
        now = time.monotonic()
        if now - self._last_typing_sent >= TYPING_SEND_EVERY:
            self._last_typing_sent = now
            self.run_worker(self.backend.typing(self.active_channel.id), group="typing", exclusive=True,
                            exit_on_error=False)

    # ------------------------------------------------------------- history
    async def load_older(self) -> None:
        chan, backend = self.active_channel, self.backend
        if chan is None or backend is None or self._loading_older:
            return
        msgs = self.messages.get(chan.id, [])
        if chan.id in self.history_done:
            self.notify(f"beginning of {chan.label}")
            return
        self._loading_older = True
        try:
            older = await backend.messages(chan.id, self.cfg.message_limit, before=msgs[0].id if msgs else None)
        except Exception as exc:
            self.notify(f"could not load older messages: {exc}", severity="error")
            return
        finally:
            self._loading_older = False
        known = {m.id for m in msgs}
        fresh = [m for m in older if m.id not in known]
        if len(older) < self.cfg.message_limit:
            self.history_done.add(chan.id)
        if not fresh:
            self.notify(f"beginning of {chan.label}")
            return
        for m in fresh:
            self.users.setdefault(m.author.id, m.author)
        self.messages[chan.id] = fresh + msgs
        log_view = self.log_view
        before_height = log_view.virtual_size.height
        self._rerender_messages()
        log_view.scroll_to(y=max(0, log_view.virtual_size.height - before_height), animate=False)
        self.notify(f"loaded {len(fresh)} older message(s)")

    def on_message_log_reached_top(self, event) -> None:
        if self._loading_older or self.active_channel is None:
            return
        # pass the coroutine *function*: an exclusive worker cancelled before it starts
        # must not leave an un-awaited coroutine behind
        self.run_worker(self.load_older, group="older", exclusive=True, exit_on_error=False)

    async def jump_to(self, channel_id: str) -> bool:
        channel = self.channel_index.get(channel_id)
        if channel is None:
            self.notify("that channel is not loaded", severity="warning")
            return False
        if self.active_guild != channel.guild_id:
            await self.select_guild(channel.guild_id, auto_channel=False)
        await self.select_channel(channel)
        return True

    def _rerender_messages(self) -> None:
        if not self.ui_ready:
            return
        log_view = self.log_view
        if self.active_channel is None:
            log_view.clear()
            return
        msgs = self.messages.get(self.active_channel.id, [])
        log_view.render_all(msgs)
        if not msgs:
            log_view.system("no messages yet")

    @on(ListView.Selected, "#guild-list")
    async def _guild_selected(self, event: ListView.Selected) -> None:
        if isinstance(event.item, GuildItem):
            await self.select_guild(event.item.guild.id)

    @on(ListView.Selected, "#channel-list")
    async def _channel_selected(self, event: ListView.Selected) -> None:
        if isinstance(event.item, ChannelItem):
            await self.select_channel(event.item.channel)
            self.main.query_one("#composer", Input).focus()

    # ------------------------------------------------------------- sending
    @on(Input.Submitted, "#composer")
    def _submitted(self, event: Input.Submitted) -> None:
        text = event.value.strip()
        event.input.value = ""
        if not text:
            return
        if isinstance(event.input, ComposerInput):
            event.input.remember(text)
        # Run in a worker: a CAPTCHA dialog may need to wait for the human, and the App's
        # message loop must stay free meanwhile. The lock keeps messages in order.
        self.run_worker(self.process_input(text), group="input", exit_on_error=False)

    async def process_input(self, text: str) -> None:
        async with self._input_lock:
            await self._process_input(text)

    async def _process_input(self, text: str) -> None:
        dropped = self._dropped_file(text)
        if dropped is not None and self.editing is None:
            await self.send_files([dropped])
            return
        if self.editing is not None and not text.startswith("/"):
            await self.finish_edit(text)
            return
        if text.startswith("//"):
            await self.send_text(text[1:])  # "//foo" sends a literal "/foo"
        elif text.startswith("/"):
            await self.run_command(text[1:])
        elif text.startswith(">>"):
            await self.send_encrypted(text[2:])
        else:
            await self.send_text(text)

    async def send_text(self, text: str, *, raw: bool = False) -> None:
        """Send a message: expand :emotes:, split long text, apply armed fun-encryption.

        ``raw`` skips all of that (already-encoded payloads, stickers).
        """
        if self.active_channel is None:
            self.notify("select a channel first", severity="warning")
            return
        try:
            if raw:
                chunks = [text]
            else:
                body = self.emotes.expand(text) if self.emotes.expand_on_send else text
                limit = ENCRYPTED_CHUNK_LIMIT if self.cipher.armed else DISCORD_LIMIT
                if len(body) > self.perks.max_long:
                    raise FunCryptError(f"message is {len(body)} chars; [perks].max_long is {self.perks.max_long}")
                if self.perks.split_long:
                    chunks = split_message(body, limit)
                elif len(body) > limit:
                    raise FunCryptError(f"message is {len(body)} chars (limit {limit}); enable [perks].split_long")
                else:
                    chunks = [body]
                chunks = self.cipher.outgoing_many(chunks)
        except FunCryptError as exc:
            self.log_view.system(f"not sent: {exc}", error=True)
            return
        for chunk in chunks:
            if self.backend is None:
                self.notify("not connected", severity="error")
                return
            reply_id = self.reply_to.id if self.reply_to is not None else None
            try:
                msg = await self.backend.send(self.active_channel.id, chunk, reply_id)
            except Exception as exc:
                self.log_view.system(f"send failed: {exc}", error=True)
                return
            if reply_id is not None:
                self.reply_to = None
                self._refresh_compose_mode()
            self._add_message(msg)
        if len(chunks) > 1:
            self.log_view.system(f"long message sent as {len(chunks)} parts")

    async def send_encrypted(self, spec_line: str) -> None:
        try:
            spec, _ = parse_spec(spec_line)
            text = spec.rest.strip()
            if not text:
                raise FunCryptError("nothing to encrypt; usage: /s <mode>[:key] <text>")
            if self.emotes.expand_on_send:
                text = self.emotes.expand(text)
            wire = self.cipher.encode_once(spec, text)
        except FunCryptError as exc:
            self.log_view.system(str(exc), error=True)
            return
        await self.send_text(wire, raw=True)

    def _refresh_compose_mode(self) -> None:
        if not self.ui_ready:
            return
        composer = self.main.query_one("#composer", Input)
        status = self.cipher.status()
        parts = []
        if self.editing is not None:
            parts.append("✎ editing your message — Enter saves, Esc cancels")
        elif self.reply_to is not None:
            parts.append(f"↩ replying to {self.reply_to.author.display} — Esc cancels")
        if status:
            parts.append(f"{self.symbols.encrypted} {status}")
        composer.border_title = " · ".join(parts) or None
        if self.editing is not None:
            composer.placeholder = "edit message…"
        elif status:
            composer.placeholder = f"Message… will be sent as {status}"
        else:
            where = f" #{self.active_channel.label}" if self.active_channel else ""
            composer.placeholder = f"Message{where}… (F1 / /help for commands)"

    def cancel_compose_mode(self) -> bool:
        if self.editing is None and self.reply_to is None:
            return False
        was_editing = self.editing is not None
        self.editing = self.reply_to = None
        if was_editing:
            self.main.query_one("#composer", Input).value = ""
        self._refresh_compose_mode()
        return True

    def start_reply(self, msg: Message) -> None:
        self.editing = None
        self.reply_to = msg
        self._refresh_compose_mode()
        self.main.query_one("#composer", Input).focus()

    def start_edit(self, msg: Message) -> None:
        if self.me is None or msg.author.id != self.me.id:
            self.notify("you can only edit your own messages", severity="warning")
            return
        self.reply_to = None
        self.editing = msg
        composer = self.main.query_one("#composer", Input)
        composer.value = msg.content
        composer.cursor_position = len(composer.value)
        composer.focus()
        self._refresh_compose_mode()

    async def finish_edit(self, text: str) -> None:
        msg, self.editing = self.editing, None
        self._refresh_compose_mode()
        if msg is None or self.backend is None:
            return
        if self.emotes.expand_on_send:
            text = self.emotes.expand(text)
        if text == msg.content:
            return
        try:
            updated = await self.backend.edit(msg.channel_id, msg.id, text)
        except Exception as exc:
            self.log_view.system(f"edit failed: {exc}", error=True)
            return
        self._replace_message(updated)

    def confirm_delete(self, msg: Message) -> None:
        if self.me is None or msg.author.id != self.me.id:
            self.notify("you can only delete your own messages", severity="warning")
            return

        def done(choice: str | None) -> None:
            if choice == "yes":
                self.run_worker(self._delete(msg), exit_on_error=False)

        self.push_screen(PickerScreen(f"Delete for everyone? “{snippet(msg.content, [], 50)}”",
                                      [("✕ Yes, delete it", "yes"), ("Cancel", "no")], filterable=False), done)

    async def _delete(self, msg: Message) -> None:
        if self.backend is None:
            return
        try:
            await self.backend.delete(msg.channel_id, msg.id)
        except Exception as exc:
            self.log_view.system(f"delete failed: {exc}", error=True)
            return
        self._remove_message(msg.channel_id, msg.id)

    async def discord_react(self, msg: Message, emoji: str) -> None:
        if self.backend is None:
            return
        mine = next((r for r in msg.reactions if r.emoji == emoji and r.me), None)
        try:
            await self.backend.react(msg.channel_id, msg.id, emoji, add=mine is None)
        except Exception as exc:
            self.log_view.system(f"reaction failed: {exc}", error=True)
            return
        self._apply_reaction(msg.channel_id, msg.id, emoji, -1 if mine else 1, True)

    def _replace_message(self, msg: Message) -> None:
        msgs = self.messages.get(msg.channel_id)
        if msgs is None:
            return
        for i, existing in enumerate(msgs):
            if existing.id == msg.id:
                if msg.reply_to is None:
                    msg.reply_to = existing.reply_to
                msgs[i] = msg
        if self.active_channel and self.active_channel.id == msg.channel_id:
            self._rerender_messages()

    def _remove_message(self, channel_id: str, message_id: str) -> None:
        msgs = self.messages.get(channel_id)
        if msgs is not None:
            self.messages[channel_id] = [m for m in msgs if m.id != message_id]
            if self.active_channel and self.active_channel.id == channel_id:
                self._rerender_messages()

    def _apply_reaction(self, channel_id: str, message_id: str, emoji: str, delta: int, by_me: bool) -> None:
        msg = next((m for m in self.messages.get(channel_id, []) if m.id == message_id), None)
        if msg is None:
            return
        r = next((x for x in msg.reactions if x.emoji == emoji), None)
        if r is None and delta > 0:
            msg.reactions.append(Reaction(emoji, 1, by_me))
        elif r is not None:
            if by_me and (delta > 0) == r.me:
                return  # already applied locally (REST reply raced the gateway echo)
            r.count += delta
            if by_me:
                r.me = delta > 0
            if r.count <= 0:
                msg.reactions.remove(r)
        if self.active_channel and self.active_channel.id == channel_id:
            self._rerender_messages()

    def _on_cipher_change(self) -> None:
        if not self.ui_ready:
            return
        self._refresh_compose_mode()
        keys = tuple(self.cipher.keys)
        if keys != self._known_keys:
            self._known_keys = keys
            self._rerender_messages()

    # ------------------------------------------------------------- macros
    def all_macros(self) -> dict[str, str]:
        return {**self.cfg.macros, **self.store.macros}

    def expand_macro(self, template: str, extra: str = "") -> str:
        now = datetime.now()
        guild = next((g.name for g in self.guilds if g.id == self.active_guild), "DM")
        values = {
            "me": self.me.display if self.me else "me",
            "channel": self.active_channel.label if self.active_channel else "",
            "guild": guild,
            "time": now.strftime("%H:%M"),
            "date": now.strftime("%Y-%m-%d"),
            "extra": extra,
        }
        out = MACRO_VAR_RE.sub(lambda m: values[m.group(1)], template)
        if extra and "{extra}" not in template:
            out = f"{out} {extra}"
        return out

    async def send_macro(self, name: str, extra: str = "") -> None:
        template = self.all_macros().get(name.lower())
        if template is None:
            self.log_view.system(f"no macro {name!r}; /macros lists them", error=True)
            return
        await self.send_text(self.expand_macro(template, extra))

    # ------------------------------------------------------------- message helpers
    def nth_message(self, n: int = 1) -> Message | None:
        if self.active_channel is None:
            return None
        msgs = self.messages.get(self.active_channel.id, [])
        return msgs[-n] if 1 <= n <= len(msgs) else None

    def _split_n(self, arg: str) -> tuple[int, str]:
        head, _, rest = arg.partition(" ")
        if head.isdigit():
            return int(head), rest.strip()
        return 1, arg.strip()

    def save_message(self, msg: Message, note: str = "") -> None:
        channel = self.channel_index.get(msg.channel_id) or self.active_channel
        if channel is None:
            return
        if self.store.add_bookmark(msg, channel, note):
            self.notify(f"saved: {snippet(msg.content, [], 50)}", title="★ bookmark")
        else:
            self.notify("already saved")
        self._rerender_messages()

    def toggle_reaction(self, msg: Message, emoji: str) -> None:
        added = self.store.toggle_reaction(msg.id, emoji)
        self.notify(f"{'added' if added else 'removed'} local reaction {emoji}")
        self._rerender_messages()

    def _message_label(self, msg: Message, with_channel: bool = False, terms: list[str] | None = None) -> Text:
        p = self.palette
        t = Text()
        if with_channel:
            chan = self.channel_index.get(msg.channel_id)
            t.append(f"#{chan.label if chan else '?'} ", style=p.accent)
        t.append(msg.timestamp.astimezone().strftime("%d.%m %H:%M "), style=p.muted)
        t.append(msg.author.display, style=f"bold {p.author}")
        decoded = self.cipher.incoming(msg.content)
        body = (decoded.prefix + decoded.text) if decoded and decoded.ok else msg.content
        t.append(": " + snippet(body, terms or [], 70))
        if self.store.is_bookmarked(msg.id):
            t.append(" ★", style=p.warning)
        return t

    # ------------------------------------------------------------- pickers / actions
    def action_help(self) -> None:
        if isinstance(self.screen, HelpScreen):
            self.screen.dismiss()  # F1 toggles instead of stacking
            return
        self.push_screen(HelpScreen(self.palette.accent, self.palette.muted))

    def action_find_prompt(self) -> None:
        composer = self.main.query_one("#composer", Input)
        composer.value = "/find "
        composer.cursor_position = len(composer.value)
        composer.focus()

    def action_pick_message(self) -> None:
        if self.active_channel is None:
            return
        selected = self.log_view.selected_message if self.ui_ready else None
        if selected is not None and self.main.focused is self.log_view:
            self._message_chosen(selected)
            return
        msgs = list(reversed(self.messages.get(self.active_channel.id, [])[-60:]))
        items = [(self._message_label(m), m) for m in msgs]
        self.push_screen(PickerScreen("Pick a message (newest first)", items), self._message_chosen)

    def _message_chosen(self, msg: Message | None) -> None:
        if msg is None:
            return
        saved = self.store.is_bookmarked(msg.id)
        own = self.me is not None and msg.author.id == self.me.id
        actions: list[tuple[str, Any]] = [("↩ Reply", ("reply", None))]
        if own:
            actions += [("✎ Edit", ("edit", None)), ("✕ Delete", ("delete", None))]
        if msg.media:
            kind = "GIF" if msg.media[0].is_gif else "image"
            actions.append((f"🖼 Open {kind}" + (f" (1 of {len(msg.media)})" if len(msg.media) > 1 else ""),
                            ("open", None)))
        actions.append(("⧉ Copy text", ("copy", None)))
        decoded = self.cipher.incoming(msg.content)
        if decoded is not None and not decoded.ok:
            actions.append(("🔓 Decrypt with a key…", ("decrypt", None)))
        elif own and decoded is None:
            actions.append(("🔒 Encrypt this message (edit in place)…", ("encrypt", None)))
        reacted = {r.emoji for r in msg.reactions if r.me}
        for emoji in self.quick_reactions:
            actions.append((f"{'Remove' if emoji in reacted else 'React'} {emoji} on Discord", ("dreact", emoji)))
        actions.append(("☆ Remove bookmark" if saved else "★ Save bookmark (local)", ("save", None)))
        mine = set(self.store.reactions(msg.id))
        for emoji in self.quick_reactions[:3]:
            actions.append((f"{'Remove' if emoji in mine else 'Add'} local-only mark {emoji}", ("react", emoji)))
        actions += [
            ("❝ Quote into input", ("quote", None)),
            (f"⌕ More from {msg.author.display}", ("author", None)),
        ]
        self.push_screen(
            PickerScreen(f"{msg.author.display}: {snippet(msg.content, [], 40)}", actions, filterable=False),
            lambda choice: self._message_action(msg, choice),
        )

    def _message_action(self, msg: Message, choice: tuple[str, Any] | None) -> None:
        if choice is None:
            return
        kind, arg = choice
        composer = self.main.query_one("#composer", Input)
        if kind == "open":
            self.run_worker(self.open_media(msg), exit_on_error=False)
        elif kind == "decrypt":
            self.push_screen(PromptScreen("XOR key for this message", "key", password=True),
                             lambda key: self.cmd_key(key) if key else None)
        elif kind == "encrypt":
            self._encrypt_message(msg)
        elif kind == "reply":
            self.start_reply(msg)
        elif kind == "edit":
            self.start_edit(msg)
        elif kind == "delete":
            self.confirm_delete(msg)
        elif kind == "dreact":
            self.run_worker(self.discord_react(msg, arg), exit_on_error=False)
        elif kind == "save":
            if self.store.is_bookmarked(msg.id):
                self.store.remove_bookmark(msg.id)
                self.notify("bookmark removed")
                self._rerender_messages()
            else:
                self.save_message(msg)
        elif kind == "react":
            self.toggle_reaction(msg, arg)
        elif kind in ("quote", "copy"):
            decoded = self.cipher.incoming(msg.content)
            text = decoded.text if decoded and decoded.ok else msg.content
            if kind == "quote":
                first = text.splitlines()[0] if text else ""
                composer.value = f"> {msg.author.display}: {first} — "
            else:
                composer.value = text
                self.copy_to_clipboard(text)  # OSC 52 to the local terminal, no network
            composer.cursor_position = len(composer.value)
            composer.focus()
        elif kind == "author":
            self.run_worker(self.do_find(f'from:"{msg.author.username}"'))

    def action_saved(self) -> None:
        bms = list(reversed(self.store.bookmarks))
        p = self.palette
        items = []
        for bm in bms:
            t = Text()
            t.append(f"#{bm.channel_label} ", style=p.accent)
            t.append(bm.timestamp[:16].replace("T", " ") + " ", style=p.muted)
            t.append(bm.author, style=f"bold {p.author}")
            t.append(": " + snippet(bm.content, [], 60))
            if bm.note:
                t.append(f"  — {bm.note}", style=f"italic {p.muted}")
            items.append((t, bm))
        self.push_screen(
            PickerScreen(f"★ Saved messages ({len(items)})", items, empty_text="no bookmarks — /save or Ctrl+K"),
            self._bookmark_chosen,
        )

    def _bookmark_chosen(self, bm) -> None:
        if bm is None:
            return
        actions = [("→ Jump to channel", "jump"), ("⧉ Copy text into input", "copy"), ("✕ Remove bookmark", "remove")]

        def act(choice: str | None) -> None:
            if choice == "jump":
                self.run_worker(self.jump_to(bm.channel_id))
            elif choice == "copy":
                composer = self.main.query_one("#composer", Input)
                composer.value = bm.content
                composer.focus()
            elif choice == "remove":
                self.store.remove_bookmark(bm.message_id)
                self.notify("bookmark removed")
                self._rerender_messages()

        self.push_screen(PickerScreen(f"{bm.author}: {snippet(bm.content, [], 40)}", actions, filterable=False), act)

    def action_goto_channel(self) -> None:
        chans = [c for c in self.channel_index.values() if c.is_text]
        guild_names = {g.id: g.name for g in self.guilds}
        guild_names[DM_GUILD_ID] = "DM"
        items = [
            (Text.assemble((f"{guild_names.get(c.guild_id, '?')} ", self.palette.muted), f"#{c.label}"), c.id)
            for c in sorted(chans, key=lambda c: (guild_names.get(c.guild_id, ""), c.position))
        ]
        self.push_screen(
            PickerScreen("Go to channel", items),
            lambda cid: self.run_worker(self.jump_to(cid)) if cid else None,
        )

    def action_macros(self) -> None:
        macros = self.all_macros()
        items = [(Text.assemble((f"{name:<12}", f"bold {self.palette.accent}"), snippet(text, [], 60)), name)
                 for name, text in sorted(macros.items())]
        self.push_screen(
            PickerScreen("Macros — Enter sends", items, empty_text="no macros — /macro add <name> <text>"),
            lambda name: self.run_worker(self.send_macro(name)) if name else None,
        )

    def action_stickers(self) -> None:
        names = self.emotes.sticker_names()
        preview = {n: self.emotes.sticker_art(n) or "" for n in names}
        self.push_screen(
            PickerScreen("Stickers — Enter sends", [(n, n) for n in names], preview=preview),
            lambda name: self.run_worker(self.send_sticker(name)) if name else None,
        )

    async def send_sticker(self, name: str) -> None:
        msg = self.emotes.sticker_message(name)
        if msg is None:
            self.log_view.system(f"no sticker {name!r}; available: {', '.join(self.emotes.sticker_names())}", error=True)
            return
        await self.send_text(msg, raw=True)

    def action_toggle_anim(self) -> None:
        self.perks.animate = not self.perks.animate
        self.store.set_setting("animate", self.perks.animate)
        self._refresh_topbar()
        self.notify(f"badge animation {'on' if self.perks.animate else 'off'}")

    def action_toggle_bell(self) -> None:
        self.notifier.bell = not self.notifier.bell
        self.store.set_setting("bell", self.notifier.bell)
        self._refresh_topbar()
        self.notify(f"terminal bell {'on' if self.notifier.bell else 'off'}")

    # ------------------------------------------------------------- search
    async def do_find(self, query_text: str) -> None:
        q = parse_query(query_text)
        if q.channel_search is not None:
            chans = search_channels(q.channel_search, self.channel_index.values())
            if not chans:
                self.log_view.system(f"no channel matches #{q.channel_search}")
                return
            items = [(f"#{c.label}", c.id) for c in chans]
            self.push_screen(PickerScreen(f"Channels matching #{q.channel_search}", items),
                             lambda cid: self.run_worker(self.jump_to(cid)) if cid else None)
            return
        if q.empty:
            self.log_view.system('usage: /find <words> [from:name] [in:channel] [is:saved] · /find #channel')
            return
        hits = search_messages(q, self.messages, self.channel_index, self.cipher.incoming, self.store.is_bookmarked)
        total = sum(len(v) for v in self.messages.values())
        if not hits:
            self.log_view.system(f"no matches for {query_text!r} in {total} loaded messages")
            return
        items = [(self._message_label(h.message, with_channel=True, terms=q.terms), h.message) for h in hits]

        def chosen(msg: Message | None) -> None:
            if msg is not None:
                self.run_worker(self._jump_and_act(msg))

        self.push_screen(PickerScreen(f"⌕ {len(hits)} match(es) for {query_text!r}", items), chosen)

    async def _jump_and_act(self, msg: Message) -> None:
        if await self.jump_to(msg.channel_id):
            self._message_chosen(msg)

    # ------------------------------------------------------------- commands
    async def run_command(self, line: str) -> None:
        cmd, _, arg = line.partition(" ")
        cmd, arg = cmd.lower(), arg.strip()
        lv = self.log_view
        handler = getattr(self, f"cmd_{cmd.replace('-', '_')}", None)
        aliases = {"secret": "s", "exit": "quit", "q": "quit", "hotkeys": "help", "?": "help",
                   "profile": "me", "whoami": "me", "account": "me", "switch": "accounts",
                   "del": "delete", "rm": "delete", "r": "reply", "history": "older", "base64": "b64",
                   "bookmarks": "saved", "bookmark": "save", "search": "find", "macro_list": "macros"}
        if handler is None and cmd in aliases:
            handler = getattr(self, f"cmd_{aliases[cmd]}")
        if handler is None:
            lv.system(f"unknown command /{cmd} — F1 or /help lists everything", error=True)
            return
        result = handler(arg)
        if hasattr(result, "__await__"):
            await result

    # --- account
    def _my_messages(self) -> list[Message]:
        if self.active_channel is None or self.me is None:
            return []
        return [m for m in self.messages.get(self.active_channel.id, []) if m.author.id == self.me.id]

    def cmd_me(self, arg: str) -> None:
        self.action_account()

    def action_account(self) -> None:
        p = self.profile
        if p is None:
            self.notify("not logged in", severity="warning")
            return
        status = self.backend.presence(p.user.id) if self.backend else "offline"
        email = p.email or "-"
        if "@" in email:
            local, _, dom = email.partition("@")
            email = f"{local[:1]}***@{dom}"
        title = (f"{p.user.display}  {p.user.handle}  id {p.user.id} · {status} · 2FA {'on' if p.mfa_enabled else 'off'}"
                 f" · Discord Nitro: {p.nitro} · email {email}")
        items: list[tuple[str, Any]] = [(f"● Set status: {s}", ("presence", s)) for s in PRESENCE_CHOICES]
        others = [a for a in self.sessions.accounts if a.user_id != p.user.id]
        items += [(f"⇄ Switch to @{a.username}", ("switch", a.user_id)) for a in others]
        items += [("+ Log in to another account", ("login", None)),
                  ("⎋ Log out (ends this session on Discord too)", ("logout", None))]
        if self.offline:
            items = [i for i in items if i[1][0] == "presence"]
        self.push_screen(PickerScreen(title, items, filterable=False), self._account_action)

    def _account_action(self, choice: tuple[str, Any] | None) -> None:
        if choice is None:
            return
        kind, arg = choice
        if kind == "presence":
            self.run_worker(self.cmd_presence(arg), exit_on_error=False)
        elif kind == "switch":
            self.run_worker(self.switch_account(arg), exit_on_error=False)
        elif kind == "login":
            self.run_worker(self.cmd_login(""), exit_on_error=False)
        elif kind == "logout":
            self.run_worker(self.cmd_logout("yes"), exit_on_error=False)

    async def cmd_presence(self, arg: str) -> None:
        status = arg.strip().lower()
        if status not in PRESENCE_CHOICES:
            self.log_view.system(f"usage: /presence {'|'.join(PRESENCE_CHOICES)}", error=True)
            return
        if self.backend is None:
            return
        await self.backend.set_presence(status)
        self.status = status if status != "invisible" else "invisible"
        self._refresh_bars()
        if self.me:
            for members in self.member_lists.values():
                for m in members:
                    if m.user.id == self.me.id:
                        m.status = "offline" if status == "invisible" else status
            self._render_members()
        self.notify(f"status: {status}")

    async def cmd_logout(self, arg: str) -> None:
        if self.offline:
            self.log_view.system("demo mode has no account to log out of", error=True)
            return
        if arg.strip().lower() not in ("yes", "y", "now"):
            self.push_screen(PickerScreen("Log out? This also ends the session token on Discord.",
                                          [("⎋ Yes, log out", "yes"), ("Cancel", "no")], filterable=False),
                             lambda c: self.run_worker(self.cmd_logout("yes")) if c == "yes" else None)
            return
        token = self.token
        await self.disconnect()
        if token:
            await remote_logout(self.cfg, token)
        self.sessions.forget()
        self.token = None
        self.show_login("logged out")

    async def cmd_login(self, arg: str) -> None:
        """Add / switch to another account (the current one stays saved)."""
        if self.offline:
            self.log_view.system("demo mode — start without --demo to log in", error=True)
            return
        await self.disconnect()
        self.token = None
        self.show_login("log in to another account — saved accounts are listed above")

    async def switch_account(self, user_id: str) -> None:
        acc = self.sessions.switch(user_id)
        if acc is None:
            self.notify("no such saved account", severity="error")
            return
        await self.disconnect()
        self.connect(acc.token)

    async def cmd_accounts(self, arg: str) -> None:
        rows = self.sessions.describe()
        if not rows:
            self.log_view.system("no saved accounts")
            return
        if arg.strip():
            target = arg.strip().lstrip("@").lower()
            acc = next((a for a in self.sessions.accounts if a.username.lower() == target or a.user_id == target), None)
            if acc is None:
                self.log_view.system(f"no saved account {arg!r}", error=True)
                return
            await self.switch_account(acc.user_id)
            return
        listing = " · ".join(f"{'▶ ' if r['active'] else ''}{r['user']} ({r['id']}, token {r['token']})" for r in rows)
        self.log_view.system(f"saved accounts: {listing} — /accounts <username> switches, F12 for more")

    async def cmd_reconnect(self, arg: str) -> None:
        if self.offline or not self.token:
            self.startup()
            return
        token = self.token
        await self.disconnect()
        self.connect(token)

    # --- messages
    async def cmd_reply(self, arg: str) -> None:
        n, text = self._split_n(arg)
        msg = self.nth_message(n)
        if msg is None:
            self.log_view.system(f"no message #{n} in this channel", error=True)
            return
        self.start_reply(msg)
        if text:
            await self.send_text(text)

    async def cmd_edit(self, arg: str) -> None:
        mine = self._my_messages()
        if not mine:
            self.log_view.system("you have no messages in this channel to edit", error=True)
            return
        if arg.strip():
            self.editing = mine[-1]
            await self.finish_edit(arg.strip())
        else:
            self.start_edit(mine[-1])

    def cmd_delete(self, arg: str) -> None:
        mine = self._my_messages()
        n = int(arg) if arg.strip().isdigit() else 1
        if not 1 <= n <= len(mine):
            self.log_view.system("no such message of yours in this channel", error=True)
            return
        self.confirm_delete(mine[-n])

    async def cmd_older(self, arg: str) -> None:
        await self.load_older()

    def cmd_members(self, arg: str) -> None:
        if arg.lower() in ("on", "off"):
            self.show_members = arg.lower() == "on"
            self._apply_layout()
        else:
            self.action_toggle_members()

    # --- look
    def cmd_theme(self, arg: str) -> None:
        self.apply_theme(arg.lower()) if arg else self.action_cycle_theme()

    def cmd_themes(self, arg: str) -> None:
        self.log_view.system(f"themes: {', '.join(self.theme_names)} (current: {self.theme_name})")

    def cmd_clear(self, arg: str) -> None:
        self.log_view.clear()

    def cmd_help(self, arg: str) -> None:
        self.action_help()

    def cmd_quit(self, arg: str) -> None:
        self.exit()

    def cmd_privacy(self, arg: str) -> None:
        hosts = ", ".join(sorted(self.cfg.allowed_hosts)) if not self.offline else "none (demo)"
        self.log_view.system(
            f"TELEMETRY_ENABLED={str(self.cfg.telemetry_enabled).lower()} · network guard "
            f"{'ACTIVE' if GUARD.installed else 'not installed'} · allowed hosts: {hosts} · "
            f"blocked attempts this session: {len(GUARD.blocked)} · local data: "
            f"{self.store.path or 'memory only'}"
        )

    # --- fun encryption (see funcrypt.py)
    async def cmd_s(self, arg: str) -> None:
        await self.send_encrypted(arg)

    async def cmd_rot13(self, arg: str) -> None:
        await self.send_encrypted(f"rot13 {arg}")

    async def cmd_b64(self, arg: str) -> None:
        await self.send_encrypted(f"base64 {arg}")

    async def cmd_rev(self, arg: str) -> None:
        await self.send_encrypted(f"reverse {arg}")

    async def cmd_leet(self, arg: str) -> None:
        await self.send_encrypted(f"leet {arg}")

    async def cmd_xor(self, arg: str) -> None:
        await self.send_encrypted(f"xor {arg}")

    async def cmd_caesar(self, arg: str) -> None:
        await self.send_encrypted(f"caesar {arg}")

    async def cmd_enc(self, arg: str) -> None:
        """/enc <mode>[:key] [key] <text>  -> send one encrypted message
        /enc <mode>[:key] [key] [n]     -> encrypt the next n messages (no n = until /enc off)
        /enc off"""
        lv = self.log_view
        if not arg:
            lv.system(f"fun mode: {self.cipher.status() or 'off'}. /enc <mode> [key] <text> · "
                      "/enc <mode> [key] [n] · /enc off · shortcuts /rot13 /b64 /rev /leet /xor <key> <text>")
            return
        if arg.lower() in ("off", "stop", "none"):
            self.cipher.disarm()
            lv.system("fun mode off — messages are sent as plain text")
            return
        try:
            spec, _ = parse_spec(arg)
        except FunCryptError as exc:
            lv.system(str(exc), error=True)
            return
        rest = spec.rest.strip()
        if rest and not rest.isdigit():
            await self.send_encrypted(arg)
            return
        count = int(rest) if rest else None
        if count is not None and count < 1:
            lv.system("message count must be at least 1", error=True)
            return
        self.cipher.arm(spec, count)
        span = "until /enc off" if count is None else f"for the next {count} message(s)"
        lv.system(f"fun mode on: {self.cipher.status()} {span}")

    def cmd_key(self, arg: str) -> None:
        if arg.lower() == "clear":
            self.cipher.clear_keys()
            self.log_view.system("all decoding keys forgotten")
        elif arg:
            added = self.cipher.add_key(arg)
            self.log_view.system(f"key {mask_key(arg)} {'added' if added else 'already known'}")
        else:
            self.log_view.system("usage: /key <secret> · /key clear", error=True)

    def cmd_keys(self, arg: str) -> None:
        keys = ", ".join(mask_key(k) for k in self.cipher.keys) or "none"
        self.log_view.system(f"decoding keys (this session only, never sent): {keys}")

    def cmd_decode(self, arg: str) -> None:
        if arg.lower() in ("on", "off"):
            self.cipher.show_decoded = arg.lower() == "on"
            self._rerender_messages()
        self.log_view.system(f"auto-decode is {'on' if self.cipher.show_decoded else 'off'}")

    # --- search
    async def cmd_find(self, arg: str) -> None:
        await self.do_find(arg)

    async def cmd_go(self, arg: str) -> None:
        if not arg:
            self.action_goto_channel()
            return
        chans = [c for c in search_channels(arg.lstrip("#"), self.channel_index.values()) if c.is_text]
        if not chans:
            self.log_view.system(f"no channel matches {arg!r}", error=True)
            return
        await self.jump_to(chans[0].id)

    # --- bookmarks
    def cmd_save(self, arg: str) -> None:
        n, note = self._split_n(arg)
        msg = self.nth_message(n)
        if msg is None:
            self.log_view.system(f"no message #{n} in this channel", error=True)
            return
        self.save_message(msg, note)

    def cmd_unsave(self, arg: str) -> None:
        n, _ = self._split_n(arg)
        msg = self.nth_message(n)
        if msg is None or not self.store.remove_bookmark(msg.id):
            self.log_view.system("that message is not saved", error=True)
            return
        self.notify("bookmark removed")
        self._rerender_messages()

    def cmd_saved(self, arg: str) -> None:
        self.action_saved()

    # --- reactions (local)
    def _parse_react(self, arg: str) -> tuple[str, Message] | None:
        parts = arg.split()
        if not parts:
            self.log_view.system(f"usage: <:emote:|emoji> [n] · quick: {' '.join(self.quick_reactions)}", error=True)
            return None
        emoji = parts[0]
        if re.fullmatch(r"[a-z0-9_+\-]+", emoji):
            emoji = f":{emoji}:"
        emoji = self.emotes.expand(emoji)
        if emoji.startswith(":") and emoji.endswith(":"):
            self.log_view.system(f"unknown emote {emoji}; /emotes lists them", error=True)
            return None
        n = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 1
        msg = self.nth_message(n)
        if msg is None:
            self.log_view.system(f"no message #{n} in this channel", error=True)
            return None
        return emoji[:16], msg

    async def cmd_react(self, arg: str) -> None:
        """Real Discord reaction on the n-th newest message (toggles)."""
        parsed = self._parse_react(arg)
        if parsed:
            await self.discord_react(parsed[1], parsed[0])

    def cmd_lreact(self, arg: str) -> None:
        """Local-only mark (never sent)."""
        parts = arg.split()
        if not parts:
            self.log_view.system(f"usage: /lreact <:emote:|emoji> [n] · quick: {' '.join(self.quick_reactions)}", error=True)
            return
        emoji = parts[0]
        if re.fullmatch(r"[a-z0-9_+\-]+", emoji):
            emoji = f":{emoji}:"
        emoji = self.emotes.expand(emoji)
        n = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 1
        msg = self.nth_message(n)
        if msg is None:
            self.log_view.system(f"no message #{n} in this channel", error=True)
            return
        self.toggle_reaction(msg, emoji[:16])

    # --- macros
    async def cmd_m(self, arg: str) -> None:
        name, _, extra = arg.partition(" ")
        if not name:
            self.action_macros()
            return
        await self.send_macro(name, extra.strip())

    def cmd_macro(self, arg: str) -> None:
        sub, _, rest = arg.partition(" ")
        name, _, text = rest.strip().partition(" ")
        sub = sub.lower()
        if sub in ("add", "set") and name and text.strip():
            if not re.fullmatch(r"[A-Za-z0-9_\-]{1,32}", name):
                self.log_view.system("macro names: letters, digits, _ and - (max 32)", error=True)
                return
            self.store.set_macro(name, text.strip())
            self.log_view.system(f"macro {name.lower()} saved — send it with /m {name.lower()}")
        elif sub in ("del", "rm", "delete") and name:
            ok = self.store.delete_macro(name)
            self.log_view.system(f"macro {name} {'deleted' if ok else 'not found (config macros live in config.toml)'}",
                                 error=not ok)
        else:
            self.log_view.system("usage: /macro add <name> <text> · /macro del <name> · /macros · /m <name>", error=True)

    def cmd_macros(self, arg: str) -> None:
        self.action_macros()

    # --- stickers & emotes
    async def cmd_sticker(self, arg: str) -> None:
        if not arg:
            self.action_stickers()
            return
        await self.send_sticker(arg.split()[0])

    def cmd_stickers(self, arg: str) -> None:
        self.action_stickers()

    def cmd_emotes(self, arg: str) -> None:
        rows = [f":{n}: → {self.emotes.lookup(n)}" for n in self.emotes.names()]
        self.log_view.block(f"shortcodes ({self.emotes.style}, expand_on_send={self.emotes.expand_on_send})",
                            "   ".join(rows))

    # --- «Terminal Nitro» (local cosmetics)
    def cmd_status(self, arg: str) -> None:
        self.perks.status = "" if arg.lower() in ("clear", "off", "none") else arg[:128]
        self.store.set_perk("status", self.perks.status)
        self._refresh_topbar()
        self.log_view.system(f"custom status {'cleared' if not self.perks.status else 'set (local only)'}")

    def cmd_badge(self, arg: str) -> None:
        sub, _, rest = arg.partition(" ")
        sub = sub.lower()
        if sub == "add" and rest.strip():
            parts = rest.split()
            if len(parts) > 1 and parts[-1].lower() in BADGE_STYLES:
                style, text = parts[-1].lower(), " ".join(parts[:-1])
            else:
                style, text = "static", " ".join(parts)
            try:
                badge = Badge(text.upper(), style)
            except ValueError as exc:
                self.log_view.system(str(exc), error=True)
                return
            self.perks.badges.append(badge)
        elif sub == "clear":
            self.perks.badges.clear()
        elif sub in ("del", "rm") and rest.strip():
            target = rest.strip().upper()
            self.perks.badges[:] = [b for b in self.perks.badges if b.text != target]
        else:
            self.log_view.system(f"usage: /badge add <TEXT> [{'|'.join(BADGE_STYLES)}] · /badge del <TEXT> · /badge clear",
                                 error=True)
            return
        self.store.set_perk("badges", [b.to_json() for b in self.perks.badges])
        self._refresh_topbar()
        self._rerender_messages()
        self.cmd_badges("")

    def cmd_badges(self, arg: str) -> None:
        listing = ", ".join(f"{b.text}:{b.style}" for b in self.perks.badges) or "none"
        self.log_view.system(f"badges (local only): {listing}")

    def cmd_banner(self, arg: str) -> None:
        self.perks.banner = "" if arg.lower() in ("clear", "off", "none", "") else arg.replace("\\n", "\n")[:300]
        self.store.set_perk("banner", self.perks.banner)
        self._rerender_messages()

    def cmd_anim(self, arg: str) -> None:
        if arg.lower() in ("on", "off"):
            self.perks.animate = arg.lower() == "on"
            self.store.set_setting("animate", self.perks.animate)
            self._refresh_topbar()
        self.log_view.system(f"badge animation is {'on' if self.perks.animate else 'off'}")

    # --- fonts (see fonts.py)
    def cmd_font(self, arg: str) -> None:
        if arg:
            self.apply_font(arg)
            return
        listing = " · ".join(
            f"{'▶ ' if n == self.typo.name else ''}{n}" for n in fonts.FONT_ORDER
        )
        self.log_view.system(f"font styles: {listing} — /font <name>, F10 / Ctrl+O cycles, /fonts to preview")

    def cmd_fonts(self, arg: str) -> None:
        items = [(Text.assemble((f"{s.name:<12}", f"bold {self.palette.accent}"), s.description), s.name)
                 for s in fonts.FONT_STYLES.values()]
        preview = {}
        for s in fonts.FONT_STYLES.values():
            sym = s.apply_symbols(self.cfg.symbols)
            sample = fonts.pixel_banner("Kaori", s.banner_ink) if s.banner_ink else "[ XX Kaori ]"
            preview[s.name] = (
                f"{sym.guild} {s.title('servers')}   {sym.text_channel} general   {sym.encrypted}[ENC]   "
                f"{s.badge_format.format(text='NITRO')}   {s.saved_symbol}\n{sample}"
            )
        self.push_screen(PickerScreen("Font styles — Enter applies", items, preview=preview),
                         lambda name: self.apply_font(name) if name else None)

    def _terminal_target(self, name: str | None) -> str | None:
        if name:
            return name.lower()
        if self.cfg.terminal and self.cfg.terminal != "auto":
            return self.cfg.terminal
        return fonts.detect_terminal()

    def cmd_termfont(self, arg: str) -> None:
        lv = self.log_view
        sub, _, rest = arg.partition(" ")
        sub, rest = sub.lower(), rest.strip()
        try:
            if sub == "family" and rest:
                self.cfg.terminal_font_family = fonts.validate_family(rest.strip('"'))
                self.persist("fonts", "family", self.cfg.terminal_font_family)
                lv.system(f"terminal font family → {self.cfg.terminal_font_family} (saved; /termfont to get the snippet)")
                return
            if sub == "size" and rest:
                self.cfg.terminal_font_size = fonts.validate_size(rest)
                self.persist("fonts", "size", self.cfg.terminal_font_size)
                lv.system(f"terminal font size → {self.cfg.terminal_font_size:g} (saved)")
                return
            if sub == "export":
                target = self._terminal_target(rest or None)
                if target is None:
                    raise ConfigError(f"can't detect your terminal; /termfont export <{'|'.join(fonts.TERMINALS)}>")
                snip = fonts.terminal_snippet(target, self.cfg.terminal_font_family, self.cfg.terminal_font_size)
                path = fonts.export_snippet(snip)
                lv.system(f"wrote {path} — {snip.how_to}")
                return
            if sub == "apply":
                target = self._terminal_target(rest or None) or "unknown"
                lv.system(fonts.apply_live(target, self.cfg.terminal_font_size))
                return
            target = self._terminal_target(sub or None)
            if target is None:
                lv.system(
                    f"terminal font: {self.cfg.terminal_font_family} {self.cfg.terminal_font_size:g}pt. "
                    f"Terminal not detected — /termfont <{'|'.join(fonts.TERMINALS)}> shows a config snippet; "
                    "/termfont family <name> · /termfont size <n> · /termfont export [terminal]"
                )
                return
            snip = fonts.terminal_snippet(target, self.cfg.terminal_font_family, self.cfg.terminal_font_size)
        except ConfigError as exc:
            lv.system(str(exc), error=True)
            return
        lv.block(f"{snip.terminal} → {snip.filename}  ({snip.how_to})", snip.text.rstrip())

    # --- notifications
    def cmd_bell(self, arg: str) -> None:
        if arg.lower() in ("on", "off"):
            self.notifier.bell = arg.lower() == "on"
            self.store.set_setting("bell", self.notifier.bell)
            self._refresh_topbar()
        elif arg.lower() == "test":
            self.bell()
        self.log_view.system(f"terminal bell is {'on' if self.notifier.bell else 'off'} (/bell test rings it)")

    def cmd_notify(self, arg: str) -> None:
        if arg.lower() in LEVELS:
            self.notifier.level = arg.lower()
            self.store.set_setting("notify", self.notifier.level)
        elif arg:
            self.log_view.system(f"usage: /notify {'|'.join(LEVELS)}", error=True)
            return
        self.log_view.system(self.notifier.describe())

    def cmd_watch(self, arg: str) -> None:
        word = arg.strip().lower()
        if word and word not in self.notifier.keywords:
            self.notifier.keywords.append(word)
            self.store.set_setting("keywords", self.notifier.keywords)
        self.log_view.system(f"watched keywords: {', '.join(self.notifier.keywords) or 'none'}")

    def cmd_unwatch(self, arg: str) -> None:
        word = arg.strip().lower()
        if word in self.notifier.keywords:
            self.notifier.keywords.remove(word)
            self.store.set_setting("keywords", self.notifier.keywords)
        self.log_view.system(f"watched keywords: {', '.join(self.notifier.keywords) or 'none'}")

    # ------------------------------------------------------------- events
    async def on_backend_event(self, event: Event) -> None:
        if event.kind == "status":
            self.status = str(event.data)
            self._refresh_bars()
        elif event.kind == "message_create":
            self._add_message(event.data)
        elif event.kind == "message_update":
            self._replace_message(event.data)
        elif event.kind == "message_delete":
            self._remove_message(*event.data)
        elif event.kind == "reaction":
            self._apply_reaction(*event.data)
        elif event.kind == "typing":
            cid, uid, name = event.data
            self.typing_now.setdefault(cid, {})[uid] = (name, time.monotonic() + TYPING_SHOW_SECONDS)
            if self.active_channel and self.active_channel.id == cid:
                self._render_typing()
        elif event.kind == "presence":
            uid, status = event.data
            changed = False
            for members in self.member_lists.values():
                for m in members:
                    if m.user.id == uid and m.status != status:
                        m.status, changed = status, True
            if changed:
                self._render_members()
        elif event.kind == "members":
            gid, cid, members = event.data
            chan = self.active_channel
            if chan is not None and chan.guild_id == gid and (not cid or cid == chan.id) and members:
                self.member_lists[chan.id] = members
                self._render_members()
        elif event.kind == "read":
            cid = event.data
            self.unread.discard(cid)
            for item in self.main.query(ChannelItem):
                if item.channel.id == cid:
                    item.set_unread(False)
        elif event.kind == "guild_delete":
            gid = event.data
            self.guilds = [g for g in self.guilds if g.id != gid]
            await self._populate_guilds()
            if self.active_guild == gid:
                await self.select_guild(self.guilds[0].id if self.guilds else DM_GUILD_ID)
        elif event.kind == "voice_state":
            self._on_voice_state(event.data)
        elif event.kind == "auth_failed":
            await self._session_rejected(str(event.data))
        elif event.kind == "guild_create":
            guild, chans = event.data
            if not any(g.id == guild.id for g in self.guilds):
                self.guilds.append(guild)
                await self._populate_guilds()
            if chans:
                self._store_channels(guild.id, chans)
                if self.active_guild == guild.id:
                    await self._populate_channels()
            if self.active_guild is None:
                await self.select_guild(guild.id)
        elif event.kind in ("channel_create", "channel_delete"):
            chan = event.data
            existing = [c for c in self.channels.get(chan.guild_id, []) if c.id != chan.id]
            if event.kind == "channel_create":
                existing.append(chan)
                self.channel_index[chan.id] = chan
            else:
                self.channel_index.pop(chan.id, None)
            if chan.guild_id in self.channels:
                self.channels[chan.guild_id] = sort_channels(existing)
                if self.active_guild == chan.guild_id:
                    await self._populate_channels()

    def _add_message(self, msg: Message) -> None:
        self.users.setdefault(msg.author.id, msg.author)
        if not msg.id or not msg.channel_id:
            return  # malformed event
        bucket = self.messages.get(msg.channel_id)
        if bucket is not None:
            if any(m.id == msg.id for m in bucket):
                return  # already have it (REST reply + gateway echo)
            bucket.append(msg)
            del bucket[: max(0, len(bucket) - 500)]
        else:
            pend = self.pending.setdefault(msg.channel_id, [])
            if any(m.id == msg.id for m in pend):
                return
            pend.append(msg)
            del pend[: max(0, len(pend) - 100)]
        typers = self.typing_now.get(msg.channel_id)
        if typers and msg.author.id in typers:
            del typers[msg.author.id]
        chan = self.channel_index.get(msg.channel_id)
        if chan is not None:
            chan.last_message_id = msg.id
        active = self.active_channel is not None and self.active_channel.id == msg.channel_id
        if active:
            self.log_view.append_message(msg)
            self._render_typing()
            if self.me is not None and msg.author.id != self.me.id and self.screen is self.main:
                self._ack_latest(msg.channel_id)
        else:
            self.unread.add(msg.channel_id)
            for item in self.main.query(ChannelItem):
                if item.channel.id == msg.channel_id:
                    item.set_unread(True)
        self._maybe_notify(msg, active)

    def _maybe_notify(self, msg: Message, active: bool) -> None:
        channel = self.channel_index.get(msg.channel_id)
        is_dm = (channel is not None and channel.guild_id == DM_GUILD_ID) or (
            channel is None and msg.guild_id is None
        )
        names = [self.me.username, self.me.display] if self.me else []
        reason = self.notifier.reason(msg, self.me.id if self.me else None, names, is_dm)
        if reason is None:
            return
        if self.notifier.bell:
            self.bell()  # BEL (\x07) to the local terminal
        if reason == "message" or not self.notifier.flash:
            return
        if not active:
            self.mentions.add(msg.channel_id)
            for item in self.main.query(ChannelItem):
                if item.channel.id == msg.channel_id:
                    item.set_mention(True)
            self._refresh_guild_mentions()
        where = f"#{channel.label}" if channel else "DM"
        self.notify(f"{msg.author.display} in {where}: {snippet(msg.content, [], 60)}",
                    title=f"{reason}", severity="warning", timeout=6)

    async def on_unmount(self) -> None:
        if self.backend is None:
            return
        try:
            await self.backend.stop()
        except Exception:
            log.exception("backend stop failed")
