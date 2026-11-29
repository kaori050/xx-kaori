import json
import os
from datetime import datetime, timedelta, timezone

import pytest

from xx_kaori.config import ConfigError
from xx_kaori.emotes import EmoteBook
from xx_kaori.models import Channel, Message, User
from xx_kaori.notify import Notifier
from xx_kaori.perks import (
    Badge, PerkSettings, gradient, hashed_colour, nick_text, parse_badge, rainbow,
    render_badge, split_message,
)
from xx_kaori.search import fuzzy_score, parse_query, search_channels, search_messages, snippet
from xx_kaori.store import Store
from xx_kaori.themes import BUILTIN

P = BUILTIN["black"]
ALICE = User("3", "alice", "Alice")
ME = User("1", "you", "You")


def msg(id, content, author=ALICE, channel="10", minutes=0, mentions=None):
    return Message(id, channel, author, content,
                   datetime(2026, 11, 29, 12, 0, tzinfo=timezone.utc) + timedelta(minutes=minutes),
                   mentions=mentions or [])


# ------------------------------------------------------------------ perks
def _look(text):
    return f"{text.style}|{text.spans}"


def test_badges_parse_and_validate():
    assert parse_badge("NITRO:rainbow") == Badge("NITRO", "rainbow")
    assert parse_badge({"text": "VIP", "style": "blink", "colour": "#ff0"}).colour == "#ff0"
    with pytest.raises(ConfigError):
        parse_badge("X:sparkly")
    with pytest.raises(ConfigError):
        parse_badge(":blink")


def test_badge_animation_frames_differ():
    for style in ("blink", "rainbow", "pulse"):
        b = Badge("NITRO", style)
        frames = {_look(render_badge(b, P, f)) for f in range(6)}
        assert len(frames) > 1, style
        assert render_badge(b, P, 0).plain == " NITRO "
    # animation off -> static rendering
    assert _look(render_badge(Badge("X", "rainbow"), P, 0, animate=False)) == \
        _look(render_badge(Badge("X", "rainbow"), P, 3, animate=False))


def test_perk_settings_from_config():
    s = PerkSettings.from_config({
        "badges": ["BOOST:pulse"], "status": ":fire: hi", "animate": False,
        "nick_colors": {"Alice": "rainbow", "bob": "gradient:#f00:#00f", "carol": "#abcdef"},
        "divider": "=",
    })
    assert [b.text for b in s.badges] == ["BOOST"] and not s.any_animated
    assert s.nick_colours["alice"] == "rainbow"
    for bad in ({"divider": "=="}, {"nick_colours": {"x": "gradient:#f00"}}, {"nick_colours": {"x": "nope"}}):
        with pytest.raises(ConfigError):
            PerkSettings.from_config(bad)


def test_nick_colours():
    s = PerkSettings(nick_colours={"alice": "rainbow", "you": "#123456"})
    assert len({sp.style for sp in nick_text("Alice", "3", "alice", s, "#fff").spans}) > 1
    assert "#123456" in str(nick_text("You", "1", "you", s, "#fff").style)
    assert hashed_colour("42") == hashed_colour("42")
    assert gradient("abcd", ["#ff0000", "#0000ff"]).spans[0].style != gradient("abcd", ["#ff0000", "#0000ff"]).spans[-1].style
    assert rainbow("hi").plain == "hi"


@pytest.mark.parametrize("size", [10, 2500, 4100, 7999])
def test_split_message_respects_limit_and_keeps_text(size):
    words = " ".join(f"w{i}" for i in range(size))[:size]
    chunks = split_message(words, 2000)
    assert all(len(c) <= 2000 for c in chunks)
    assert " ".join(chunks).split() == words.split()


def test_split_message_reopens_code_fences():
    text = "```\n" + "\n".join("x" * 50 for _ in range(100)) + "\n```"
    chunks = split_message(text, 2000)
    assert len(chunks) > 1
    assert all(c.count("```") % 2 == 0 for c in chunks)


# ------------------------------------------------------------------ emotes
def test_emote_expand_and_code_spans_untouched():
    book = EmoteBook()
    assert book.expand("hot :fire: :skull: :unknown:") == "hot 🔥 💀 :unknown:"
    assert book.expand("`:fire:` and ```\n:skull:\n``` :cat:") == "`:fire:` and ```\n:skull:\n``` 🐱"
    ascii_book = EmoteBook(style="ascii")
    assert ascii_book.expand(":skull: :shrug:") == "x_x ¯\\_(ツ)_/¯"


def test_emote_segments_and_custom():
    book = EmoteBook.from_config({"custom": {"lgtm": "✅"}, "stickers": {"duck": "<(o )___"}})
    assert book.segments("ok :lgtm: :nope:") == [("ok ", False), ("✅", True), (" :nope:", False)]
    assert book.sticker_message("duck") == "```\n<(o )___\n```"
    assert book.sticker_message("missing") is None
    assert "cat" in book.sticker_names() and "duck" in book.sticker_names()
    with pytest.raises(ConfigError):
        EmoteBook.from_config({"style": "klingon"})
    with pytest.raises(ConfigError):
        EmoteBook.from_config({"custom": {"bad name!": "x"}})


# ------------------------------------------------------------------ store
def test_store_persists_bookmarks_reactions_macros(tmp_path):
    path = tmp_path / "state.json"
    chan = Channel("10", "general", 0, "100")
    s = Store(path)
    m = msg("1", "hello")
    assert s.add_bookmark(m, chan, "note") and not s.add_bookmark(m, chan)
    assert s.toggle_reaction("1", "🔥") is True
    s.set_macro("GM", "good morning")
    s.set_perk("status", "busy")
    assert oct(os.stat(path).st_mode & 0o777) == "0o600"

    s2 = Store(path)
    assert s2.is_bookmarked("1") and s2.bookmarks[0].note == "note"
    assert s2.reactions("1") == ["🔥"] and s2.macros == {"gm": "good morning"}
    assert s2.get_perk("status") == "busy"
    assert s2.toggle_reaction("1", "🔥") is False and s2.reactions("1") == []
    assert s2.remove_bookmark("1") and not s2.is_bookmarked("1")


def test_store_survives_corrupt_file(tmp_path):
    path = tmp_path / "state.json"
    path.write_text("{not json")
    s = Store(path)
    assert s.load_error and s.bookmarks == []
    assert (tmp_path / "state.corrupt.json").exists()
    path.write_text(json.dumps({"bookmarks": "oops", "macros": {"a": "b"}}))
    s = Store(path)
    assert s.bookmarks == [] and s.macros == {"a": "b"}


def test_memory_store_writes_nothing(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    s = Store(None)
    s.set_macro("x", "y")
    assert list(tmp_path.iterdir()) == []


# ------------------------------------------------------------------ search
def test_parse_query():
    q = parse_query('from:@Alice in:#gen "exact phrase" Word is:saved')
    assert (q.author, q.channel, q.terms, q.saved_only) == ("alice", "gen", ["exact phrase", "word"], True)
    assert parse_query("#gen").channel_search == "gen"
    assert parse_query('unbalanced "quote').terms == ["unbalanced", '"quote']


def test_search_messages_filters_and_decodes():
    from xx_kaori.funcrypt import CipherSession, encode
    chans = {"10": Channel("10", "general", 0, "100"), "11": Channel("11", "memes", 0, "100")}
    sess = CipherSession()
    msgs = {
        "10": [msg("1", "Hello world"), msg("2", "bye world", author=ME, minutes=1)],
        "11": [msg("3", encode("rot13", "secret world"), channel="11", minutes=2)],
    }
    hits = search_messages(parse_query("world"), msgs, chans, sess.incoming)
    assert [h.message.id for h in hits] == ["3", "2", "1"]  # newest first
    assert hits[0].text == "secret world"
    assert [h.message.id for h in search_messages(parse_query("world from:you"), msgs, chans)] == ["2"]
    assert [h.message.id for h in search_messages(parse_query("world in:mem"), msgs, chans, sess.incoming)] == ["3"]
    assert search_messages(parse_query("is:saved"), msgs, chans, is_saved=lambda i: i == "1")[0].message.id == "1"


def test_channel_fuzzy_search_and_snippet():
    chans = [Channel("1", "general", 0, "g"), Channel("2", "game-night", 0, "g"), Channel("3", "Voice", 4, "g")]
    assert [c.id for c in search_channels("gen", chans)] == ["1", "2"]  # substring ranks first
    assert [c.id for c in search_channels("gn", chans)] == ["1", "2"]  # tighter subsequence wins
    assert fuzzy_score("zz", "general") is None
    assert snippet("a " * 100 + "needle " + "b " * 100, ["needle"], 30).count("needle") == 1


# ------------------------------------------------------------------ notify
def test_notifier_reasons():
    n = Notifier(keywords=["deploy"])
    assert n.reason(msg("1", "hi <@1>", mentions=["1"]), "1", ["you"], False) == "mention"
    assert n.reason(msg("1", "hey @you look"), "1", ["you"], False) == "mention"
    assert n.reason(msg("1", "hi"), "1", ["you"], True) == "dm"
    assert n.reason(msg("1", "deploy done"), "1", ["you"], False) == "keyword"
    assert n.reason(msg("1", "random"), "1", ["you"], False) is None
    assert n.reason(msg("1", "<@1> mine", author=ME, mentions=["1"]), "1", ["you"], False) is None
    assert Notifier(level="all").reason(msg("1", "random"), "1", [], False) == "message"
    assert Notifier(level="off").reason(msg("1", "<@1>", mentions=["1"]), "1", [], False) is None
    with pytest.raises(ConfigError):
        Notifier.from_config({"level": "loud"})
