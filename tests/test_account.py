from textual.widgets import Input

from xx_kaori.config import Config, ConfigError, load_config
from xx_kaori.fonts import console_mode_active
from xx_kaori.models import Channel, Guild, Message, Overwrite, Role, sort_channels
from xx_kaori.net.backend import DemoBackend
from xx_kaori.permissions import VIEW_CHANNEL, can_view, visible_channels
from xx_kaori.privacy import GUARD, lock_down
from xx_kaori.ui.app import KaoriApp
from xx_kaori.ui.widgets import MemberList, MessageLog, TypingBar

import pytest


# ------------------------------------------------------------------ permissions
def _guild(my_roles, owner="9"):
    roles = {"G": Role("G", "@everyone", VIEW_CHANNEL), "R": Role("R", "mods", 0), "A": Role("A", "admin", 1 << 3)}
    return Guild("G", "g", owner_id=owner, roles=roles, my_roles=my_roles)


def test_channel_visibility_rules():
    hidden = Channel("1", "secret", 0, "G", overwrites=[Overwrite("G", 0, 0, VIEW_CHANNEL)])
    mods = Channel("2", "mods", 0, "G", overwrites=[Overwrite("G", 0, 0, VIEW_CHANNEL), Overwrite("R", 0, VIEW_CHANNEL, 0)])
    personal = Channel("3", "me", 0, "G", overwrites=[Overwrite("G", 0, 0, VIEW_CHANNEL), Overwrite("U", 1, VIEW_CHANNEL, 0)])
    public = Channel("4", "general", 0, "G")
    assert not can_view(_guild([]), "U", hidden)
    assert can_view(_guild(["R"]), "U", mods) and not can_view(_guild([]), "U", mods)
    assert can_view(_guild([]), "U", personal)
    assert can_view(_guild([]), "U", public)
    assert can_view(_guild(["A"]), "U", hidden)           # administrator
    assert can_view(_guild([], owner="U"), "U", hidden)   # owner
    assert can_view(_guild(None), "U", hidden)            # unknown roles -> don't hide


def test_empty_categories_are_hidden():
    cat = Channel("10", "staff", 4, "G")
    inside = Channel("11", "staff-chat", 0, "G", parent_id="10", overwrites=[Overwrite("G", 0, 0, VIEW_CHANNEL)])
    out = visible_channels(_guild([]), "U", sort_channels([cat, inside, Channel("12", "general", 0, "G")]))
    assert [c.name for c in out] == ["general"]


# ------------------------------------------------------------------ models
def test_models_survive_odd_payloads():
    m = Message.from_json({})
    assert m.id == "" and m.author.username == "unknown"
    m = Message.from_json({"id": "5", "channel_id": "1", "author": None, "timestamp": "garbage",
                           "attachments": [{"filename": "a.png", "url": "https://cdn/x"}, "junk"],
                           "reactions": [{"emoji": {"name": "🔥"}, "count": 3, "me": True},
                                         {"emoji": {"name": "kek", "id": "77"}, "count": 1}],
                           "referenced_message": {"id": "4", "author": {"username": "bob"}, "content": "hi\nthere"},
                           "sticker_items": [{"name": "wave"}]})
    assert m.attachments == ["a.png https://cdn/x"] and m.content == "[sticker: wave]"
    assert [(r.emoji, r.count, r.me) for r in m.reactions] == [("🔥", 3, True), (":kek:", 1, False)]
    assert m.reply_to.author == "bob" and m.reply_to.snippet == "hi there"
    dm = Channel.from_json({"id": "9", "type": 1, "recipients": [{"id": "3", "username": "alice"}]})
    assert dm.is_dm and dm.guild_id == "@me" and dm.label == "alice"
    g = Guild.from_json({"id": "1", "properties": {"name": "Props Guild", "owner_id": "2"}})
    assert g.name == "Props Guild" and g.owner_id == "2"


def test_dm_ordering_by_activity():
    a = Channel("1", "", 1, "@me", last_message_id="5")
    b = Channel("2", "", 1, "@me", last_message_id="50")
    assert [c.id for c in sort_channels([a, b])] == ["2", "1"]


# ------------------------------------------------------------------ config / console
def test_config_account_settings(tmp_path):
    cfg = load_config(env_path=tmp_path / "none", environ={"XDG_CONFIG_HOME": str(tmp_path)})
    assert cfg.gateway_auto and cfg.strict_api_only and cfg.allowed_hosts == {"discord.com"}
    cfg.discovered_gateway_url = "wss://gateway.discord.gg/?v=10&encoding=json"
    assert cfg.allowed_hosts == {"discord.com", "gateway.discord.gg"}
    env = {"XDG_CONFIG_HOME": str(tmp_path), "STRICT_API_ONLY": "false", "XX_KAORI_SESSION": "none",
           "XX_KAORI_CONSOLE": "on", "DISCORD_GATEWAY_URL": "wss://gw.example.org"}
    cfg = load_config(env_path=tmp_path / "none", environ=env)
    assert not cfg.strict_api_only and cfg.session_file == "none" and cfg.console_mode == "on"
    assert cfg.allowed_hosts == {"discord.com", "gw.example.org"}
    with pytest.raises(ConfigError):
        load_config(env_path=tmp_path / "none", environ={**env, "XX_KAORI_CONSOLE": "sometimes"})
    with pytest.raises(ConfigError):
        load_config(env_path=tmp_path / "none", environ={**env, "DISCORD_GATEWAY_URL": "http://not-ws"})


def test_console_mode_detection():
    assert console_mode_active(Config(console_mode="auto"), {"TERM": "linux"})
    assert not console_mode_active(Config(console_mode="auto"), {"TERM": "xterm-256color"})
    assert console_mode_active(Config(console_mode="on"), {"TERM": "xterm-kitty"})
    assert not console_mode_active(Config(console_mode="off"), {"TERM": "linux"})


async def test_console_mode_is_ascii_safe():
    cfg = Config(console_mode="on")
    lock_down([])
    try:
        app = KaoriApp(cfg, DemoBackend(cfg))
        assert app.typo.name == "retro-ascii" and app.emotes.style == "ascii" and not app.perks.animate
        async with app.run_test(size=(120, 35)) as pilot:
            await pilot.pause(0.3)
            text = "\n".join(l.text for l in app.main.query_one(MessageLog).lines)
            assert "x_x" in text  # :skull: rendered as ASCII on a bare TTY
    finally:
        GUARD.uninstall()


# ------------------------------------------------------------------ account UI (demo)
async def test_demo_account_ui_reply_edit_delete_members_typing_history():
    from xx_kaori.ui.screens import PickerScreen

    cfg = Config()
    lock_down([])
    try:
        app = KaoriApp(cfg, DemoBackend(cfg))
        app.bell = lambda: None
        async with app.run_test(size=(160, 45)) as pilot:
            await pilot.pause(0.4)
            members = str(app.main.query_one(MemberList).query_one("#member-text").render())
            assert "Alice" in members and "(idle)" in members and "(dnd)" in members
            assert app.main.query_one("#members").display

            composer = app.main.query_one("#composer", Input)
            # reply + Esc cancel
            await app.run_command("reply 2")
            assert app.reply_to is not None and "replying" in (composer.border_title or "")
            composer.focus()
            await pilot.press("escape")
            assert app.reply_to is None
            # reply and send
            target = app.nth_message(1)
            await app.run_command("reply 1 hi there")
            mine = [m for m in app.messages["110"] if m.author.id == app.me.id][-1]
            assert mine.reply_to.message_id == target.id
            # typing indicator from the echo bot
            await pilot.pause(0.25)
            assert "EchoBot is typing" in str(app.main.query_one(TypingBar).render())
            # edit via /edit (no text -> loads into composer), Enter saves
            await app.run_command("edit")
            assert app.editing is not None and composer.value == "hi there"
            composer.value = "hi there (edited)"
            composer.focus()
            await pilot.press("enter")
            await pilot.pause(0.1)
            assert mine.content == "hi there (edited)" and mine.edited
            # editing someone else's message is refused
            app.start_edit(app.messages["110"][0])
            assert app.editing is None
            # delete with confirmation
            await app.run_command("delete")
            assert isinstance(app.screen, PickerScreen)
            await pilot.press("enter")
            await pilot.pause(0.1)
            assert all(m.id != mine.id for m in app.messages["110"])
            # real reaction toggles count
            await app.run_command("react fire 1")
            newest = app.nth_message(1)
            assert any(r.emoji == "🔥" and r.me for r in newest.reactions)
            await app.run_command("react fire 1")
            assert not any(r.emoji == "🔥" and r.me for r in newest.reactions)
            # older history via Home in the log
            before = len(app.messages["110"])
            app.main.query_one(MessageLog).focus()
            await pilot.press("home")
            await pilot.pause(0.2)
            assert len(app.messages["110"]) > before
            # members toggle, presence
            await pilot.press("ctrl+u")
            assert not app.main.query_one("#members").display
            await app.run_command("presence dnd")
            assert app.backend.presence("1") == "dnd"
            # DMs
            await app.select_guild("@me")
            assert app.active_channel.id == "902"  # most recent DM first (the group DM)
            await app.jump_to("900")
            assert "direct message" in " ".join(l.text for l in app.main.query_one(MessageLog).lines).lower()
            # F12 account picker exists in demo (status only)
            await pilot.press("f12")
            assert isinstance(app.screen, PickerScreen) and "Kaori" not in app.screen.title_text
            await pilot.press("escape")
    finally:
        GUARD.uninstall()


async def test_enc_one_shot_vs_armed_and_shortcuts():
    cfg = Config()
    lock_down([])
    try:
        app = KaoriApp(cfg, DemoBackend(cfg))
        app.bell = lambda: None
        async with app.run_test(size=(140, 40)) as pilot:
            await pilot.pause(0.3)

            def mine():
                return [m.content for m in app.messages["110"] if m.author.id == app.me.id]

            await app.run_command("enc xor mykey секрет")       # one message
            assert mine()[-1].startswith("[ENC:XOR] ") and app.cipher.armed is None
            await app.run_command("rot13 hello")
            assert mine()[-1] == "[ENC:ROT13] uryyb"
            await app.run_command("b64 hi")
            assert mine()[-1].startswith("[ENC:B64] ")
            await app.run_command("enc rev 2")                   # armed for 2
            assert app.cipher.status() == "ENC:REV ×2"
            await app.send_text("abc")
            await app.send_text("def")
            await app.send_text("plain")
            assert mine()[-3:] == ["[ENC:REV] cba", "[ENC:REV] fed", "plain"]
            text = " ".join(l.text for l in app.main.query_one(MessageLog).lines)
            assert "секрет" in text and "hello" in text
    finally:
        GUARD.uninstall()
