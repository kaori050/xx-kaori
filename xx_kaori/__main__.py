"""Entry point: ``python -m xx_kaori`` or ``xx-kaori``."""

from __future__ import annotations

# Telemetry opt-outs go into the environment before any third-party import.
from .privacy import disable_telemetry

disable_telemetry()

import argparse  # noqa: E402
import logging  # noqa: E402
import sys  # noqa: E402

from .config import ConfigError, load_config  # noqa: E402
from .privacy import ORIGINAL_ENV, lock_down  # noqa: E402


def _validate_feature_config(cfg) -> None:
    """Fail fast (exit 2 with a message) on bad [perks]/[emotes]/[notify]/[fonts]/[themes]."""
    from .emotes import EmoteBook
    from .fonts import get_font_style, validate_family, validate_size
    from .notify import Notifier
    from .perks import PerkSettings
    from .themes import build_palettes

    PerkSettings.from_config(cfg.perks)
    EmoteBook.from_config(cfg.emotes)
    Notifier.from_config(cfg.notify)
    get_font_style(cfg.font_style)
    validate_family(cfg.terminal_font_family)
    validate_size(cfg.terminal_font_size)
    if cfg.theme not in build_palettes(cfg.theme_overrides):
        raise ConfigError(f"unknown theme {cfg.theme!r}")


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="xx-kaori", description="Privacy-first terminal Discord client")
    p.add_argument("--config", help="path to config.toml (default: ./config.toml or $XX_KAORI_CONFIG)")
    p.add_argument("--env-file", help="path to .env (default: ./.env)")
    p.add_argument("--theme", help="start with theme: black | blue | green | <custom>")
    p.add_argument("--api-url", help="override API_BASE_URL for this run")
    p.add_argument("--gateway-url", help="override DISCORD_GATEWAY_URL for this run")
    p.add_argument("--font", help="in-app font style: default | bold-headers | nerd-icons | retro-ascii")
    p.add_argument("--font-snippet", nargs="?", const="auto", metavar="TERMINAL",
                   help="print a font config snippet for your terminal (kitty, alacritty, foot, wezterm, "
                        "ghostty, iterm2, windows-terminal) and exit")
    p.add_argument("--demo", action="store_true", help="offline demo data, zero network access")
    p.add_argument("--check", action="store_true", help="print effective config (token redacted) and exit")
    p.add_argument("--logout", action="store_true",
                   help="forget the saved session(s) on this machine and exit (use /logout inside the "
                        "app to also end the session on Discord)")
    return p


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        cfg = load_config(args.config, args.env_file, environ=ORIGINAL_ENV)
        if args.api_url:
            cfg.api_base_url = args.api_url.rstrip("/")
        if args.gateway_url:
            cfg.gateway_url = args.gateway_url
        if args.theme:
            cfg.theme = args.theme
        if args.font:
            cfg.font_style = args.font
        cfg.validate()
        _validate_feature_config(cfg)
    except (ConfigError, ValueError) as exc:
        print(f"xx-kaori: config error: {exc}", file=sys.stderr)
        return 2

    if args.font_snippet:
        from . import fonts

        target = args.font_snippet if args.font_snippet != "auto" else (
            cfg.terminal if cfg.terminal != "auto" else fonts.detect_terminal(ORIGINAL_ENV)
        )
        if target is None:
            print("xx-kaori: terminal not detected; pass one of: " + ", ".join(fonts.TERMINALS), file=sys.stderr)
            return 2
        try:
            snip = fonts.terminal_snippet(target, cfg.terminal_font_family, cfg.terminal_font_size)
        except ConfigError as exc:
            print(f"xx-kaori: {exc}", file=sys.stderr)
            return 2
        print(snip.text, end="")
        print(f"# → save as {snip.filename}: {snip.how_to}", file=sys.stderr)
        return 0

    if cfg.log_file:
        logging.basicConfig(
            filename=cfg.log_file,
            level=logging.INFO,
            format="%(asctime)s %(levelname)s %(name)s: %(message)s",
        )
    else:
        logging.getLogger().addHandler(logging.NullHandler())

    from pathlib import Path

    from .auth import SessionStore, default_session_path
    from .vault import make_vault

    if cfg.session_file.lower() == "none":
        session_path = None
    elif cfg.session_file:
        session_path = Path(cfg.session_file).expanduser()
    else:
        session_path = default_session_path(ORIGINAL_ENV)
    try:
        vault = make_vault(cfg.token_store)
    except Exception as exc:
        print(f"xx-kaori: token storage {cfg.token_store!r} unavailable: {exc}", file=sys.stderr)
        return 2
    sessions = SessionStore(session_path, vault)

    if args.logout:
        n = len(sessions.accounts)
        for acc in list(sessions.accounts):
            sessions.forget(acc.user_id)
        print(f"xx-kaori: forgot {n} saved session(s) in {session_path or 'memory'}")
        return 0

    if args.check:
        current = sessions.current
        print(f"API_BASE_URL       = {cfg.api_base_url}")
        print(f"GATEWAY_URL        = {cfg.gateway_url}"
              + ("  (asked from API_BASE_URL/gateway at login)" if cfg.gateway_auto else ""))
        print(f"TELEMETRY_ENABLED  = {str(cfg.telemetry_enabled).lower()}")
        print(f"STRICT_API_ONLY    = {str(cfg.strict_api_only).lower()}")
        print(f"allowed hosts      = {cfg.api_host}" + (" + gateway host announced by it" if cfg.gateway_auto
                                                         else f", {cfg.gateway_host}"))
        print("account            = " + (f"@{current.username} (id {current.user_id}, token {current.masked_token})"
                                          if current else "not logged in — the login screen will open"))
        print(f"token override     = {'DISCORD_TOKEN set' if cfg.token else 'none'}")
        print(f"session file       = {session_path or 'memory only'}")
        print(f"token storage      = {vault.name}")
        print(f"images / media CDN = {cfg.images} / "
              + (", ".join(cfg.media_hosts) if cfg.media_enabled else "off"))
        print(f"console mode       = {cfg.console_mode}")
        print(f"theme / border     = {cfg.theme} / {cfg.border}")
        print(f"font style         = {cfg.font_style}")
        print(f"terminal font      = {cfg.terminal_font_family} {cfg.terminal_font_size:g} (terminal: {cfg.terminal})")
        print(f"config file        = {cfg.config_path or '-'}")
        print(f"sources            = {', '.join(cfg.source_files) or 'defaults + environment'}")
        print(f"local data file    = {cfg.data_file or 'default (~/.local/share/xx-kaori/state.json)'}")
        return 0

    # Demo mode: allowlist is empty -> every outbound connection is refused.
    # Account mode: only API_BASE_URL's host (+ the gateway it announces, added at login).
    if args.demo or cfg.strict_api_only:
        lock_down([] if args.demo else cfg.allowed_hosts)

    from .media import default_cache_dir
    from .net.backend import DemoBackend
    from .store import Store, default_data_path
    from .ui.app import KaoriApp

    if cfg.data_file.lower() == "none":
        data_path = None
    elif cfg.data_file:
        data_path = Path(cfg.data_file).expanduser()
    else:
        data_path = default_data_path(ORIGINAL_ENV)

    try:
        backend = DemoBackend(cfg) if args.demo else None  # None -> saved session or login screen
        media_dir = None if data_path is None else default_cache_dir(ORIGINAL_ENV)
        app = KaoriApp(cfg, backend, Store(data_path), sessions=sessions, media_dir=media_dir)
    except ValueError as exc:
        print(f"xx-kaori: {exc}", file=sys.stderr)
        return 2
    app.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
