"""Configuration loading.

Precedence (lowest -> highest):
    built-in defaults  <  config.toml  <  .env file  <  process environment

Every network endpoint is derived from configuration; nothing is hardcoded
without an override.  Keys accepted from env / .env:

    DISCORD_API_URL / API_BASE_URL   REST base, e.g. https://discord.com/api/v10
    DISCORD_GATEWAY_URL              Gateway websocket URL; "auto" (default) = ask
                                     API_BASE_URL/gateway, so everything starts at API_BASE_URL
    DISCORD_TOKEN                    account token (overrides the saved session; optional)
    TELEMETRY_ENABLED                must be false (anything else is rejected)
    STRICT_API_ONLY                  true (default): socket-level allowlist = API_BASE_URL host
                                     + the gateway host it announces. false: no socket guard
                                     (still zero telemetry code)
    XX_KAORI_THEME                   black | blue | green
    XX_KAORI_CONFIG                  path to config.toml (default: ./config.toml, then
                                     ~/.config/xx-kaori/config.toml)
    XX_KAORI_FONT                    in-app font style: default | bold-headers | nerd-icons | retro-ascii
    XX_KAORI_DATA                    local state file (bookmarks, macros…), "none" = memory
    XX_KAORI_BELL                    true/false: terminal bell on mentions
    XX_KAORI_SESSION                 session file (default ~/.local/share/xx-kaori/session.json)
    XX_KAORI_CONSOLE                 auto | on | off — plain-TTY safe rendering
    AUTO_OPEN_CAPTCHA_BROWSER        true (default) / false — open the CAPTCHA page in a browser
                                     when a display is available
    XX_KAORI_CAPTCHA_HELPER          true/false — serve the one-time CAPTCHA page on 127.0.0.1
    XX_KAORI_CAPTCHA_PORT            port for that page (0 = random; set it for SSH tunnels)
"""

from __future__ import annotations

import os
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Mapping
from urllib.parse import urlsplit

DEFAULT_API_BASE_URL = "https://discord.com/api/v10"
DEFAULT_GATEWAY_URL = "auto"
GATEWAY_QUERY = "v=10&encoding=json"
CONSOLE_MODES = ("auto", "on", "off")
DENSITIES = ("normal", "compact")
IMAGE_MODES = ("auto", "ascii", "hide")
DEFAULT_ENCRYPTIONS = ("off", "rot13", "xor", "base64")
DEFAULT_MEDIA_HOSTS = ("cdn.discordapp.com", "media.discordapp.net", "*.discordapp.net")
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
    thread: str = "└"
    group_dm: str = "◎"
    voice_user: str = "·"


@dataclass
class Config:
    api_base_url: str = DEFAULT_API_BASE_URL
    gateway_url: str = DEFAULT_GATEWAY_URL
    token: str = ""            # explicit override; normally the saved session is used
    telemetry_enabled: bool = False
    strict_api_only: bool = True
    session_file: str = ""     # "" = default location, "none" = never save the session
    console_mode: str = "auto"
    # CAPTCHA handling (see captcha.py): a human solves it, XX Kaori retries the request
    auto_open_captcha_browser: bool = True
    captcha_helper: bool = True
    captcha_helper_port: int = 0
    captcha_timeout: float = 300.0
    # Appearance / chat
    density: str = "normal"            # normal | compact
    images: str = "auto"               # auto | ascii | hide
    gif_autoplay: bool = True
    load_media: bool = True            # allow Discord's media CDN hosts (below) for images
    media_hosts: list[str] = field(default_factory=lambda: list(DEFAULT_MEDIA_HOSTS))
    default_encryption: str = "off"    # off | rot13 | xor | base64
    default_xor_key: str = ""
    gif_dir: str = ""                  # local GIF collection ("" = ~/.local/share/xx-kaori/gifs)
    # Voice
    voice_input: str = "default"
    voice_output: str = "default"
    voice_volume: int = 100
    voice_activation: str = "voice"    # voice | ptt
    # Where tokens live: auto (OS keyring if available) | keyring | file (0600)
    token_store: str = "auto"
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
    # Gateway URL announced by API_BASE_URL/gateway (set at runtime when gateway_url="auto")
    discovered_gateway_url: str = ""

    # ------------------------------------------------------------------ helpers
    @property
    def api_host(self) -> str:
        return (urlsplit(self.api_base_url).hostname or "").lower()

    @property
    def gateway_auto(self) -> bool:
        return self.gateway_url.strip().lower() == "auto"

    @property
    def effective_gateway_url(self) -> str:
        return self.discovered_gateway_url if self.gateway_auto else self.gateway_url

    @property
    def gateway_host(self) -> str:
        return (urlsplit(self.effective_gateway_url).hostname or "").lower()

    @property
    def allowed_hosts(self) -> frozenset[str]:
        """The only hosts the process is allowed to contact (API + its gateway)."""
        return frozenset(h for h in (self.api_host, self.gateway_host) if h)

    @property
    def media_enabled(self) -> bool:
        return self.load_media and self.images != "hide"

    def media_host_allowed(self, host: str) -> bool:
        host = host.lower()
        if host == self.api_host:
            return True
        if not self.media_enabled:
            return False
        for pattern in self.media_hosts:
            pattern = pattern.lower()
            if host == pattern or (pattern.startswith("*.") and host.endswith(pattern[1:])):
                return True
        return False

    def validate(self) -> None:
        if self.telemetry_enabled:
            raise ConfigError(
                "TELEMETRY_ENABLED=true is not supported: XX Kaori ships with no "
                "telemetry, analytics or crash reporting. Set TELEMETRY_ENABLED=false."
            )
        checks = [("API_BASE_URL", self.api_base_url, ("http", "https"))]
        if not self.gateway_auto:
            checks.append(("DISCORD_GATEWAY_URL", self.gateway_url, ("ws", "wss")))
        for name, url, schemes in checks:
            parts = urlsplit(url)
            if parts.scheme not in schemes or not parts.hostname:
                raise ConfigError(
                    f"{name}={url!r} is invalid; expected scheme {'/'.join(schemes)} and a host"
                )
        for name, value, allowed in (("density", self.density, DENSITIES), ("images", self.images, IMAGE_MODES),
                                     ("default_encryption", self.default_encryption, DEFAULT_ENCRYPTIONS),
                                     ("voice_activation", self.voice_activation, ("voice", "ptt")),
                                     ("token_store", self.token_store, ("auto", "keyring", "file"))):
            if value not in allowed:
                raise ConfigError(f"{name}={value!r}; expected one of {allowed}")
        if not 0 <= self.voice_volume <= 200:
            raise ConfigError("voice volume must be 0..200")
        if self.default_encryption == "xor" and not self.default_xor_key:
            raise ConfigError("default_encryption = \"xor\" needs default_xor_key")
        if self.console_mode not in CONSOLE_MODES:
            raise ConfigError(f"console_mode={self.console_mode!r}; expected one of {CONSOLE_MODES}")
        if self.border not in VALID_BORDERS:
            raise ConfigError(f"border={self.border!r}; expected one of {VALID_BORDERS}")
        if not 0 <= self.captcha_helper_port <= 65535:
            raise ConfigError("captcha helper port must be 0..65535")
        if not 30 <= self.captcha_timeout <= 3600:
            raise ConfigError("captcha timeout must be 30..3600 seconds")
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
    if "request_timeout" in api:
        cfg.request_timeout = float(api["request_timeout"])

    privacy = data.get("privacy", {})
    if "telemetry_enabled" in privacy:
        cfg.telemetry_enabled = parse_bool(privacy["telemetry_enabled"], "telemetry_enabled")
    if "TELEMETRY_ENABLED" in data:
        cfg.telemetry_enabled = parse_bool(data["TELEMETRY_ENABLED"], "TELEMETRY_ENABLED")
    if "strict_api_only" in privacy:
        cfg.strict_api_only = parse_bool(privacy["strict_api_only"], "strict_api_only")
    if "STRICT_API_ONLY" in data:
        cfg.strict_api_only = parse_bool(data["STRICT_API_ONLY"], "STRICT_API_ONLY")

    ui = data.get("ui", {})
    if "theme" in ui:
        cfg.theme = str(ui["theme"])
    if "border" in ui:
        cfg.border = str(ui["border"])
    if "message_limit" in ui:
        cfg.message_limit = int(ui["message_limit"])
    if "log_file" in ui:
        cfg.log_file = str(ui["log_file"])
    if "console_mode" in ui:
        cfg.console_mode = str(ui["console_mode"])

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
    ui_extra = data.get("ui", {})
    for key, attr, conv in (("density", "density", str), ("images", "images", str)):
        if key in ui_extra:
            setattr(cfg, attr, conv(ui_extra[key]))
    chat = data.get("chat", {})
    if "gif_autoplay" in chat:
        cfg.gif_autoplay = parse_bool(chat["gif_autoplay"], "gif_autoplay")
    if "default_encryption" in chat:
        cfg.default_encryption = str(chat["default_encryption"])
    if "default_xor_key" in chat:
        cfg.default_xor_key = str(chat["default_xor_key"])
    media = data.get("media", {})
    if "load" in media:
        cfg.load_media = parse_bool(media["load"], "load")
    if "hosts" in media:
        cfg.media_hosts = [str(h) for h in media["hosts"]]
    if "gif_dir" in media:
        cfg.gif_dir = str(media["gif_dir"])
    voice = data.get("voice", {})
    if "input" in voice:
        cfg.voice_input = str(voice["input"])
    if "output" in voice:
        cfg.voice_output = str(voice["output"])
    if "volume" in voice:
        cfg.voice_volume = int(voice["volume"])
    if "activation" in voice:
        cfg.voice_activation = str(voice["activation"])
    cap = data.get("captcha", {})
    if not isinstance(cap, Mapping):
        raise ConfigError("[captcha] must be a table")
    if "auto_open_browser" in cap:
        cfg.auto_open_captcha_browser = parse_bool(cap["auto_open_browser"], "auto_open_browser")
    if "AUTO_OPEN_CAPTCHA_BROWSER" in data:
        cfg.auto_open_captcha_browser = parse_bool(data["AUTO_OPEN_CAPTCHA_BROWSER"], "AUTO_OPEN_CAPTCHA_BROWSER")
    if "helper" in cap:
        cfg.captcha_helper = parse_bool(cap["helper"], "helper")
    if "helper_port" in cap:
        cfg.captcha_helper_port = int(cap["helper_port"])
    if "timeout" in cap:
        cfg.captcha_timeout = float(cap["timeout"])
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
    if "session" in storage:
        cfg.session_file = str(storage["session"])
    if "tokens" in storage:
        cfg.token_store = str(storage["tokens"])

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
    if "TELEMETRY_ENABLED" in env:
        cfg.telemetry_enabled = parse_bool(env["TELEMETRY_ENABLED"], "TELEMETRY_ENABLED")
    if "STRICT_API_ONLY" in env:
        cfg.strict_api_only = parse_bool(env["STRICT_API_ONLY"], "STRICT_API_ONLY")
    if env.get("XX_KAORI_SESSION"):
        cfg.session_file = env["XX_KAORI_SESSION"]
    if env.get("XX_KAORI_CONSOLE"):
        cfg.console_mode = env["XX_KAORI_CONSOLE"]
    if "AUTO_OPEN_CAPTCHA_BROWSER" in env:
        cfg.auto_open_captcha_browser = parse_bool(env["AUTO_OPEN_CAPTCHA_BROWSER"], "AUTO_OPEN_CAPTCHA_BROWSER")
    if "XX_KAORI_CAPTCHA_HELPER" in env:
        cfg.captcha_helper = parse_bool(env["XX_KAORI_CAPTCHA_HELPER"], "XX_KAORI_CAPTCHA_HELPER")
    if env.get("XX_KAORI_IMAGES"):
        cfg.images = env["XX_KAORI_IMAGES"]
    if "XX_KAORI_LOAD_MEDIA" in env:
        cfg.load_media = parse_bool(env["XX_KAORI_LOAD_MEDIA"], "XX_KAORI_LOAD_MEDIA")
    if env.get("XX_KAORI_TOKEN_STORE"):
        cfg.token_store = env["XX_KAORI_TOKEN_STORE"]
    if env.get("XX_KAORI_CAPTCHA_PORT"):
        cfg.captcha_helper_port = int(env["XX_KAORI_CAPTCHA_PORT"])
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
