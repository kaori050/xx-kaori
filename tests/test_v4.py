"""Media (images/GIF), voice monitoring, token vault, settings, accounts and keyboard UX."""

import asyncio
import io
import tomllib

import pytest
from PIL import Image
from rich.console import Console
from textual.widgets import Input

from xx_kaori import media
from xx_kaori.auth import SessionStore
from xx_kaori.config import Config, ConfigError, load_config
from xx_kaori.models import Message, Profile, User, VoiceState
from xx_kaori.net.backend import DemoBackend
from xx_kaori.privacy import GUARD, NetworkGuard, lock_down
from xx_kaori.vault import FileVault, KeyringVault, make_vault
from xx_kaori.voice import VoiceRoster, VoiceSession, detect_audio, state_icons


# ------------------------------------------------------------------ media
def test_decode_png_gif_and_limits():
    d = media.decode(media.demo_image(1))
    assert (d.width, d.height, d.format, d.animated) == (96, 64, "png", False)
    g = media.decode(media.demo_image(2, (40, 30), frames=5))
    assert g.animated and len(g.frames) == 5 and all(t > 0 for t in g.durations)
    with pytest.raises(media.MediaError):
        media.decode(b"<html>not an image</html>")
    with pytest.raises(media.MediaError):
        media.decode(b"\x89PNG\r\n\x1a\n" + b"\x00" * 40)  # truncated
    big = io.BytesIO()
    Image.new("1", (9000, 9000)).save(big, format="PNG")  # 81 MP > limit, tiny file
    with pytest.raises(media.MediaError):
        media.decode(big.getvalue())


def test_renderers_and_protocols():
    d = media.decode(media.demo_image(3))
    hb = media.HalfBlockImage(d.frames[0], 20, 6)
    w, h = hb.size
    assert w <= 20 and h <= 6
    console = Console(width=40, color_system="truecolor", record=True)
    console.print(hb)
    assert "▀" in console.export_text()
    art = media.ascii_art(d.frames[0], 20, 6)
    assert len(art.splitlines()) <= 6 and set(art) <= set(media.ASCII_RAMP + "\n")
    kitty = media.kitty_escape(d.frames[0], 10, 5)
    assert kitty.startswith("\x1b_Ga=T,f=100") and kitty.endswith("\x1b\\")
    assert media.iterm2_escape(d.frames[0], 10).startswith("\x1b]1337;File=inline=1")
    six = media.sixel_escape(d.frames[0])
    assert six.startswith('\x1bPq"1;1;96;64') and six.endswith("\x1b\\")
    assert media.detect_graphics({"KITTY_WINDOW_ID": "1"}) == "kitty"
    assert media.detect_graphics({"TERM_PROGRAM": "iTerm.app"}) == "iterm2"
    assert media.detect_graphics({"TERM": "foot"}) == "sixel"
    assert media.detect_graphics({"TERM": "xterm-256color"}) is None
    assert media.detect_graphics({"XX_KAORI_GRAPHICS": "none", "KITTY_WINDOW_ID": "1"}) is None


def test_check_upload(tmp_path):
    png = tmp_path / "a.png"
    png.write_bytes(media.demo_image(1))
    assert media.check_upload(png) == "image/png"
    empty = tmp_path / "e.png"
    empty.write_bytes(b"")
    with pytest.raises(media.MediaError, match="empty"):
        media.check_upload(empty)
    with pytest.raises(media.MediaError, match="not a file"):
        media.check_upload(tmp_path / "missing.png")


async def test_media_cache_dedupes_and_persists(tmp_path):
    calls = []

    async def fetch(url):
        calls.append(url)
        await asyncio.sleep(0.05)
        return media.demo_image(1)

    cache = media.MediaCache(fetch, tmp_path / "c")
    a, b = await asyncio.gather(cache.get("https://cdn/x.png"), cache.get("https://cdn/x.png"))
    assert a is b and calls == ["https://cdn/x.png"]
    assert cache.cached("https://cdn/x.png") is a and cache.path_for("https://cdn/x.png").is_file()
    cache2 = media.MediaCache(fetch, tmp_path / "c")  # new process: disk cache, no download
    await cache2.get("https://cdn/x.png")
    assert calls == ["https://cdn/x.png"]

    async def broken(url):
        return b"garbage"

    bad = media.MediaCache(broken, None)
    with pytest.raises(media.MediaError):
        await bad.get("https://cdn/bad")
    assert "PNG/JPEG" in bad.error("https://cdn/bad")


def test_message_media_detection():
    m = Message.from_json({"id": "1", "channel_id": "2", "content": "look https://example.org/cat.gif?x=1",
                           "attachments": [{"filename": "doc.pdf", "url": "https://cdn/doc.pdf",
                                            "content_type": "application/pdf"}]})
    assert [x.fetch_url for x in m.media] == ["https://example.org/cat.gif?x=1"] and m.media[0].is_gif
    assert m.attachments == ["doc.pdf https://cdn/doc.pdf"]


def test_media_hosts_policy_and_guard_wildcards():
    cfg = Config()
    assert cfg.media_host_allowed("cdn.discordapp.com") and cfg.media_host_allowed("images-ext-2.discordapp.net")
    assert not cfg.media_host_allowed("media.tenor.com") and not cfg.media_host_allowed("evil.com")
    cfg.load_media = False
    assert not cfg.media_host_allowed("cdn.discordapp.com") and cfg.media_host_allowed("discord.com")
    g = NetworkGuard()
    g.allow(["*.discordapp.net", "discord.com"])
    assert g.is_host_allowed("media.discordapp.net") and not g.is_host_allowed("discordapp.net.evil.com")


# ------------------------------------------------------------------ voice
def test_voice_session_and_roster():
    s = VoiceSession("g", "c", "lounge")
    assert s.self_mute and s.self_deaf  # monitoring mode: muted + deafened by default
    s.toggle_mute()
    assert not s.self_mute and not s.self_deaf  # unmute also undeafens (like Discord)
    s.toggle_deaf()
    assert s.self_deaf and s.self_mute  # deafen also mutes
    s.toggle_activation()
    assert s.activation == "ptt"
    r = VoiceRoster()
    r.update(VoiceState("1", "c", "g", name="Bob", self_mute=True))
    r.update(VoiceState("2", "c", "g", name="Amy", self_deaf=True, streaming=True))
    r.update(VoiceState("3", "x", "g", name="Zed"))
    assert [s.name for s in r.in_channel("c")] == ["Amy", "Bob"]
    r.update(VoiceState("1", None, "g"))
    assert [s.name for s in r.in_channel("c")] == ["Amy"] and r.channel_of("3") == "x"
    assert state_icons(r.in_channel("c")[0], ascii_only=True) == "(deaf) (live)"
    assert state_icons(r.in_channel("c")[0]) == "(deafened) (live)"
    v = VoiceState.from_json({"user_id": "5", "channel_id": "c", "self_mute": True, "mute": False,
                              "member": {"nick": "Neo", "user": {"id": "5", "username": "neo"}}})
    assert v.name == "Neo" and v.muted and not v.deafened


def test_detect_audio_never_crashes():
    a = detect_audio()
    assert not a.transport and a.reason().startswith("no sound")


# ------------------------------------------------------------------ vault
class FakeKeyring:
    def __init__(self):
        self.data = {}

    def get_password(self, s, u):
        return self.data.get((s, u))

    def set_password(self, s, u, p):
        self.data[(s, u)] = p

    def delete_password(self, s, u):
        self.data.pop((s, u), None)


def test_keyring_vault_keeps_token_out_of_the_file(tmp_path):
    kr = FakeKeyring()
    path = tmp_path / "session.json"
    store = SessionStore(path, KeyringVault(kr))
    store.remember(Profile(User("1", "kaori", discriminator="0")), "user.token-secret-123456789")
    assert "user.token-secret" not in path.read_text() and kr.data[("xx-kaori", "1")]
    again = SessionStore(path, KeyringVault(kr))
    assert again.current.token == "user.token-secret-123456789" and again.current.handle == "@kaori"
    again.forget("1")
    assert ("xx-kaori", "1") not in kr.data
    # token missing from keyring -> clear message, account skipped
    store.remember(Profile(User("2", "bob")), "user.token-other-123456789")
    kr.data.clear()
    broken = SessionStore(path, KeyringVault(kr))
    assert broken.accounts == [] and "log in again" in broken.error


def test_make_vault_modes():
    assert isinstance(make_vault("file"), FileVault)
    with pytest.raises(ValueError):
        make_vault("cloud")


# ------------------------------------------------------------------ config
def test_new_config_fields(tmp_path):
    toml = tmp_path / "c.toml"
    toml.write_text('[ui]\ndensity = "compact"\nimages = "ascii"\n[chat]\ngif_autoplay = false\n'
                    'default_encryption = "xor"\ndefault_xor_key = "k"\n[media]\nload = false\n'
                    '[voice]\nvolume = 150\nactivation = "ptt"\n[storage]\ntokens = "file"\n')
    cfg = load_config(toml, tmp_path / "none", environ={})
    assert (cfg.density, cfg.images, cfg.gif_autoplay, cfg.default_encryption, cfg.load_media,
            cfg.voice_volume, cfg.voice_activation, cfg.token_store) == (
        "compact", "ascii", False, "xor", False, 150, "ptt", "file")
    for bad in ('[ui]\nimages = "holo"\n', '[chat]\ndefault_encryption = "xor"\n', '[voice]\nvolume = 900\n'):
        toml.write_text(bad)
        with pytest.raises(ConfigError):
            load_config(toml, tmp_path / "none", environ={})


# ------------------------------------------------------------------ UI
def _demo_app(tmp_path=None, **cfg_kw):
    from xx_kaori.ui.app import KaoriApp

    cfg = Config(console_mode="off", **cfg_kw)
    if tmp_path is not None:
        cfg.config_path = str(tmp_path / "config.toml")
    lock_down([])
    app = KaoriApp(cfg, DemoBackend(cfg))
    app.bell = lambda: None
    return app


async def _wait(pilot, cond, tries=80):
    for _ in range(tries):
        if cond():
            return True
        await pilot.pause(0.05)
    return cond()


def _hints(app):
    return str(app.main.query_one("#hints").render())


async def test_hints_navigation_context_keys_and_media_viewer():
    from xx_kaori.ui.media_viewer import MediaViewer
    from xx_kaori.ui.screens import PickerScreen

    app = _demo_app()
    try:
        async with app.run_test(size=(150, 45)) as pilot:
            await pilot.pause(0.4)
            assert "[Enter] Send" in _hints(app) and "[F5] Attach" in _hints(app)
            await pilot.press("escape")  # empty composer -> message list
            log = app.log_view
            assert app.main.focused is log
            assert "[R] Reply" in _hints(app) and "[S] Settings" in _hints(app)
            # the newest message (Carol's GIF) is selected; previews loaded in the background
            assert await _wait(pilot, lambda: app.media_cache.cached("demo://gif/2") is not None)
            assert log.selected_message.author.username == "carol"
            # R = reply to the selected message
            await pilot.press("r")
            assert app.reply_to is not None and app.reply_to.author.username == "carol"
            app.cancel_compose_mode()
            log.focus()
            # O = open the GIF full screen, Space pauses, → steps
            await pilot.press("o")
            assert await _wait(pilot, lambda: isinstance(app.screen, MediaViewer))
            viewer = app.screen
            assert viewer.decoded.animated and viewer.playing
            await pilot.pause(0.3)
            assert viewer.frame > 0
            await pilot.press("space")
            assert not viewer.playing
            f = viewer.frame
            await pilot.press("right")
            assert viewer.frame == (f + 1) % len(viewer.decoded.frames)
            await pilot.press("escape")
            assert not isinstance(app.screen, MediaViewer)
            # ↑ moves to the picture message; Enter opens the actions menu with "Open image"
            log.focus()
            await pilot.press("up")
            assert log.selected_message.author.username == "bob"
            await pilot.press("enter")
            assert isinstance(app.screen, PickerScreen)
            labels = [label for label, _ in app.screen.items]
            assert "🖼 Open image" in labels and "⧉ Copy text" in labels
            await pilot.press("escape")
            # previews render as half-blocks in the log
            assert "[image: rice.png]" in [line.text for line in log.lines]
    finally:
        GUARD.uninstall()


async def test_settings_screen_applies_and_saves(tmp_path):
    from xx_kaori.ui.settings_screen import SettingsScreen

    (tmp_path / "config.toml").write_text("# mine\n")
    app = _demo_app(tmp_path)
    try:
        async with app.run_test(size=(140, 45)) as pilot:
            await pilot.pause(0.3)
            app.log_view.focus()
            await pilot.press("s")
            assert isinstance(app.screen, SettingsScreen)
            screen = app.screen
            async def choose(bid):  # real clicks, like a user
                await pilot.click(bid)
                await pilot.pause(0.05)

            await choose("#opt-theme-2")                            # Green
            assert await _wait(pilot, lambda: app.theme_name == "green")
            for bid, done in (("#opt-density-1", lambda: app.renderer.compact),
                              ("#opt-font-3", lambda: app.typo.name == "retro-ascii")):
                await choose(bid)
                assert await _wait(pilot, done), bid
            await pilot.click("#--content-tab-tab-chat")            # click the tab header
            await pilot.pause(0.2)
            await choose("#opt-images-2")                           # Hide
            assert await _wait(pilot, lambda: app.renderer.images == "hide")
            # XOR without a key is refused (radio snaps back to Off); with a key it arms encryption
            await choose("#opt-default_encryption-2")
            await pilot.pause(0.2)
            assert app.cfg.default_encryption == "off"
            assert screen.query_one("#opt-default_encryption-0").value  # reverted
            screen.query_one("#xor-key", Input).value = "k3y"
            await pilot.click("#save-xor")
            await pilot.pause(0.1)
            await choose("#opt-default_encryption-2")
            assert await _wait(pilot, lambda: app.cfg.default_encryption == "xor")
            assert app.cipher.status().startswith("ENC:XOR")
            await choose("#sw-bell")
            assert await _wait(pilot, lambda: not app.notifier.bell)
            await pilot.click("#--content-tab-tab-net")
            await pilot.pause(0.2)
            await choose("#sw-auto_open_captcha_browser")
            assert await _wait(pilot, lambda: not app.cfg.auto_open_captcha_browser)
            api = screen.query_one("#api-url", Input)
            api.focus()
            api.value = "ftp://nope"
            await pilot.press("enter")
            assert app.cfg.api_base_url == "https://discord.com/api/v10"   # invalid -> refused
            api.value = "https://chat.example.org/api/v9/"
            await pilot.press("enter")
            assert app.cfg.api_base_url == "https://chat.example.org/api/v9"
            await pilot.press("escape")
        text = (tmp_path / "config.toml").read_text()
        data = tomllib.loads(text)
        assert text.startswith("# mine")
        assert data["ui"] == {"theme": "green", "density": "compact", "images": "hide"}
        assert data["fonts"]["style"] == "retro-ascii"
        assert data["chat"]["default_encryption"] == "xor" and data["chat"]["default_xor_key"] == "k3y"
        assert data["notify"]["bell"] is False and data["captcha"]["auto_open_browser"] is False
        assert data["api"]["base_url"] == "https://chat.example.org/api/v9"
    finally:
        GUARD.uninstall()


async def test_voice_monitoring_panel_and_controls():
    app = _demo_app()
    try:
        async with app.run_test(size=(150, 45)) as pilot:
            await pilot.pause(0.4)
            lounge = next(i for i in app.main.query("ChannelItem") if i.channel.name == "lounge")
            assert lounge.voice_lines and any("Bob" in l for l in lounge.voice_lines)
            await app.select_channel(lounge.channel)
            assert app.voice is not None and app.voice.status == "monitoring"
            panel = str(app.main.query_one("#voice-panel").render())
            assert "lounge" in panel and "Mic: off" in panel and "monitoring" in panel
            assert any("You" in l for l in lounge.voice_lines)
            app.log_view.focus()
            await pilot.press("m")
            await pilot.pause(0.1)
            assert not app.voice.self_mute and not app.backend._voice["1"].self_mute
            await pilot.press("d")
            await pilot.pause(0.1)
            assert app.voice.self_deaf and app.backend._voice["1"].self_deaf
            await pilot.press("p")
            assert app.voice.activation == "ptt"
            assert "[M] Mic" in _hints(app)
            await pilot.press("l")
            await pilot.pause(0.1)
            assert app.voice is None and not app.main.query_one("#voice-panel").display
            assert not any("You" in l for l in lounge.voice_lines)
    finally:
        GUARD.uninstall()


async def test_accounts_manager_switch_and_remove(tmp_path):
    from xx_kaori.ui.accounts_screen import AccountsScreen
    from xx_kaori.ui.app import KaoriApp

    sessions = SessionStore(tmp_path / "s.json")
    sessions.remember(Profile(User("1", "you", "You")), "user.token-aaaaaaaaaaaaaaaaaaaa")
    sessions.remember(Profile(User("7", "alt", "Alt Account")), "user.token-bbbbbbbbbbbbbbbbbbbb")
    sessions.switch("1")
    made = []

    def factory(token):
        made.append(token)
        b = DemoBackend(Config())
        if token.endswith("b" * 20):
            b.me = User("7", "alt", "Alt Account")
        return b

    lock_down([])
    try:
        app = KaoriApp(Config(), sessions=sessions, backend_factory=factory)
        app.bell = lambda: None
        async with app.run_test(size=(140, 40)) as pilot:
            assert await _wait(pilot, lambda: app.me is not None and app.me.id == "1")
            app.log_view.focus()
            await pilot.press("a")
            assert isinstance(app.screen, AccountsScreen)
            await pilot.press("down", "enter")  # second account -> switch
            assert await _wait(pilot, lambda: app.me is not None and app.me.id == "7")
            assert made == ["user.token-aaaaaaaaaaaaaaaaaaaa", "user.token-bbbbbbbbbbbbbbbbbbbb"]
            assert sessions.active == "7" and app.guilds  # lists reloaded
            await pilot.click("#topbar")  # header click opens the manager too
            assert isinstance(app.screen, AccountsScreen)
            await pilot.press("up", "delete")  # remove the *other* account (confirm)
            await pilot.press("enter")
            assert await _wait(pilot, lambda: len(sessions.accounts) == 1)
            assert sessions.accounts[0].user_id == "7" and app.me.id == "7"
    finally:
        GUARD.uninstall()


async def test_attach_file_picker_drag_drop_and_gif_picker(tmp_path):
    from xx_kaori.ui.pickers import FilePickerScreen, GifPickerScreen

    pic = tmp_path / "shot.png"
    pic.write_bytes(media.demo_image(4))
    app = _demo_app()
    try:
        async with app.run_test(size=(140, 45)) as pilot:
            await pilot.pause(0.3)
            composer = app.main.query_one("#composer", Input)
            # F5 -> file picker, type a path
            await pilot.press("f5")
            assert isinstance(app.screen, FilePickerScreen)
            box = app.screen.query_one("#file-path", Input)
            box.value = str(tmp_path / "nope.txt")
            box.focus()
            await pilot.press("enter")
            assert isinstance(app.screen, FilePickerScreen)  # rejected, still open
            box.value = str(pic)
            await pilot.press("enter")
            assert await _wait(pilot, lambda: any(f.filename == "shot.png" for m in app.messages["110"]
                                                  for f in m.files))
            # drag & drop: the terminal pastes the path, Enter sends the file
            composer.value = f"'{pic}'"
            composer.focus()
            await pilot.press("enter")
            assert await _wait(pilot, lambda: sum(1 for m in app.messages["110"] for f in m.files
                                                  if f.filename == "shot.png") == 2)
            # GIF picker: search, pick, it's sent as a link with a preview
            await pilot.press("f6")
            assert isinstance(app.screen, GifPickerScreen)
            app.screen.query_one("#gif-query", Input).value = "parrot"
            assert await _wait(pilot, lambda: len(app.screen.results) == 1)
            app.screen.query_one("#gif-list").focus()
            await pilot.press("enter")
            assert await _wait(pilot, lambda: any("party-parrot" in m.content for m in app.messages["110"]))
    finally:
        GUARD.uninstall()


async def test_threads_group_dms_unread_and_narrow_screens():
    from xx_kaori.ui.settings_screen import SettingsScreen

    app = _demo_app()
    try:
        async with app.run_test(size=(150, 45)) as pilot:
            await pilot.pause(0.3)
            rows = {i.channel.name or i.channel.label: str(i._label.render()) for i in app.main.query("ChannelItem")}
            assert "└ release-notes" in rows["release-notes"]
            await app.select_guild("@me")
            labels = [i.channel.label for i in app.main.query("ChannelItem")]
            assert "terminal gang" in labels
            await app.jump_to("113")  # open the thread
            assert app.active_channel.is_thread and "v0.4" in " ".join(l.text for l in app.log_view.lines)
            # unread DMs get their own section; R marks read
            app.unread.add("900")
            await app.select_guild("@me", auto_channel=False)
            names = [i.channel.label for i in app.main.query("ChannelItem")]
            assert names[0] == "Unread" and "Alice" in names[1:names.index("All messages")]
            lv = app.main.query_one("#channel-list")
            lv.focus()
            lv.index = names.index("Alice")
            await pilot.press("r")
            assert "900" not in app.unread
            # narrow terminal: dialogs still open and close
            await pilot.resize_terminal(60, 24)
            await pilot.pause(0.1)
            app.log_view.focus()
            await pilot.press("s")
            assert isinstance(app.screen, SettingsScreen)
            await pilot.press("escape")
            await pilot.press("a")
            await pilot.press("escape")
            await pilot.press("v")
            await pilot.press("escape")
            assert app.screen is app.main
    finally:
        GUARD.uninstall()
