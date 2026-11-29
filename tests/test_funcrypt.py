import pytest

from xx_kaori.funcrypt import (
    MAX_MESSAGE_LEN,
    CipherSession,
    FunCryptError,
    decode,
    encode,
    leet,
    mask_key,
    parse_spec,
    rot13,
    sanitize,
    unleet,
)

SAMPLES = ["Hello, World!", "Привет, мир! Ёлка", "mixed 123 🙂 text\nline2", "a"]


@pytest.mark.parametrize("text", SAMPLES)
@pytest.mark.parametrize("mode,key", [
    ("rot13", None), ("caesar", None), ("caesar", "7"), ("caesar", "-30"),
    ("base64", None), ("reverse", None), ("xor", "s3cr3t"), ("xor", "ключ"),
])
def test_roundtrip(mode, key, text):
    wire = encode(mode, text, key)
    assert wire.startswith("[ENC:")
    d = decode(wire, [key] if key else [])
    assert d is not None and d.ok, d
    assert d.text == text


def test_rot13_is_self_inverse_and_scrambles():
    assert rot13("Hello") == "Uryyb"
    assert rot13(rot13("Привет")) == "Привет"
    assert rot13("Привет") != "Привет"


def test_caesar_shift_is_in_tag():
    assert encode("caesar", "abc", "5") == "[ENC:CAESAR+5] fgh"
    assert encode("caesar", "abc") == "[ENC:CAESAR+3] def"


def test_leet_roundtrip_is_approximate_but_keeps_digits():
    wire = encode("leet", "test 42 big")
    assert wire == r"[ENC:LEET] 7357 \4\2 819"
    d = decode(wire)
    assert d.ok and d.text == "test 42 big" and d.note.startswith("≈")
    assert unleet(leet("Agent 007")) == "agent 007"


def test_xor_wrong_or_missing_key_is_graceful():
    wire = encode("xor", "top secret joke", "right")
    for keys, note in (([], "no key"), (["wrong"], "wrong key")):
        d = decode(wire, keys)
        assert d is not None and not d.ok and d.note == note
        assert d.text == wire.split("] ", 1)[1]  # garbled payload shown as-is
    d = decode(wire, ["wrong", "right"])  # tries every known key
    assert d.ok and d.text == "top secret joke"


@pytest.mark.parametrize("content", [
    "[ENC:B64] !!!not base64!!!",
    "[ENC:XOR] @@@",
    "[ENC:B64] _w",            # decodes to invalid utf-8
    "[ENC:ZZZ] whatever",      # unknown mode
    "[ENC:XOR]",
])
def test_corrupted_payloads_never_raise(content):
    d = decode(content, ["k"])
    assert d is not None and not d.ok


def test_plain_messages_are_untouched():
    assert decode("just a normal message [ENC: not a tag]") is None
    assert decode("") is None


def test_prefix_before_tag_is_kept():
    d = decode("echo: " + encode("reverse", "abc"))
    assert d.ok and d.prefix == "echo: " and d.text == "abc"


def test_sanitize_strips_terminal_control_chars():
    evil = "hi\x1b[2J\x07‮boom"
    clean = sanitize(evil)
    assert "\x1b" not in clean and "\x07" not in clean and "‮" not in clean
    d = decode(encode("base64", evil))
    assert d.ok and "\x1b" not in d.text


def test_length_limit():
    with pytest.raises(FunCryptError):
        encode("base64", "x" * MAX_MESSAGE_LEN)


@pytest.mark.parametrize("bad", [("xor", "text", None), ("nope", "x", None), ("caesar", "x", "abc")])
def test_encode_errors(bad):
    mode, text, key = bad
    with pytest.raises(FunCryptError):
        encode(mode, text, key)


def test_parse_spec_forms():
    s, c = parse_spec("xor secret hello there")
    assert (s.mode, s.key, s.rest, c) == ("xor", "secret", "hello there", None)
    s, _ = parse_spec("xor:pw hi")
    assert (s.key, s.rest) == ("pw", "hi")
    s, _ = parse_spec("b64 hi")
    assert s.mode == "base64"
    s, c = parse_spec("caesar:4 2", want_count=True)
    assert (s.key, c) == ("4", 2)
    with pytest.raises(FunCryptError):
        parse_spec("xor")
    with pytest.raises(FunCryptError):
        parse_spec("rot13 abc", want_count=True)


def test_session_armed_mode_counts_down_and_turns_off():
    sess = CipherSession()
    assert sess.outgoing("plain") == "plain"
    spec, count = parse_spec("rot13 2", want_count=True)
    sess.arm(spec, count)
    assert sess.status() == "ENC:ROT13 ×2"
    assert sess.outgoing("a").startswith("[ENC:ROT13]")
    assert sess.outgoing("b").startswith("[ENC:ROT13]")
    assert sess.outgoing("c") == "c" and sess.armed is None


def test_session_xor_key_remembered_and_decode_toggle():
    sess = CipherSession()
    spec, _ = parse_spec("xor pw hello")
    wire = sess.encode_once(spec, spec.rest)
    assert sess.keys == ["pw"]
    assert sess.incoming(wire).ok
    sess.show_decoded = False
    d = sess.incoming(wire)
    assert not d.ok and d.note == "raw"


def test_mask_key():
    assert mask_key("secret") == "s****t"
    assert mask_key("ab") == "**"
