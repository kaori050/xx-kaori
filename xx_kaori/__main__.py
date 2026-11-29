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
    p.add_argument("--font", help="in-app font style: default | mono-bold | nerd-glyphs | retro-ascii")
    p.add_argument("--font-snippet", nargs="?", const="auto", metavar="TERMINAL",
                   help="print a font config snippet for your terminal (kitty, alacritty, foot, wezterm, "
                        "ghostty, iterm2, windows-terminal) and exit")
    p.add_argument("--demo", action="store_true", help="offline demo data, zero network access")
    p.add_argument("--check", action="store_true", help="print effective config (token redacted) and exit")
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

    if args.check:
        print(f"API_BASE_URL       = {cfg.api_base_url}")
        print(f"GATEWAY_URL        = {cfg.gateway_url}")
        print(f"auth_scheme        = {cfg.auth_scheme}")
        print(f"token              = {'set (' + str(len(cfg.token)) + ' chars)' if cfg.token else 'NOT SET'}")
        print(f"TELEMETRY_ENABLED  = {str(cfg.telemetry_enabled).lower()}")
        print(f"allowed hosts      = {', '.join(sorted(cfg.allowed_hosts))}")
        print(f"theme / border     = {cfg.theme} / {cfg.border}")
        print(f"font style         = {cfg.font_style}")
        print(f"terminal font      = {cfg.terminal_font_family} {cfg.terminal_font_size:g} (terminal: {cfg.terminal})")
        print(f"config file        = {cfg.config_path or '-'}")
        print(f"sources            = {', '.join(cfg.source_files) or 'defaults + environment'}")
        print(f"local data file    = {cfg.data_file or 'default (~/.local/share/xx-kaori/state.json)'}")
        return 0

    # Demo mode: allowlist is empty -> every outbound connection is refused.
    lock_down([] if args.demo else cfg.allowed_hosts)

    from pathlib import Path

    from .net.backend import DemoBackend, DiscordBackend
    from .store import Store, default_data_path
    from .ui.app import KaoriApp

    if cfg.data_file.lower() == "none":
        data_path = None
    elif cfg.data_file:
        data_path = Path(cfg.data_file).expanduser()
    else:
        data_path = default_data_path(ORIGINAL_ENV)

    try:
        backend = DemoBackend(cfg) if args.demo else DiscordBackend(cfg)
        app = KaoriApp(cfg, backend, Store(data_path))
    except ValueError as exc:
        print(f"xx-kaori: {exc}", file=sys.stderr)
        return 2
    app.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
