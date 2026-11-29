import json
import tomllib

import pytest

from xx_kaori import fonts
from xx_kaori.config import ConfigError, Symbols, default_config_path, load_config
from xx_kaori.config_writer import set_value


def test_all_styles_and_cycle():
    assert list(fonts.FONT_ORDER) == ["default", "bold-headers", "nerd-icons", "retro-ascii"]
    seen, cur = [], "default"
    for _ in range(4):
        cur = fonts.next_font_style(cur)
        seen.append(cur)
    assert seen == ["bold-headers", "nerd-icons", "retro-ascii", "default"]
    with pytest.raises(ConfigError):
        fonts.get_font_style("comic-sans")
    assert fonts.get_font_style(" Bold-Headers ").name == "bold-headers"
    assert fonts.get_font_style("mono-bold").name == "bold-headers"      # old names still work
    assert fonts.get_font_style("nerd-glyphs").name == "nerd-icons"


def test_style_symbols_and_titles():
    base = Symbols()
    retro = fonts.get_font_style("retro-ascii")
    sym = retro.apply_symbols(base)
    assert sym.text_channel == "#" and sym.encrypted == "[x]"
    assert all(ord(c) < 128 for c in (sym.guild + sym.dm + sym.unread + sym.online + sym.offline))
    assert retro.title("dm") == "D M"
    assert fonts.get_font_style("bold-headers").title("servers") == "SERVERS"
    nerd = fonts.get_font_style("nerd-icons").apply_symbols(base)
    assert nerd.guild == "" and nerd.encrypted == ""
    assert fonts.get_font_style("default").apply_symbols(base) == base


def test_pixel_banner():
    big = fonts.pixel_banner("Hi 1", ink="#")
    rows = big.split("\n")
    assert len(rows) == 5 and rows[0].startswith("# #")
    assert fonts.pixel_banner("WAY TOO LONG FOR THIS", ink="#", max_width=10) is None
    assert fonts.pixel_banner("", ink="#") is None
    assert fonts.pixel_banner("ПРИВЕТ", ink="#") is None  # no glyphs -> caller falls back


@pytest.mark.parametrize("term", fonts.TERMINALS)
def test_terminal_snippets_are_valid(term):
    snip = fonts.terminal_snippet(term, "Iosevka Term", 14.5)
    assert "Iosevka" in snip.text and snip.how_to
    if snip.filename.endswith(".toml"):
        data = tomllib.loads(snip.text)
        assert data["font"]["normal"]["family"] == "Iosevka Term" and data["font"]["size"] == 14.5
    if snip.filename.endswith(".json"):
        json.loads(snip.text)


def test_snippet_rejects_injection_and_bad_sizes():
    for bad in ('Evil"\nshell = rm', "x" * 80, "", "a=b"):
        with pytest.raises(ConfigError):
            fonts.terminal_snippet("kitty", bad, 12)
    for size in (2, 100, "big"):
        with pytest.raises(ConfigError):
            fonts.terminal_snippet("kitty", "Mono", size)
    with pytest.raises(ConfigError):
        fonts.terminal_snippet("hyperterminal", "Mono", 12)


def test_detect_terminal():
    assert fonts.detect_terminal({"KITTY_WINDOW_ID": "1"}) == "kitty"
    assert fonts.detect_terminal({"TERM_PROGRAM": "iTerm.app"}) == "iterm2"
    assert fonts.detect_terminal({"TERM_PROGRAM": "WezTerm"}) == "wezterm"
    assert fonts.detect_terminal({"TERM": "foot"}) == "foot"
    assert fonts.detect_terminal({"ALACRITTY_WINDOW_ID": "9"}) == "alacritty"
    assert fonts.detect_terminal({}) is None


def test_export_snippet(tmp_path):
    snip = fonts.terminal_snippet("foot", "Mono", 12)
    path = fonts.export_snippet(snip, tmp_path / "f")
    assert path.read_text() == "# XX Kaori font\n[main]\nfont=Mono:size=12\n"


def test_apply_live_non_kitty():
    assert "can't change fonts" in fonts.apply_live("alacritty", 12)


# ------------------------------------------------------------------ config persistence
def test_config_writer_preserves_comments(tmp_path):
    p = tmp_path / "config.toml"
    p.write_text('# top comment\n[ui]\ntheme = "black"   # inline\nborder = "round"\n\n[api]\ntoken = ""\n')
    set_value(p, "ui", "theme", "green")
    set_value(p, "fonts", "style", "retro-ascii")
    set_value(p, "fonts", "size", 15.0)
    set_value(p, "api", "request_timeout_ms", 513)
    text = p.read_text()
    assert "# top comment" in text and "# inline" in text
    data = tomllib.loads(text)
    assert data["ui"] == {"theme": "green", "border": "round"}
    assert data["fonts"] == {"style": "retro-ascii", "size": 15.0}
    assert data["api"]["request_timeout_ms"] == 513
    with pytest.raises(ConfigError):
        set_value(p, "ui]\nevil", "x", "y")


def test_config_writer_creates_file(tmp_path):
    p = tmp_path / "new" / "config.toml"
    set_value(p, "fonts", "family", 'Fira "Code"')
    assert tomllib.loads(p.read_text())["fonts"]["family"] == 'Fira "Code"'


def test_load_config_fonts_section_and_env(tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text('[fonts]\nstyle = "nerd-icons"\nfamily = "Hack Nerd Font"\nsize = 11\nterminal = "foot"\n')
    cfg = load_config(cfg_file, tmp_path / "none.env", environ={})
    assert (cfg.font_style, cfg.terminal_font_family, cfg.terminal_font_size, cfg.terminal) == \
        ("nerd-icons", "Hack Nerd Font", 11.0, "foot")
    assert cfg.config_path == str(cfg_file)
    cfg = load_config(cfg_file, tmp_path / "none.env", environ={"XX_KAORI_FONT": "bold-headers"})
    assert cfg.font_style == "bold-headers"


def test_default_config_location_is_xdg(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    env = {"XDG_CONFIG_HOME": str(tmp_path / "xdg")}
    assert default_config_path(env) == tmp_path / "xdg" / "xx-kaori" / "config.toml"
    cfg = load_config(environ=env)
    assert cfg.config_path == str(tmp_path / "xdg" / "xx-kaori" / "config.toml")
    (tmp_path / "xdg" / "xx-kaori").mkdir(parents=True)
    (tmp_path / "xdg" / "xx-kaori" / "config.toml").write_text('[ui]\ntheme = "blue"\n')
    assert load_config(environ=env).theme == "blue"


def test_invalid_toml_is_a_config_error(tmp_path):
    p = tmp_path / "config.toml"
    p.write_text("[ui\ntheme = ")
    with pytest.raises(ConfigError, match="invalid TOML"):
        load_config(p, tmp_path / "none.env", environ={})
    with pytest.raises(ConfigError):
        load_config(tmp_path / "missing.toml", environ={})
    with pytest.raises(ConfigError, match="STRICT_API_ONLY"):
        load_config(environ={"STRICT_API_ONLY": "maybe"}, env_path=tmp_path / "none.env")
