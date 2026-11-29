"""End-to-end tests against a local fake Discord (REST + user-account gateway) on 127.0.0.1.

Proves: custom API_BASE_URL is the single root (the gateway URL is *asked from it*),
the strict network guard allows exactly those hosts, login (token / password + 2FA /
CAPTCHA refusal), sessions, and the account UI (permissions, DMs, unread, typing,
members, presence, reply/edit/delete/react, history paging, logout).
"""

import asyncio
import json
import os
import socket
import stat
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

import pytest
from textual.widgets import Input
from websockets.asyncio.server import serve

from xx_kaori import auth
from xx_kaori.config import Config
from xx_kaori.net.backend import AuthError, DiscordBackend
from xx_kaori.net.rest import RestClient
from xx_kaori.privacy import GUARD, BlockedConnectionError, lock_down

TOKEN = "user.token-123456789_abcdefghij"
ME = {"id": "1", "username": "kaori", "global_name": "Kaori", "email": "kaori@example.com",
      "mfa_enabled": True, "premium_type": 2}
ALICE = {"id": "3", "username": "alice", "global_name": "Alice"}


def _history():
    return [{"id": str(1000 + i), "channel_id": "110", "content": f"history {i}", "author": ALICE,
             "timestamp": f"2026-11-29T10:{i // 60:02d}:{i % 60:02d}+00:00"} for i in range(1, 121)]


class FakeDiscord(BaseHTTPRequestHandler):
    gateway_url = ""
    seen: list = []
    history: list = []
    logged_out = False

    def log_message(self, *args):
        pass

    def _send(self, code, body=None):
        raw = b"" if body is None else json.dumps(body).encode()
        self.send_response(code)
        if body is not None:
            self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def _body(self):
        n = int(self.headers.get("Content-Length", 0) or 0)
        return json.loads(self.rfile.read(n) or b"{}") if n else {}

    def _authed(self):
        return self.headers.get("Authorization") == TOKEN

    def _route(self, method):
        url = urlsplit(self.path)
        path = url.path.removeprefix("/api/v10")
        body = self._body() if method in ("POST", "PATCH", "PUT") else {}
        FakeDiscord.seen.append((method, path, self.headers.get("Authorization"),
                                 self.headers.get("User-Agent"), body))
        if path == "/auth/login":
            if body.get("login") == "captcha@example.com":
                if body.get("captcha_key") == "P1_human-solved-token-42":
                    return self._send(200, {"token": TOKEN})
                return self._send(400, {"captcha_key": ["captcha-required"], "captcha_sitekey": "site-key-1",
                                        "captcha_service": "hcaptcha"})
            if body.get("login") == "kaori@example.com" and body.get("password") == "hunter2":
                return self._send(200, {"mfa": True, "ticket": "TICKET", "totp": True, "sms": False})
            return self._send(400, {"errors": {"login": {"_errors": [{"message": "Login or password is invalid."}]}}})
        if path == "/auth/mfa/totp":
            if body.get("ticket") == "TICKET" and body.get("code") == "123456":
                return self._send(200, {"token": TOKEN})
            return self._send(400, {"message": "Invalid two-factor code", "code": 60008})
        if not self._authed():
            return self._send(401, {"message": "401: Unauthorized", "code": 0})
        if path == "/auth/logout":
            FakeDiscord.logged_out = True
            return self._send(204)
        if path == "/users/@me":
            return self._send(200, ME)
        if path == "/gateway":
            return self._send(200, {"url": FakeDiscord.gateway_url})
        if path == "/channels/110/messages" and method == "GET":
            q = parse_qs(url.query)
            limit = int(q.get("limit", ["50"])[0])
            msgs = FakeDiscord.history
            if "before" in q:
                msgs = [m for m in msgs if int(m["id"]) < int(q["before"][0])]
            return self._send(200, list(reversed(msgs[-limit:])))  # Discord returns newest first
        if path.startswith("/channels/") and path.endswith("/messages") and method == "GET":
            return self._send(200, [])
        if path == "/channels/110/messages" and method == "POST":
            mid = str(5000 + len(FakeDiscord.seen))
            msg = {"id": mid, "channel_id": "110", "content": body["content"], "author": ME,
                   "timestamp": "2026-11-29T12:30:00+00:00"}
            if body.get("message_reference"):
                ref = next((m for m in FakeDiscord.history if m["id"] == body["message_reference"]["message_id"]), None)
                msg["type"], msg["referenced_message"] = 19, ref
            FakeDiscord.history.append(msg)
            return self._send(200, msg)
        if path.startswith("/channels/110/messages/") and method == "PATCH":
            mid = path.rsplit("/", 1)[1]
            msg = next(m for m in FakeDiscord.history if m["id"] == mid)
            msg["content"], msg["edited_timestamp"] = body["content"], "2026-11-29T12:31:00+00:00"
            return self._send(200, msg)
        if path.startswith("/channels/110/messages/") and method == "DELETE" and "/reactions/" not in path:
            mid = path.rsplit("/", 1)[1]
            FakeDiscord.history[:] = [m for m in FakeDiscord.history if m["id"] != mid]
            return self._send(204)
        if path.endswith("/typing") or "/reactions/" in path:
            return self._send(204)
        if path.endswith("/ack"):
            return self._send(200, {"token": None})
        return self._send(404, {"message": "Unknown", "code": 0})

    def do_GET(self):
        self._route("GET")

    def do_POST(self):
        self._route("POST")

    def do_PATCH(self):
        self._route("PATCH")

    def do_PUT(self):
        self._route("PUT")

    def do_DELETE(self):
        self._route("DELETE")


READY = {
    "session_id": "sess",
    "user": ME,
    "guilds": [{
        "id": "100", "name": "Fake Guild", "owner_id": "999",
        "roles": [{"id": "100", "name": "@everyone", "permissions": str(1 << 10)},
                  {"id": "501", "name": "Mods", "permissions": "0"}],
        "members": [{"user": {"id": "1", "username": "kaori"}, "roles": ["501"]}],
        "channels": [
            {"id": "110", "name": "general", "type": 0, "position": 0, "last_message_id": "1120"},
            {"id": "111", "name": "random", "type": 0, "position": 1},
            {"id": "113", "name": "secret", "type": 0, "position": 2,
             "permission_overwrites": [{"id": "100", "type": 0, "allow": "0", "deny": str(1 << 10)}]},
            {"id": "114", "name": "mods-only", "type": 0, "position": 3,
             "permission_overwrites": [{"id": "100", "type": 0, "allow": "0", "deny": str(1 << 10)},
                                       {"id": "501", "type": 0, "allow": str(1 << 10), "deny": "0"}]},
        ],
        "presences": [{"user": {"id": "3"}, "status": "idle"}],
    }],
    "private_channels": [{"id": "900", "type": 1, "recipients": [ALICE], "last_message_id": "7"}],
    "read_state": {"entries": [{"id": "110", "last_message_id": "1100"}]},
}


class FakeGateway:
    def __init__(self):
        self.identify = None
        self.presence_updates = []
        self.lazy_requests = []

    async def handler(self, ws):
        await ws.send(json.dumps({"op": 10, "d": {"heartbeat_interval": 45000}}))
        self.identify = json.loads(await ws.recv())
        await ws.send(json.dumps({"op": 0, "t": "READY", "s": 1, "d": READY}))

        async def later():
            await asyncio.sleep(0.4)
            frames = [
                {"t": "TYPING_START", "d": {"channel_id": "110", "user_id": "3",
                                            "member": {"user": ALICE, "nick": "Alice"}}},
                "not json",
                {"t": "MESSAGE_CREATE", "d": {"broken": True}},
                {"t": "PRESENCE_UPDATE", "d": {"user": {"id": "3"}, "status": "dnd", "guild_id": "100"}},
            ]
            for i, f in enumerate(frames):
                await ws.send(f if isinstance(f, str) else json.dumps({"op": 0, "s": 10 + i, **f}))

        asyncio.ensure_future(later())
        try:
            async for raw in ws:
                msg = json.loads(raw)
                if msg["op"] == 3:
                    self.presence_updates.append(msg["d"]["status"])
                elif msg["op"] == 14:
                    self.lazy_requests.append(msg["d"])
                    await ws.send(json.dumps({"op": 0, "t": "GUILD_MEMBER_LIST_UPDATE", "s": 50, "d": {
                        "guild_id": "100", "id": "everyone", "ops": [{"op": "SYNC", "range": [0, 99], "items": [
                            {"group": {"id": "online", "count": 2}},
                            {"member": {"user": ME, "roles": ["501"], "presence": {"status": "online"}}},
                            {"member": {"user": ALICE, "nick": "Alice", "roles": [], "presence": {"status": "idle"}}},
                            {"group": {"id": "offline", "count": 1}},
                            {"member": {"user": {"id": "8", "username": "zed"}, "roles": [],
                                        "presence": {"status": "offline"}}},
                        ]}]}}))
        except Exception:
            pass


@pytest.fixture
async def discord(monkeypatch):
    """Fake API on 127.0.0.1 announcing a gateway on *localhost* (a second host the guard must learn)."""
    FakeDiscord.seen, FakeDiscord.history, FakeDiscord.logged_out = [], _history(), False
    gw = FakeGateway()
    ws_server = await serve(gw.handler, "127.0.0.1", 0)
    port = ws_server.sockets[0].getsockname()[1]
    FakeDiscord.gateway_url = f"ws://localhost:{port}"
    http = ThreadingHTTPServer(("127.0.0.1", 0), FakeDiscord)
    threading.Thread(target=http.serve_forever, daemon=True).start()
    cfg = Config(api_base_url=f"http://127.0.0.1:{http.server_address[1]}/api/v10")
    cfg.validate()
    monkeypatch.setattr(DiscordBackend, "READY_TIMEOUT", 5.0)
    lock_down(cfg.allowed_hosts)  # strict: only 127.0.0.1 until the gateway is announced
    try:
        yield cfg, gw
    finally:
        GUARD.uninstall()
        http.shutdown()
        ws_server.close()


# ------------------------------------------------------------------ auth module
async def test_login_flows_and_session_file(discord, tmp_path):
    cfg, _ = discord
    profile = await auth.check_token(cfg, TOKEN)
    assert profile.user.username == "kaori" and profile.nitro == "Nitro"
    with pytest.raises(auth.LoginError, match="rejected"):
        await auth.check_token(cfg, "user.token-wrong-wrong-wrong")
    with pytest.raises(auth.LoginError, match="bot"):
        auth.clean_token("Bot abc.def.ghi-jklmnopqrstuvwxyz")

    mfa = await auth.password_login(cfg, "kaori@example.com", "hunter2")
    assert isinstance(mfa, auth.MfaRequired) and mfa.totp
    with pytest.raises(auth.LoginError, match="two-factor|2FA|login failed"):
        await auth.mfa_login(cfg, mfa.ticket, "000000")
    assert await auth.mfa_login(cfg, mfa.ticket, "123 456") == TOKEN
    with pytest.raises(auth.CaptchaRequired, match="wasn't solved"):
        await auth.password_login(cfg, "captcha@example.com", "x")  # no handler -> clear error
    with pytest.raises(auth.LoginError, match="Login or password is invalid"):
        await auth.password_login(cfg, "kaori@example.com", "nope")

    path = tmp_path / "data" / "session.json"
    store = auth.SessionStore(path)
    store.remember(profile, TOKEN)
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    assert stat.S_IMODE(path.parent.stat().st_mode) == 0o700
    again = auth.SessionStore(path)
    assert again.current.token == TOKEN and again.current.masked_token == "user…ghij"
    again.forget()
    assert auth.SessionStore(path).current is None

    assert await auth.remote_logout(cfg, TOKEN) and FakeDiscord.logged_out
    # Every request: honest UA, raw user token, nothing outside API_BASE_URL
    assert all(ua.startswith("xx-kaori/") for _, _, _, ua, _ in FakeDiscord.seen)
    assert all(tok in (None, TOKEN) or not tok.startswith("Bot ") for _, _, tok, _, _ in FakeDiscord.seen)


# ------------------------------------------------------------------ backend
async def test_user_account_backend(discord):
    cfg, gw = discord
    events = []

    async def sink(ev):
        events.append(ev)

    backend = DiscordBackend(cfg, TOKEN)
    try:
        profile = await backend.start(sink)
        assert profile.user.display == "Kaori"
        # gateway URL came from API_BASE_URL/gateway and its host was added to the allowlist
        assert cfg.effective_gateway_url.startswith("ws://localhost:") and "encoding=json" in cfg.effective_gateway_url
        assert GUARD.is_host_allowed("localhost")
        ident = gw.identify["d"]
        assert gw.identify["op"] == 2 and ident["token"] == TOKEN and "intents" not in ident
        assert ident["properties"]["browser"] == "xx-kaori"

        assert [g.name for g in await backend.guilds()] == ["Fake Guild"]
        names = [c.name for c in await backend.channels("100")]
        assert names == ["general", "random", "mods-only"]  # 'secret' hidden by permissions
        dms = await backend.channels("@me")
        assert dms[0].label == "Alice"
        general = next(c for c in await backend.channels("100") if c.id == "110")
        assert backend.is_unread(general)
        assert backend.presence("3") == "idle"

        page = await backend.messages("110", 50)
        assert [m.content for m in page[-2:]] == ["history 119", "history 120"]
        older = await backend.messages("110", 50, before=page[0].id)
        assert older[-1].id == str(int(page[0].id) - 1)

        sent = await backend.send("110", "hello", reply_to="1120")
        assert sent.reply_to is not None and sent.reply_to.snippet == "history 120"
        edited = await backend.edit("110", sent.id, "hello (edited)")
        assert edited.edited and edited.content == "hello (edited)"
        await backend.react("110", sent.id, "🔥")
        await backend.typing("110")
        await backend.ack("110", sent.id)
        assert not backend.is_unread(general)
        await backend.delete("110", sent.id)
        assert all(m["id"] != sent.id for m in FakeDiscord.history)

        await backend.set_presence("dnd")
        await backend.members("100", "110")
        for _ in range(100):
            if any(e.kind == "members" for e in events) and any(e.kind == "presence" for e in events):
                break
            await asyncio.sleep(0.02)
        assert gw.presence_updates == ["dnd"]
        assert gw.lazy_requests[0]["channels"] == {"110": [[0, 99]]}
        members = next(e.data for e in events if e.kind == "members")[2]
        assert [(m.display, m.status, m.group) for m in members] == [
            ("Kaori", "online", "Online"), ("Alice", "idle", "Online"), ("zed", "offline", "Offline")]
        assert ("3", "dnd") in [e.data for e in events if e.kind == "presence"]
        assert ("110", "3", "Alice") in [e.data for e in events if e.kind == "typing"]
        assert GUARD.blocked == []
    finally:
        await backend.stop()


async def test_bad_token_is_auth_error(discord):
    cfg, _ = discord
    backend = DiscordBackend(cfg, "user.token-revoked-revoked-revoked")
    with pytest.raises(AuthError):
        await backend.start(lambda ev: asyncio.sleep(0))
    await backend.stop()


async def test_guard_blocks_everything_but_api_host(discord):
    cfg, _ = discord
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


# ------------------------------------------------------------------ UI
def _log_text(app):
    from xx_kaori.ui.widgets import MessageLog
    return " ".join(" ".join(line.text for line in app.main.query_one(MessageLog).lines).split())


async def _wait(pilot, cond, tries=80):
    for _ in range(tries):
        if cond():
            return True
        await pilot.pause(0.05)
    return cond()


async def test_ui_token_login_and_full_account_flow(discord, tmp_path):
    from xx_kaori.ui.app import KaoriApp
    from xx_kaori.ui.login import LoginScreen
    from xx_kaori.ui.screens import PickerScreen
    from xx_kaori.ui.widgets import ChannelItem, MemberList, TypingBar

    cfg, gw = discord
    sessions = auth.SessionStore(tmp_path / "session.json")
    app = KaoriApp(cfg, sessions=sessions)
    app.bell = lambda: None
    async with app.run_test(size=(160, 45)) as pilot:
        await pilot.pause(0.2)
        assert isinstance(app.screen, LoginScreen)
        assert "Terms of Service" in str(app.screen.query_one("#login-warning").render())
        token_input = app.screen.query_one("#login-token", Input)
        assert token_input.password  # masked
        token_input.value = "garbage"
        await pilot.press("enter")
        await pilot.pause(0.2)
        assert "doesn't look like" in str(app.screen.query_one("#login-status").render())
        token_input.value = TOKEN
        await pilot.press("enter")
        assert await _wait(pilot, lambda: app.active_channel is not None and app.active_channel.id == "110")
        assert sessions.current.username == "kaori"

        labels = [i.channel.name for i in app.main.query(ChannelItem)]
        assert "secret" not in labels and "mods-only" in labels
        assert "history 120" in _log_text(app)
        assert await _wait(pilot, lambda: "Alice is typing" in str(app.main.query_one(TypingBar).render()))
        assert await _wait(pilot, lambda: "zed" in str(app.main.query_one("#member-text").render()))
        members_text = str(app.main.query_one(MemberList).query_one("#member-text").render())
        assert "Alice" in members_text and "OFFLINE" in members_text

        # reply via Ctrl+K, then edit and delete our message
        await pilot.press("ctrl+k")
        assert isinstance(app.screen, PickerScreen)
        await pilot.press("enter", "enter")  # newest message -> "↩ Reply"
        await pilot.pause(0.05)
        assert app.reply_to is not None and app.reply_to.id == "1120"
        composer = app.main.query_one("#composer", Input)
        composer.value = "replying :fire:"
        await pilot.press("enter")
        assert await _wait(pilot, lambda: any(m.content == "replying 🔥" for m in app.messages["110"]))
        mine = [m for m in app.messages["110"] if m.content == "replying 🔥"][0]
        assert mine.reply_to and mine.reply_to.snippet == "history 120"
        assert "↳" in _log_text(app)
        await app.run_command("edit replying (fixed)")
        assert await _wait(pilot, lambda: any(m.content == "replying (fixed)" and m.edited for m in app.messages["110"]))
        await app.run_command("delete")
        assert isinstance(app.screen, PickerScreen)
        await pilot.press("enter")  # "Yes, delete it"
        assert await _wait(pilot, lambda: not any(m.id == mine.id for m in app.messages["110"]))

        # older history
        count = len(app.messages["110"])
        await app.run_command("older")
        assert len(app.messages["110"]) > count and "history 1" in _log_text(app)

        # presence + logout
        await app.run_command("presence idle")
        assert await _wait(pilot, lambda: gw.presence_updates == ["idle"])
        await app.run_command("logout yes")
        assert await _wait(pilot, lambda: isinstance(app.screen, LoginScreen))
        assert FakeDiscord.logged_out and sessions.current is None
    assert GUARD.blocked == []


async def test_ui_password_2fa_login(discord, tmp_path):
    from xx_kaori.ui.app import KaoriApp
    from xx_kaori.ui.login import LoginScreen

    cfg, _ = discord
    sessions = auth.SessionStore(tmp_path / "s.json")
    app = KaoriApp(cfg, sessions=sessions)
    async with app.run_test(size=(140, 45)) as pilot:
        await pilot.pause(0.2)
        screen = app.screen
        screen.query_one("#login-user", Input).value = "captcha@example.com"
        screen.query_one("#login-pass", Input).value = "x"
        await pilot.click("#login-pass-btn")
        from xx_kaori.ui.captcha_screen import CaptchaScreen
        assert await _wait(pilot, lambda: isinstance(app.screen, CaptchaScreen))
        await pilot.press("escape")  # cancel the CAPTCHA -> login screen explains, nothing crashes
        assert await _wait(pilot, lambda: "CAPTCHA cancelled" in str(screen.query_one("#login-status").render()))
        assert await _wait(pilot, lambda: not screen._busy)
        screen.query_one("#login-user", Input).value = "kaori@example.com"
        pw = screen.query_one("#login-pass", Input)
        pw.value = "hunter2"
        pw.focus()
        await pilot.press("enter")
        assert await _wait(pilot, lambda: screen.query_one("#login-mfa-row").display), \
            str(screen.query_one("#login-status").render())
        assert screen.query_one("#login-pass", Input).value == ""  # password not kept around
        screen.query_one("#login-mfa", Input).value = "123456"
        await pilot.press("enter")
        assert await _wait(pilot, lambda: not isinstance(app.screen, LoginScreen) and app.me is not None)
        assert app.me.username == "kaori" and sessions.current.token == TOKEN


async def test_ui_login_with_captcha_solved_by_hand(discord, tmp_path, monkeypatch):
    from xx_kaori.ui import captcha_screen
    from xx_kaori.ui.app import KaoriApp
    from xx_kaori.ui.captcha_screen import CaptchaScreen
    from xx_kaori.ui.login import LoginScreen

    monkeypatch.setattr(captcha_screen, "has_display", lambda: False)
    monkeypatch.setattr(captcha_screen, "copy_text", lambda text: None)
    cfg, _ = discord
    sessions = auth.SessionStore(tmp_path / "s.json")
    app = KaoriApp(cfg, sessions=sessions)
    async with app.run_test(size=(150, 45)) as pilot:
        await pilot.pause(0.2)
        app.screen.query_one("#login-user", Input).value = "captcha@example.com"
        pw = app.screen.query_one("#login-pass", Input)
        pw.value = "whatever"
        pw.focus()
        await pilot.press("enter")
        assert await _wait(pilot, lambda: isinstance(app.screen, CaptchaScreen))
        assert "log in" in str(app.screen.query_one("#captcha-title").render())
        box = app.screen.query_one("#captcha-token", Input)
        box.value = "P1_human-solved-token-42"
        box.focus()
        await pilot.press("enter")
        assert await _wait(pilot, lambda: not isinstance(app.screen, (LoginScreen, CaptchaScreen)) and app.me)
        assert sessions.current.token == TOKEN
        retried = [b for m, p, _, _, b in FakeDiscord.seen if p == "/auth/login" and b.get("captcha_key")]
        assert retried and retried[-1]["captcha_key"] == "P1_human-solved-token-42"


async def test_expired_saved_session_goes_back_to_login(discord, tmp_path):
    from xx_kaori.models import Profile, User
    from xx_kaori.ui.app import KaoriApp
    from xx_kaori.ui.login import LoginScreen

    cfg, _ = discord
    sessions = auth.SessionStore(tmp_path / "s.json")
    sessions.remember(Profile(User("1", "kaori")), "user.token-revoked-revoked-revoked")
    app = KaoriApp(cfg, sessions=sessions)
    async with app.run_test(size=(140, 40)) as pilot:
        assert await _wait(pilot, lambda: isinstance(app.screen, LoginScreen))
        assert "session ended" in str(app.screen.query_one("#login-status").render())
        assert sessions.current is None


async def test_network_errors_do_not_crash(tmp_path):
    from xx_kaori.ui.app import KaoriApp

    cfg = Config(api_base_url="http://127.0.0.1:9/api/v10", token=TOKEN)  # nothing listens on :9
    lock_down(cfg.allowed_hosts)
    try:
        app = KaoriApp(cfg, sessions=auth.SessionStore(None))
        async with app.run_test(size=(120, 30)) as pilot:
            assert await _wait(pilot, lambda: app.status == "error")
            assert "startup failed" in _log_text(app) and "cannot reach 127.0.0.1" in _log_text(app)
            await app.run_command("theme green")  # UI keeps working
            assert app.theme_name == "green"
    finally:
        GUARD.uninstall()


# ------------------------------------------------------------------ CLI
def run_cli(*args, env_extra=None, cwd=None):
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("DISCORD_", "XX_KAORI_", "TELEMETRY", "STRICT", "API_BASE"))}
    env["XX_KAORI_TOKEN_STORE"] = "file"  # never touch the real OS keychain from tests
    env.update(env_extra or {})
    return subprocess.run([sys.executable, "-m", "xx_kaori", *args], capture_output=True, text=True,
                          env=env, cwd=cwd, timeout=60)


def test_cli_check_telemetry_strict_and_api_url(tmp_path):
    base = {"XDG_CONFIG_HOME": str(tmp_path), "XDG_DATA_HOME": str(tmp_path)}
    bad = run_cli("--check", env_extra={**base, "TELEMETRY_ENABLED": "true"}, cwd=tmp_path)
    assert bad.returncode == 2 and "TELEMETRY_ENABLED=true is not supported" in bad.stderr
    ok = run_cli("--check", env_extra={**base, "DISCORD_API_URL": "https://chat.example.org/api/v9"}, cwd=tmp_path)
    assert ok.returncode == 0, ok.stderr
    for line in ("TELEMETRY_ENABLED  = false", "STRICT_API_ONLY    = true",
                 "API_BASE_URL       = https://chat.example.org/api/v9",
                 "allowed hosts      = chat.example.org + gateway host announced by it",
                 "account            = not logged in"):
        assert line in ok.stdout


def test_cli_logout_forgets_sessions(tmp_path):
    from xx_kaori.models import Profile, User

    store = auth.SessionStore(tmp_path / "xx-kaori" / "session.json")
    store.remember(Profile(User("1", "kaori")), TOKEN)
    out = run_cli("--logout", env_extra={"XDG_DATA_HOME": str(tmp_path), "XDG_CONFIG_HOME": str(tmp_path)},
                  cwd=tmp_path)
    assert out.returncode == 0 and "forgot 1 saved session" in out.stdout
    assert auth.SessionStore(tmp_path / "xx-kaori" / "session.json").accounts == []


def test_cli_font_snippet(tmp_path):
    out = run_cli("--font-snippet", "alacritty", env_extra={"XDG_CONFIG_HOME": str(tmp_path)}, cwd=tmp_path)
    assert out.returncode == 0 and 'family = "JetBrainsMono Nerd Font"' in out.stdout
