"""End-to-end against a local fake Discord (REST + gateway) on 127.0.0.1.

Proves that a custom API_BASE_URL / DISCORD_GATEWAY_URL is honoured, that
the network guard allows exactly those hosts, and that nothing else leaks.
"""

import asyncio
import json
import os
import socket
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from websockets.asyncio.server import serve

from xx_kaori.config import Config
from xx_kaori.net.backend import DiscordBackend
from xx_kaori.net.rest import RestClient
from xx_kaori.privacy import GUARD, BlockedConnectionError, lock_down

ROOT = Path(__file__).resolve().parents[1]

ME = {"id": "1", "username": "kaori-bot", "bot": True}
GUILDS = [{"id": "100", "name": "Fake Guild"}]
CHANNELS = [{"id": "110", "name": "general", "type": 0, "position": 0}]
MESSAGES = [{"id": "5", "channel_id": "110", "content": "hello from fake api",
             "author": {"id": "3", "username": "alice"}, "timestamp": "2026-11-29T12:00:00+00:00"}]


class FakeApi(BaseHTTPRequestHandler):
    seen: list[tuple[str, str, str]] = []

    def log_message(self, *args):  # keep test output clean
        pass

    def _send(self, code, body):
        raw = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        FakeApi.seen.append(("GET", self.path, self.headers.get("Authorization", "")))
        if self.headers.get("Authorization") != "Bot test-token":
            return self._send(401, {"message": "401: Unauthorized"})
        routes = {
            "/api/v10/users/@me": ME,
            "/api/v10/users/@me/guilds": GUILDS,
            "/api/v10/guilds/100/channels": CHANNELS,
            "/api/v10/users/@me/channels": [],
        }
        if self.path.startswith("/api/v10/channels/110/messages"):
            return self._send(200, MESSAGES)
        if self.path in routes:
            return self._send(200, routes[self.path])
        return self._send(404, {"message": "Unknown"})

    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(length) or b"{}")
        FakeApi.seen.append(("POST", self.path, body.get("content", "")))
        self._send(200, {"id": "9", "channel_id": "110", "content": body["content"], "author": ME,
                         "timestamp": "2026-11-29T12:01:00+00:00"})


@pytest.fixture
def fake_api():
    FakeApi.seen = []
    server = ThreadingHTTPServer(("127.0.0.1", 0), FakeApi)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_address[1]}/api/v10"
    server.shutdown()


async def start_fake_gateway(identified: list):
    async def handler(ws):
        await ws.send(json.dumps({"op": 10, "d": {"heartbeat_interval": 45000}}))
        identify = json.loads(await ws.recv())
        identified.append(identify)
        await ws.send(json.dumps({"op": 0, "t": "READY", "s": 1, "d": {"session_id": "abc", "user": ME}}))
        await ws.send(json.dumps({"op": 0, "t": "MESSAGE_CREATE", "s": 2, "d": {
            "id": "6", "channel_id": "110", "guild_id": "100", "content": "<@1> live event",
            "mentions": [{"id": "1"}], "author": {"id": "3", "username": "alice"},
            "timestamp": "2026-11-29T12:02:00+00:00"}}))
        await ws.send("this is not json")  # must be ignored, not crash the client
        await ws.send(json.dumps({"op": 0, "t": "MESSAGE_CREATE", "s": 3, "d": {"broken": True}}))
        try:
            async for _ in ws:
                pass
        except Exception:
            pass

    server = await serve(handler, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    return server, f"ws://127.0.0.1:{port}/?v=10&encoding=json"


def make_cfg(api_url, gateway_url="ws://127.0.0.1:1/") -> Config:
    cfg = Config(api_base_url=api_url, gateway_url=gateway_url, token="test-token")
    cfg.validate()
    return cfg


async def test_custom_api_base_url_rest_and_gateway(fake_api):
    identified: list = []
    gw_server, gw_url = await start_fake_gateway(identified)
    cfg = make_cfg(fake_api, gw_url)
    assert cfg.allowed_hosts == {"127.0.0.1"}
    lock_down(cfg.allowed_hosts)
    events = []

    async def sink(ev):
        events.append(ev)

    backend = DiscordBackend(cfg)
    try:
        me = await backend.start(sink)
        assert me.username == "kaori-bot"
        assert [g.name for g in await backend.guilds()] == ["Fake Guild"]
        assert [c.name for c in await backend.channels("100")] == ["general"]
        assert (await backend.messages("110", 50))[0].content == "hello from fake api"
        sent = await backend.send("110", "hi there")
        assert sent.content == "hi there"
        for _ in range(100):
            if any(e.kind == "message_create" for e in events):
                break
            await asyncio.sleep(0.02)
        live = [e.data for e in events if e.kind == "message_create"]
        assert live and live[0].content == "<@1> live event" and live[0].guild_id == "100"
        assert any(e.kind == "status" and e.data == "online" for e in events)
        assert identified[0]["op"] == 2 and identified[0]["d"]["token"] == "test-token"
        assert identified[0]["d"]["properties"]["browser"] == "xx-kaori"
        # every REST call went to the configured base URL with the bot auth header
        assert all(path.startswith("/api/v10/") for _, path, _ in FakeApi.seen)
        assert ("POST", "/api/v10/channels/110/messages", "hi there") in FakeApi.seen
        assert GUARD.blocked == []
    finally:
        await backend.stop()
        gw_server.close()
        GUARD.uninstall()


async def test_guard_blocks_everything_but_api_host(fake_api):
    cfg = make_cfg(fake_api)
    lock_down(cfg.allowed_hosts)
    try:
        with pytest.raises(BlockedConnectionError):
            socket.getaddrinfo("telemetry.example.com", 443)
        s = socket.socket()
        with pytest.raises(BlockedConnectionError):
            s.connect(("1.1.1.1", 443))
        s.close()
        rest = RestClient(cfg)
        with pytest.raises(ValueError):
            await rest.request("GET", "https://evil.example.com/collect")
        await rest.aclose()
        assert "telemetry.example.com" in GUARD.blocked and "1.1.1.1" in GUARD.blocked
        assert os.environ["TELEMETRY_ENABLED"] == "false" and os.environ["DO_NOT_TRACK"] == "1"
    finally:
        GUARD.uninstall()


async def test_network_errors_do_not_crash(tmp_path):
    # Nothing listens on port 9 -> connection refused; bad token -> 401.
    cfg = make_cfg("http://127.0.0.1:9/api/v10")
    lock_down(cfg.allowed_hosts)
    try:
        backend = DiscordBackend(cfg)
        with pytest.raises(Exception):
            await backend.start(lambda ev: asyncio.sleep(0))
        await backend.stop()

        from xx_kaori.ui.app import KaoriApp
        from xx_kaori.ui.widgets import MessageLog

        app = KaoriApp(cfg, DiscordBackend(cfg))
        async with app.run_test(size=(120, 30)) as pilot:
            await pilot.pause(0.5)
            text = "\n".join(line.text for line in app.query_one(MessageLog).lines)
            assert "startup failed" in text and app.status == "error"
            # The UI keeps working: commands still run.
            await app.run_command("theme green")
            assert app.theme_name == "green"
    finally:
        GUARD.uninstall()


async def test_ui_against_fake_server(fake_api):
    identified: list = []
    gw_server, gw_url = await start_fake_gateway(identified)
    cfg = make_cfg(fake_api, gw_url)
    lock_down(cfg.allowed_hosts)
    from xx_kaori.ui.app import KaoriApp
    from xx_kaori.ui.widgets import MessageLog

    try:
        app = KaoriApp(cfg, DiscordBackend(cfg))
        app.bell = lambda: None
        async with app.run_test(size=(140, 40)) as pilot:
            for _ in range(50):
                await pilot.pause(0.05)
                if app.active_channel and len(app.messages.get("110", [])) >= 2:
                    break
            assert app.active_channel.name == "general"
            text = "\n".join(line.text for line in app.query_one(MessageLog).lines)
            assert "hello from fake api" in text and "live event" in text
            assert app.status == "online"
        assert GUARD.blocked == []
    finally:
        gw_server.close()
        GUARD.uninstall()


# ------------------------------------------------------------------ CLI
def run_cli(*args, env_extra=None, cwd=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("DISCORD_", "XX_KAORI_", "TELEMETRY"))}
    env.update(env_extra or {})
    return subprocess.run([sys.executable, "-m", "xx_kaori", *args], capture_output=True, text=True,
                          env=env, cwd=cwd, timeout=60)


def test_cli_telemetry_flag(tmp_path):
    bad = run_cli("--check", env_extra={"TELEMETRY_ENABLED": "true", "XDG_CONFIG_HOME": str(tmp_path)}, cwd=tmp_path)
    assert bad.returncode == 2 and "TELEMETRY_ENABLED=true is not supported" in bad.stderr
    ok = run_cli("--check", env_extra={"TELEMETRY_ENABLED": "false", "XDG_CONFIG_HOME": str(tmp_path),
                                       "DISCORD_API_URL": "https://chat.example.org/api/v9"}, cwd=tmp_path)
    assert ok.returncode == 0
    assert "TELEMETRY_ENABLED  = false" in ok.stdout
    assert "API_BASE_URL       = https://chat.example.org/api/v9" in ok.stdout
    assert "allowed hosts      = chat.example.org, gateway.discord.gg" in ok.stdout


def test_cli_font_snippet_and_missing_token(tmp_path):
    out = run_cli("--font-snippet", "alacritty", env_extra={"XDG_CONFIG_HOME": str(tmp_path)}, cwd=tmp_path)
    assert out.returncode == 0 and 'family = "JetBrainsMono Nerd Font"' in out.stdout
    no_token = run_cli(env_extra={"XDG_CONFIG_HOME": str(tmp_path)}, cwd=tmp_path)
    assert no_token.returncode == 2 and "No token configured" in no_token.stderr
