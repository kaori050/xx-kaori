import socket

import pytest

from xx_kaori.config import ConfigError, load_config
from xx_kaori.privacy import NetworkGuard, BlockedConnectionError
from xx_kaori.themes import build_palettes, next_theme


def test_env_overrides_api_url(tmp_path):
    (tmp_path / "config.toml").write_text('[api]\nbase_url = "https://toml.example/api"\n')
    (tmp_path / ".env").write_text("DISCORD_API_URL=https://dotenv.example/api/\n")
    cfg = load_config(tmp_path / "config.toml", tmp_path / ".env",
                      environ={"DISCORD_API_URL": "https://env.example/api/v9"})
    assert cfg.api_base_url == "https://env.example/api/v9"
    assert "env.example" in cfg.allowed_hosts


def test_dotenv_beats_toml(tmp_path):
    (tmp_path / "config.toml").write_text('[api]\nbase_url = "https://toml.example/api"\n')
    (tmp_path / ".env").write_text("API_BASE_URL='https://dotenv.example/api/'\n")
    cfg = load_config(tmp_path / "config.toml", tmp_path / ".env", environ={})
    assert cfg.api_base_url == "https://dotenv.example/api"


def test_telemetry_true_rejected(tmp_path):
    with pytest.raises(ConfigError):
        load_config(env_path=tmp_path / "none", environ={"TELEMETRY_ENABLED": "true"})


def test_theme_overrides_and_custom():
    p = build_palettes({"green": {"accent": "#00ff00"}, "amber": {"base": "black", "accent": "#ffb000"}})
    assert p["green"].accent == "#00ff00"
    assert p["amber"].background == "#000000"
    with pytest.raises(ConfigError):
        build_palettes({"blue": {"accent": "not-a-colour"}})
    assert next_theme("green", ["black", "blue", "green"]) == "black"


def test_network_guard_blocks_other_hosts():
    g = NetworkGuard()
    g.allow(["127.0.0.1"])
    g.install()
    try:
        with pytest.raises(BlockedConnectionError):
            socket.getaddrinfo("example.com", 443)
        s = socket.socket()
        with pytest.raises(BlockedConnectionError):
            s.connect(("93.184.215.14", 443))
        s.close()
    finally:
        g.uninstall()
