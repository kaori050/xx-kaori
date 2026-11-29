"""Configuration loading.

Precedence (lowest -> highest):
    built-in defaults  <  config.toml  <  .env file  <  process environment

Every network endpoint is derived from configuration; nothing is hardcoded
without an override.  Keys accepted from env / .env:

    DISCORD_API_URL / API_BASE_URL   REST base, e.g. https://discord.com/api/v10
    DISCORD_GATEWAY_URL              Gateway websocket URL
    DISCORD_TOKEN                    Auth token
    DISCORD_AUTH_SCHEME              "Bot" | "Bearer" | "raw"
    DISCORD_INTENTS                  Gateway intents bitmask
    TELEMETRY_ENABLED                must be false (anything else is rejected)
    XX_KAORI_THEME                   black | blue | green
    XX_KAORI_CONFIG                  path to config.toml (default: ./config.toml, then
                                     ~/.config/xx-kaori/config.toml)
    XX_KAORI_FONT                    in-app font style: default | mono-bold | nerd-glyphs | retro-ascii
    XX_KAORI_DATA                    local state file (bookmarks, macros…), "none" = memory
    XX_KAORI_BELL                    true/false: terminal bell on mentions
"""

from __future__ import annotations

import os
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Mapping
from urllib.parse import urlsplit

DEFAULT_API_BASE_URL = "https://discord.com/api/v10"
DEFAULT_GATEWAY_URL = "wss://gateway.discord.gg/?v=10&encoding=json"

# GUILDS | GUILD_MESSAGES | DIRECT_MESSAGES | MESSAGE_CONTENT
DEFAULT_INTENTS = (1 << 0) | (1 << 9) | (1 << 12) | (1 << 15)

VALID_AUTH_SCHEMES = ("Bot", "Bearer", "raw")
VALID_BORDERS = (
    "ascii", "blank", "dashed", "double", "heavy", "hidden", "hkey", "inner",
    "outer", "panel", "round", "solid", "tall", "thick", "vkey", "wide",
)

_TRUE = {"1", "true", "yes", "on"}
_FALSE = {"0", "false", "no", "off", ""}


class ConfigError(ValueError):
    """Raised for invalid configuration values."""


@dataclass
class Symbols:
    guild: str = "◆"
    dm: str = "@"
    text_channel: str = "#"
    voice_channel: str = "♪"
    category: str = "▾"
    unread: str = "•"
    selected: str = "▶"
    online: str = "●"
    offline: str = "○"
    encrypted: str = "🔒"


@dataclass
class Config:
    api_base_url: str = DEFAULT_API_BASE_URL
    gateway_url: str = DEFAULT_GATEWAY_URL
    token: str = ""
    auth_scheme: str = "Bot"
    intents: int = DEFAULT_INTENTS
    telemetry_enabled: bool = False
    theme: str = "black"
    border: str = "round"
    message_limit: int = 50
    request_timeout: float = 15.0
    log_file: str = ""
    symbols: Symbols = field(default_factory=Symbols)
    # theme name -> {palette key -> colour}
    theme_overrides: dict[str, dict[str, str]] = field(default_factory=dict)
    # Raw tables, validated by perks.py / notify.py / emotes.py
    perks: dict[str, Any] = field(default_factory=dict)
    notify: dict[str, Any] = field(default_factory=dict)
    emotes: dict[str, Any] = field(default_factory=dict)
    macros: dict[str, str] = field(default_factory=dict)
    # "" = default location (~/.local/share/xx-kaori/state.json), "none" = memory only
    data_file: str = ""
    # Fonts: in-app typography style + wanted terminal-emulator font (see fonts.py)
    font_style: str = "default"
    terminal_font_family: str = "JetBrainsMono Nerd Font"
    terminal_font_size: float = 13.0
    terminal: str = "auto"
    source_files: list[str] = field(default_factory=list)
    # config.toml that /theme, /font, /termfont write back to ("" = don't persist)
    config_path: str = ""

    # ------------------------------------------------------------------ helpers
    @property
    def api_host(self) -> str:
        return (urlsplit(self.api_base_url).hostname or "").lower()

    @property
    def gateway_host(self) -> str:
        return (urlsplit(self.gateway_url).hostname or "").lower()

    @property
    def allowed_hosts(self) -> frozenset[str]:
        """The only hosts the process is allowed to contact."""
        return frozenset(h for h in (self.api_host, self.gateway_host) if h)

    def auth_header(self) -> str:
        if not self.token:
            return ""
        if self.auth_scheme == "raw":
            return self.token
        return f"{self.auth_scheme} {self.token}"

    def validate(self) -> None:
        if self.telemetry_enabled:
            raise ConfigError(
                "TELEMETRY_ENABLED=true is not supported: XX Kaori ships with no "
                "telemetry, analytics or crash reporting. Set TELEMETRY_ENABLED=false."
            )
        for name, url, schemes in (
            ("API_BASE_URL", self.api_base_url, ("http", "https")),
            ("DISCORD_GATEWAY_URL", self.gateway_url, ("ws", "wss")),
        ):
            parts = urlsplit(url)
            if parts.scheme not in schemes or not parts.hostname:
                raise ConfigError(
                    f"{name}={url!r} is invalid; expected scheme {'/'.join(schemes)} and a host"
                )
        if self.auth_scheme not in VALID_AUTH_SCHEMES:
            raise ConfigError(
                f"auth_scheme={self.auth_scheme!r}; expected one of {VALID_AUTH_SCHEMES}"
            )
        if self.border not in VALID_BORDERS:
            raise ConfigError(f"border={self.border!r}; expected one of {VALID_BORDERS}")
        if not 1 <= self.message_limit <= 100:
            raise ConfigError("message_limit must be between 1 and 100")


# --------------------------------------------------------------------- parsing
def parse_bool(value: Any, key: str) -> bool:
    if isinstance(value, bool):
        return value
    text = str(value).strip().lower()
    if text in _TRUE:
        return True
    if text in _FALSE:
        return False
    raise ConfigError(f"{key}={value!r} is not a boolean")


def parse_dotenv(path: Path) -> dict[str, str]:
    """Minimal .env parser: KEY=VALUE, optional quotes, '#' comments, 'export'."""
    result: dict[str, str] = {}
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("export "):
            line = line[len("export "):].lstrip()
        if "=" not in line:
            continue
        key, _, value = line.partition("=")
        key, value = key.strip(), value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        elif " #" in value:
            value = value.split(" #", 1)[0].rstrip()
        result[key] = value
    return result


def _apply_toml(cfg: Config, data: Mapping[str, Any]) -> None:
    api = data.get("api", {})
    if "base_url" in api:
        cfg.api_base_url = str(api["base_url"])
    if "API_BASE_URL" in data:  # top-level convenience key
        cfg.api_base_url = str(data["API_BASE_URL"])
    if "gateway_url" in api:
        cfg.gateway_url = str(api["gateway_url"])
    if "token" in api:
        cfg.token = str(api["token"])
    if "auth_scheme" in api:
        cfg.auth_scheme = str(api["auth_scheme"])
    if "intents" in api:
        cfg.intents = int(api["intents"])
    if "request_timeout" in api:
        cfg.request_timeout = float(api["request_timeout"])

    privacy = data.get("privacy", {})
    if "telemetry_enabled" in privacy:
        cfg.telemetry_enabled = parse_bool(privacy["telemetry_enabled"], "telemetry_enabled")
    if "TELEMETRY_ENABLED" in data:
        cfg.telemetry_enabled = parse_bool(data["TELEMETRY_ENABLED"], "TELEMETRY_ENABLED")

    ui = data.get("ui", {})
    if "theme" in ui:
        cfg.theme = str(ui["theme"])
    if "border" in ui:
        cfg.border = str(ui["border"])
    if "message_limit" in ui:
        cfg.message_limit = int(ui["message_limit"])
    if "log_file" in ui:
        cfg.log_file = str(ui["log_file"])

    for key, value in data.get("symbols", {}).items():
        if not hasattr(cfg.symbols, key):
            raise ConfigError(f"unknown symbol key [symbols].{key}")
        setattr(cfg.symbols, key, str(value))

    for section in ("perks", "notify", "emotes"):
        table = data.get(section, {})
        if not isinstance(table, Mapping):
            raise ConfigError(f"[{section}] must be a table")
        getattr(cfg, section).update(table)
    macros = data.get("macros", {})
    if not isinstance(macros, Mapping):
        raise ConfigError("[macros] must be a table of name = \"text\"")
    cfg.macros.update({str(k).lower(): str(v) for k, v in macros.items()})
    fonts = data.get("fonts", {})
    if not isinstance(fonts, Mapping):
        raise ConfigError("[fonts] must be a table")
    if "style" in fonts:
        cfg.font_style = str(fonts["style"])
    if "family" in fonts:
        cfg.terminal_font_family = str(fonts["family"])
    if "size" in fonts:
        cfg.terminal_font_size = float(fonts["size"])
    if "terminal" in fonts:
        cfg.terminal = str(fonts["terminal"])
    storage = data.get("storage", {})
    if "path" in storage:
        cfg.data_file = str(storage["path"])

    for theme_name, palette in data.get("themes", {}).items():
        if not isinstance(palette, Mapping):
            raise ConfigError(f"[themes.{theme_name}] must be a table")
        cfg.theme_overrides.setdefault(theme_name, {}).update(
            {str(k): str(v) for k, v in palette.items()}
        )


def _apply_env(cfg: Config, env: Mapping[str, str]) -> None:
    # API_BASE_URL first so that DISCORD_API_URL wins when both are set.
    if env.get("API_BASE_URL"):
        cfg.api_base_url = env["API_BASE_URL"]
    if env.get("DISCORD_API_URL"):
        cfg.api_base_url = env["DISCORD_API_URL"]
    if env.get("DISCORD_GATEWAY_URL"):
        cfg.gateway_url = env["DISCORD_GATEWAY_URL"]
    if env.get("DISCORD_TOKEN"):
        cfg.token = env["DISCORD_TOKEN"]
    if env.get("DISCORD_AUTH_SCHEME"):
        cfg.auth_scheme = env["DISCORD_AUTH_SCHEME"]
    if env.get("DISCORD_INTENTS"):
        cfg.intents = int(env["DISCORD_INTENTS"])
    if "TELEMETRY_ENABLED" in env:
        cfg.telemetry_enabled = parse_bool(env["TELEMETRY_ENABLED"], "TELEMETRY_ENABLED")
    if env.get("XX_KAORI_THEME"):
        cfg.theme = env["XX_KAORI_THEME"]
    if env.get("XX_KAORI_BORDER"):
        cfg.border = env["XX_KAORI_BORDER"]
    if env.get("XX_KAORI_FONT"):
        cfg.font_style = env["XX_KAORI_FONT"]
    if env.get("XX_KAORI_DATA"):
        cfg.data_file = env["XX_KAORI_DATA"]
    if "XX_KAORI_BELL" in env:
        cfg.notify["bell"] = parse_bool(env["XX_KAORI_BELL"], "XX_KAORI_BELL")


def default_config_path(environ: Mapping[str, str] | None = None) -> Path:
    env = os.environ if environ is None else environ
    base = env.get("XDG_CONFIG_HOME") or str(Path.home() / ".config")
    return Path(base) / "xx-kaori" / "config.toml"


def load_config(
    config_path: str | os.PathLike[str] | None = None,
    env_path: str | os.PathLike[str] | None = None,
    environ: Mapping[str, str] | None = None,
) -> Config:
    environ = os.environ if environ is None else environ
    cfg = Config()

    explicit = config_path or environ.get("XX_KAORI_CONFIG")
    if explicit:
        candidates = [Path(explicit).expanduser()]
    else:
        candidates = [Path("config.toml"), default_config_path(environ)]
    toml_path = next((p for p in candidates if p.is_file()), None)
    if toml_path is not None:
        try:
            with toml_path.open("rb") as fh:
                data = tomllib.load(fh)
        except tomllib.TOMLDecodeError as exc:
            raise ConfigError(f"{toml_path}: invalid TOML: {exc}") from None
        try:
            _apply_toml(cfg, data)
        except (TypeError, ValueError) as exc:
            if isinstance(exc, ConfigError):
                raise
            raise ConfigError(f"{toml_path}: {exc}") from None
        cfg.source_files.append(str(toml_path))
        cfg.config_path = str(toml_path)
    elif config_path:
        raise ConfigError(f"config file not found: {config_path}")
    else:
        cfg.config_path = str(candidates[0] if explicit else default_config_path(environ))

    dotenv = Path(env_path or ".env")
    if dotenv.is_file():
        _apply_env(cfg, parse_dotenv(dotenv))
        cfg.source_files.append(str(dotenv))

    try:
        _apply_env(cfg, environ)
    except ValueError as exc:
        if isinstance(exc, ConfigError):
            raise
        raise ConfigError(f"environment: {exc}") from None
    cfg.api_base_url = cfg.api_base_url.rstrip("/")
    cfg.validate()
    return cfg
