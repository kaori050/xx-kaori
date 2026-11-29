"""Main TUI: servers | channels | messages + composer, plus all local perks."""

from __future__ import annotations

import logging
import re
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
from ..config import Config, ConfigError
from ..config_writer import set_value
from ..emotes import EmoteBook
from ..funcrypt import CipherSession, FunCryptError, mask_key, parse_spec
from ..models import DM_GUILD_ID, Channel, Guild, Message, User, sort_channels
from ..net.backend import Backend, Event
from ..notify import LEVELS, Notifier
from ..perks import BADGE_STYLES, DISCORD_LIMIT, Badge, PerkSettings, parse_badge, split_message
from ..privacy import GUARD
from ..search import parse_query, search_channels, search_messages, snippet
from ..store import Store
from ..themes import THEME_ORDER, THEME_PREFIX, Palette, build_palettes, css_variables, next_theme, to_textual_theme
from .render import MessageRenderer
from .screens import HelpScreen, PickerScreen
from .widgets import ChannelItem, ComposerInput, GuildItem, MessageLog, StatusBar, TopBar

log = logging.getLogger(__name__)

HINT = (
    "F1 help · Ctrl+K message actions · Ctrl+F find · Ctrl+P go to channel · Ctrl+B saved · "
    "F3 macros · F4 stickers · F2 theme · F10 font · F9 bell"
)
# Bindings that stay active while a dialog is open; everything else is ignored there.
MODAL_SAFE_ACTIONS = {"quit", "help", "cycle_theme", "set_theme", "cycle_font", "toggle_anim", "toggle_bell"}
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
        Binding("f5", "set_theme('black')", "Black", show=False, priority=True),
        Binding("f6", "set_theme('blue')", "Blue", show=False, priority=True),
        Binding("f7", "set_theme('green')", "Green", show=False, priority=True),
        Binding("f8", "toggle_anim", "Animation", show=False, priority=True),
        Binding("f9", "toggle_bell", "Bell", show=False, priority=True),
        Binding("f10", "cycle_font", "Font", show=False, priority=True),
        Binding("ctrl+o", "cycle_font", "Font", show=False, priority=True),
        Binding("ctrl+k", "pick_message", "Message actions", show=False, priority=True),
        Binding("ctrl+f", "find_prompt", "Find", show=False, priority=True),
        Binding("ctrl+p", "goto_channel", "Go to", show=False, priority=True),
        Binding("ctrl+b", "saved", "Saved", show=False, priority=True),
        Binding("ctrl+g", "focus('guild-list')", "Servers", show=False, priority=True),
        Binding("ctrl+l", "focus('channel-list')", "Channels", show=False, priority=True),
        Binding("ctrl+e", "focus('composer')", "Input", show=False, priority=True),
        Binding("ctrl+q", "quit", "Quit", priority=True),
    ]

    def __init__(self, cfg: Config, backend: Backend, store: Store | None = None) -> None:
        self.cfg = cfg
        self.backend = backend
        self.offline = bool(getattr(backend, "offline", False))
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
            lock_symbol=self.symbols.encrypted,
            badges=self.perks.badges,
            typo=self.typo,
        )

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
        width = event.size.width
        self.main.query_one("#guilds").display = width >= NARROW_WIDTH
        self.main.query_one("#channels").display = width >= TINY_WIDTH

    def check_action(self, action: str, parameters: tuple[object, ...]) -> bool | None:
        # Global shortcuts must not stack dialogs (e.g. Ctrl+K inside a picker).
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
                yield ListView(id="channel-list")
            with Vertical(id="chat", classes="pane") as chat:
                chat.border_title = "Messages"
                yield MessageLog(self.renderer, id="messages")
                yield ComposerInput(placeholder="Message… (F1 / /help for commands)", id="composer")
        yield StatusBar(id="statusbar")

    def on_mount(self) -> None:
        self._refresh_titles()
        self._refresh_bars()
        self.set_interval(self.perks.animation_interval, self._tick)
        self.main.query_one("#composer", Input).focus()
        if self.store.load_error:
            self.log_view.system(self.store.load_error, error=True)
        self.startup()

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
        self.main.query_one(StatusBar).show(HINT, self.palette, hosts)

    # ------------------------------------------------------------- startup
    @work(exclusive=True, group="startup")
    async def startup(self) -> None:
        try:
            self.me = await self.backend.start(self.on_backend_event)
            self.guilds = await self.backend.guilds()
        except Exception as exc:
            log.exception("startup failed")
            self.status = "error"
            self.log_view.system(f"startup failed: {exc}", error=True)
            self._refresh_bars()
            return
        self.users[self.me.id] = self.me
        self.renderer.my_id = self.me.id
        self._refresh_bars()
        await self._populate_guilds()
        if self.guilds:
            await self.select_guild(self.guilds[0].id)
        else:
            await self.select_guild(DM_GUILD_ID)
            self.log_view.system(
                "no servers yet — invite the bot to a server (OAuth2 URL generator, scope 'bot'); "
                "showing direct messages"
            )
        self.preload_channels()

    @work(exclusive=True, group="preload")
    async def preload_channels(self) -> None:
        """Fetch channel lists of other guilds so Ctrl+P / /find #name know them."""
        for guild in [Guild(DM_GUILD_ID, "Direct Messages")] + self.guilds[:50]:
            if guild.id not in self.channels:
                try:
                    self._store_channels(guild.id, await self.backend.channels(guild.id))
                except Exception:
                    continue

    def _store_channels(self, guild_id: str, chans: list[Channel]) -> None:
        self.channels[guild_id] = sort_channels(chans)
        for c in chans:
            self.channel_index[c.id] = c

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
        items = [ChannelItem(c, self.symbols) for c in self.channels.get(self.active_guild or "", [])]
        await lv.extend(items)
        for item in items:
            item.set_unread(item.channel.id in self.unread)
            item.set_mention(item.channel.id in self.mentions)
        self._refresh_titles()

    async def select_channel(self, channel: Channel) -> None:
        if not channel.is_text:
            self.notify("voice channels are not supported in a terminal", severity="warning")
            return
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
        self._rerender_messages()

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
    async def _submitted(self, event: Input.Submitted) -> None:
        text = event.value.strip()
        event.input.value = ""
        if not text:
            return
        if isinstance(event.input, ComposerInput):
            event.input.remember(text)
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
            try:
                msg = await self.backend.send(self.active_channel.id, chunk)
            except Exception as exc:
                self.log_view.system(f"send failed: {exc}", error=True)
                return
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

    def _on_cipher_change(self) -> None:
        if not self.ui_ready:
            return
        composer = self.main.query_one("#composer", Input)
        status = self.cipher.status()
        composer.border_title = f"{self.symbols.encrypted} {status}" if status else None
        composer.placeholder = (
            f"Message… will be sent as {status}" if status else "Message… (F1 / /help for commands)"
        )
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
        msgs = list(reversed(self.messages.get(self.active_channel.id, [])[-60:]))
        items = [(self._message_label(m), m) for m in msgs]
        self.push_screen(PickerScreen("Pick a message (newest first)", items), self._message_chosen)

    def _message_chosen(self, msg: Message | None) -> None:
        if msg is None:
            return
        saved = self.store.is_bookmarked(msg.id)
        actions: list[tuple[str, Any]] = [("☆ Remove bookmark" if saved else "★ Save bookmark", ("save", None))]
        mine = set(self.store.reactions(msg.id))
        for emoji in self.quick_reactions:
            actions.append((f"{'Remove' if emoji in mine else 'React'} {emoji}  (local)", ("react", emoji)))
        actions += [
            ("❝ Quote into input", ("quote", None)),
            ("⧉ Copy text (input + clipboard)", ("copy", None)),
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
        if kind == "save":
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
                   "bookmarks": "saved", "bookmark": "save", "search": "find", "macro_list": "macros"}
        if handler is None and cmd in aliases:
            handler = getattr(self, f"cmd_{aliases[cmd]}")
        if handler is None:
            lv.system(f"unknown command /{cmd} — F1 or /help lists everything", error=True)
            return
        result = handler(arg)
        if hasattr(result, "__await__"):
            await result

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

    def cmd_enc(self, arg: str) -> None:
        lv = self.log_view
        if not arg:
            lv.system(f"fun mode: {self.cipher.status() or 'off'}. Usage: /enc <mode>[:key] [count] · /enc off")
            return
        if arg.lower() in ("off", "stop", "none"):
            self.cipher.disarm()
            lv.system("fun mode off — messages are sent as plain text")
            return
        try:
            spec, count = parse_spec(arg, want_count=True)
        except FunCryptError as exc:
            lv.system(str(exc), error=True)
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
    def cmd_react(self, arg: str) -> None:
        parts = arg.split()
        if not parts:
            self.log_view.system(f"usage: /react <:emote:|emoji> [n] · quick: {' '.join(self.quick_reactions)}", error=True)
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
            msg: Message = event.data
            msgs = self.messages.get(msg.channel_id)
            if msgs is not None:
                for i, existing in enumerate(msgs):
                    if existing.id == msg.id:
                        msgs[i] = msg
                if self.active_channel and self.active_channel.id == msg.channel_id:
                    self._rerender_messages()
        elif event.kind == "message_delete":
            channel_id, message_id = event.data
            msgs = self.messages.get(channel_id)
            if msgs is not None:
                self.messages[channel_id] = [m for m in msgs if m.id != message_id]
                if self.active_channel and self.active_channel.id == channel_id:
                    self._rerender_messages()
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
            chan: Channel = event.data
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
        active = self.active_channel is not None and self.active_channel.id == msg.channel_id
        if active:
            self.log_view.append_message(msg)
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
        try:
            await self.backend.stop()
        except Exception:
            log.exception("backend stop failed")
