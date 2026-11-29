from xx_kaori.config import Config
from xx_kaori.net.backend import DemoBackend
from xx_kaori.privacy import lock_down, GUARD
from xx_kaori.ui.app import KaoriApp
from xx_kaori.ui.widgets import ChannelItem, MessageLog
from textual.widgets import Input


async def test_demo_ui_flow(tmp_path):
    cfg = Config()
    lock_down([])  # demo: no network at all
    try:
        app = KaoriApp(cfg, DemoBackend(cfg))
        async with app.run_test(size=(140, 40)) as pilot:
            await pilot.pause(0.3)
            assert app.active_channel is not None and app.active_channel.name == "general"
            log = app.query_one(MessageLog)
            assert len(log.lines) >= 3

            for name in ("blue", "green", "black"):
                await pilot.press("f2")
                assert app.theme_name == name
            app.query_one("#composer", Input).value = "/theme green"
            await pilot.press("enter")
            assert app.theme == "xx-kaori-green"
            bg = app.query_one("#messages").styles.background
            assert bg.hex.lower() == "#041208"

            app.query_one("#composer", Input).value = "hello world"
            await pilot.press("enter")
            await pilot.pause(0.8)
            contents = [m.content for m in app.messages[app.active_channel.id]]
            assert "hello world" in contents and "echo: hello world" in contents

            # switch channel via list
            await pilot.press("ctrl+l")
            chans = [c for c in app.query(ChannelItem) if c.channel.name == "themes"]
            await app.select_channel(chans[0].channel)
            assert app.active_channel.name == "themes"
            app.save_screenshot("demo.svg", path=str(tmp_path))
        assert GUARD.blocked == []
    finally:
        GUARD.uninstall()


async def test_fun_encryption_in_ui():
    from xx_kaori.ui.widgets import MessageLog as ML
    cfg = Config()
    lock_down([])
    try:
        app = KaoriApp(cfg, DemoBackend(cfg))
        async with app.run_test(size=(140, 40)) as pilot:
            await pilot.pause(0.3)
            composer = app.query_one("#composer", Input)
            cid = app.active_channel.id

            async def submit(text):
                composer.value = text
                await pilot.press("enter")
                await pilot.pause(0.05)

            await submit("/s rot13 секретная шутка")
            await submit(">>xor:pw тайна")
            await submit("/enc b64 1")
            assert composer.border_title and "B64" in composer.border_title
            await submit("armed once")
            await submit("plain again")
            assert composer.border_title is None
            await pilot.pause(0.6)

            sent = [m.content for m in app.messages[cid] if m.author.id == app.me.id]
            assert sent[0].startswith("[ENC:ROT13] ") and "секретная" not in sent[0]
            assert sent[1].startswith("[ENC:XOR] ")
            assert sent[2].startswith("[ENC:B64] ")
            assert sent[3] == "plain again"

            log = app.query_one(ML)
            rendered = "\n".join(line.text for line in log.lines)
            assert "[ENC:ROT13]" in rendered and "секретная шутка" in rendered
            assert "тайна" in rendered and "armed once" in rendered
            assert "(decoded)" in rendered

            # forget keys -> xor message shows ciphertext, no crash
            await submit("/key clear")
            rendered = "\n".join(line.text for line in log.lines)
            assert "тайна" not in rendered and "(no key)" in rendered
            await submit("/key pw")
            rendered = "\n".join(line.text for line in log.lines)
            assert "тайна" in rendered

            await submit("/s xor")  # missing key -> error line, nothing sent
            assert len([m for m in app.messages[cid] if m.author.id == app.me.id]) == 4
            pass
    finally:
        GUARD.uninstall()


async def test_nitro_and_productivity_features(tmp_path):
    from xx_kaori.store import Store
    from xx_kaori.ui.screens import HelpScreen, PickerScreen
    from xx_kaori.ui.widgets import MessageLog as ML, TopBar

    cfg = Config()
    cfg.macros = {"gm": "good morning {channel} :coffee:"}
    lock_down([])
    store = Store(tmp_path / "state.json")
    try:
        app = KaoriApp(cfg, DemoBackend(cfg), store)
        bells = []
        app.bell = lambda: bells.append(1)
        async with app.run_test(size=(150, 45)) as pilot:
            await pilot.pause(0.3)
            composer = app.query_one("#composer", Input)
            cid = app.active_channel.id

            async def submit(text, wait=0.05):
                composer.value = text
                await pilot.press("enter")
                await pilot.pause(wait)

            def mine(channel=cid):
                return [m for m in app.messages[channel] if m.author.id == app.me.id]

            def rendered():
                return "\n".join(line.text for line in app.query_one(ML).lines)

            # badges animate in the top bar
            await pilot.pause(0.8)
            assert app.frame > 0
            assert "NITRO" in str(app.query_one(TopBar).render())

            # emote shortcodes expand on send, render coloured on receive
            await submit("hot :fire: take")
            assert mine()[-1].content == "hot 🔥 take"
            assert "🔥 💀 🐱" in rendered()  # seeded message with :fire: :skull: :cat:

            # macro with placeholders
            await submit("/m gm")
            assert mine()[-1].content == "good morning general ☕"

            # sticker
            await submit("/sticker cat")
            assert mine()[-1].content.startswith("```\n /\\_/\\")

            # long message gets split
            await submit("x " * 1500, wait=0.7)  # let echo replies land
            parts = mine()[-2:]
            assert all(p.content.startswith("x") and len(p.content) <= 2000 for p in parts)
            assert sum(p.content.count("x") for p in parts) == 1500

            # status / badge / banner
            await submit("/status :zap: shipping")
            assert store.get_perk("status") == ":zap: shipping"
            await submit("/badge add VIP blink")
            assert [b.text for b in app.perks.badges] == ["NITRO", "BOOST", "VIP"]
            await submit("/banner KAORI")
            assert "KAORI" in rendered() and "╔" in rendered()

            # bookmarks + local reactions
            await submit("/save 2 remember this")
            assert len(store.bookmarks) == 1 and store.bookmarks[0].note == "remember this"
            target = app.nth_message(1)
            await submit("/lreact skull")
            assert store.reactions(target.id) == ["💀"]
            assert "⟨💀⟩" in rendered() and "★" in rendered()

            # find -> picker with hits
            await submit("/find morning")
            assert isinstance(app.screen, PickerScreen)
            await pilot.press("escape")
            await submit("/find nothing-matches-this")
            assert "no matches" in rendered()

            # mention in another channel -> bell + highlight
            await submit("ping", wait=1.0)
            assert bells, "bell should ring on mention"
            assert "111" in app.mentions
            flagged = [i for i in app.query("ChannelItem") if i.channel.id == "111"][0]
            assert flagged.has_class("mention")
            await submit("/bell off")
            assert app.notifier.bell is False and store.get_setting("bell") is False

            # jump via /go clears the mention flag
            await submit("/go themes")
            assert app.active_channel.id == "111" and "111" not in app.mentions

            # help screen via F1, closes with Esc
            await pilot.press("f1")
            assert isinstance(app.screen, HelpScreen)
            app.save_screenshot("help.svg", path=str(tmp_path))
            await pilot.press("escape")
            assert not isinstance(app.screen, HelpScreen)

            # Ctrl+K picker -> action picker -> react
            await pilot.press("ctrl+k")
            assert isinstance(app.screen, PickerScreen)
            await pilot.press("enter")          # newest message (Alice's mention — not ours)
            await pilot.pause(0.05)
            labels = [o[0] for o in app.screen.items]
            assert labels[0] == "↩ Reply" and not any("Edit" in l for l in labels)
            idx = next(i for i, l in enumerate(labels) if l == "React 🔥 on Discord")
            await pilot.press(*(["down"] * idx), "enter")
            await pilot.pause(0.2)
            newest = app.messages["111"][-1]
            assert any(r.emoji == "🔥" and r.me and r.count == 1 for r in newest.reactions)

            await submit("/go general")
            app.save_screenshot("features.svg", path=str(tmp_path))
        # persisted across restarts
        assert Store(tmp_path / "state.json").get_perk("banner") == "KAORI"
        assert GUARD.blocked == []
    finally:
        GUARD.uninstall()


async def test_font_switching_and_persistence(tmp_path):
    import tomllib
    from xx_kaori.ui.widgets import ChannelItem as CI, GuildItem, TopBar, MessageLog as ML

    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text('# my config\n[ui]\ntheme = "black"\n')
    cfg = Config(config_path=str(cfg_file))
    cfg.perks = {"banner": "KAORI"}
    lock_down([])
    try:
        app = KaoriApp(cfg, DemoBackend(cfg))
        async with app.run_test(size=(140, 40)) as pilot:
            await pilot.pause(0.3)
            assert app.typo.name == "default"
            await pilot.press("f10")
            assert app.typo.name == "bold-headers"
            assert app.query_one("#guilds").border_title == "SERVERS"
            rendered = "\n".join(l.text for l in app.query_one(ML).lines)
            assert "█" in rendered  # pixel-font banner
            await pilot.press("ctrl+o")
            assert app.typo.name == "nerd-icons"
            assert app.query(CI).first().channel and "" in str(
                [i for i in app.query(CI) if i.channel.name == "general"][0]._label.render())
            app.query_one("#composer", Input).value = "/font retro-ascii"
            await pilot.press("enter")
            await pilot.pause(0.05)
            assert app.typo.name == "retro-ascii"
            assert app.query_one("#guilds").border_title == "S E R V E R S"
            assert "[NITRO]" in str(app.query_one(TopBar).render())
            g = [i for i in app.query(GuildItem)][1]
            assert str(g._label.render()).startswith("* ")
            rendered = "\n".join(l.text for l in app.query_one(ML).lines)
            assert "# #" in rendered or "###" in rendered  # '#' ink banner
            app.query_one("#composer", Input).value = "/font comic"
            await pilot.press("enter")
            assert app.typo.name == "retro-ascii"  # unknown style rejected, nothing breaks
            await app.run_command("theme blue")
            await app.run_command("termfont size 15")
            await app.run_command("termfont family Iosevka Term")
            await app.run_command("termfont kitty")
            rendered = "\n".join(l.text for l in app.query_one(ML).lines)
            assert "font_family Iosevka Term" in rendered and "font_size 15" in rendered
            await app.run_command("termfont family bad\"name")
            assert app.cfg.terminal_font_family == "Iosevka Term"
        data = tomllib.loads(cfg_file.read_text())
        assert cfg_file.read_text().startswith("# my config")
        assert data["fonts"] == {"style": "retro-ascii", "size": 15.0, "family": "Iosevka Term"}
        assert data["ui"]["theme"] == "blue"
    finally:
        GUARD.uninstall()


async def test_modals_layout_history_and_empty_guilds():
    from xx_kaori.ui.screens import HelpScreen, PickerScreen

    class NoGuilds(DemoBackend):
        async def guilds(self):
            return []

    cfg = Config()
    lock_down([])
    try:
        app = KaoriApp(cfg, NoGuilds(cfg))
        async with app.run_test(size=(140, 40)) as pilot:
            await pilot.pause(0.3)
            assert app.active_guild == "@me"  # falls back to DMs instead of an empty screen
            log = "\n".join(l.text for l in app.query_one(MessageLog).lines)
            assert "isn't in any server" in log

            # F1 toggles help instead of stacking; Ctrl+K inside a dialog is ignored
            await pilot.press("f1")
            assert isinstance(app.screen, HelpScreen)
            await pilot.press("f1")
            assert not isinstance(app.screen, HelpScreen)
            await pilot.press("ctrl+b")
            assert isinstance(app.screen, PickerScreen)
            depth = len(app.screen_stack)
            await pilot.press("ctrl+k", "ctrl+b", "f1")
            await pilot.pause(0.05)
            assert len(app.screen_stack) == depth + 1  # only help opened on top
            await pilot.press("escape", "escape")
            assert len(app.screen_stack) == 1

            # input history
            composer = app.query_one("#composer", Input)
            for text in ("first", "second"):
                composer.value = text
                await pilot.press("enter")
            composer.focus()
            await pilot.press("up")
            assert composer.value == "second"
            await pilot.press("up")
            assert composer.value == "first"
            await pilot.press("down", "down")
            assert composer.value == ""

            # narrow terminal hides side columns instead of crushing the chat
            await pilot.resize_terminal(90, 30)
            await pilot.pause(0.1)
            assert not app.query_one("#guilds").display and app.query_one("#channels").display
            await pilot.resize_terminal(60, 30)
            await pilot.pause(0.1)
            assert not app.query_one("#channels").display
            await pilot.resize_terminal(140, 40)
            await pilot.pause(0.1)
            assert app.query_one("#guilds").display
    finally:
        GUARD.uninstall()


async def test_theme_font_and_events_while_dialog_open():
    """Regression: these used to query the dialog screen and crash with NoMatches."""
    from xx_kaori.ui.screens import HelpScreen

    cfg = Config()
    lock_down([])
    try:
        app = KaoriApp(cfg, DemoBackend(cfg))
        app.bell = lambda: None
        async with app.run_test(size=(140, 40)) as pilot:
            await pilot.pause(0.3)
            await pilot.press("f1")
            assert isinstance(app.screen, HelpScreen)
            await pilot.press("f2", "f10", "f8", "f9")
            await pilot.pause(0.8)  # animation ticks while the dialog is open
            assert app.theme_name == "blue" and app.typo.name == "bold-headers"
            assert app.main.query_one("#guilds").border_title == "SERVERS"
            await app.backend._mention("111")  # live mention arrives behind the dialog
            assert "111" in app.mentions
            await pilot.press("escape")
        # leaving run_test shut the app down cleanly with timers still registered
    finally:
        GUARD.uninstall()
