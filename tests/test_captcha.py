import asyncio
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest
from textual.widgets import Input

from xx_kaori import captcha as cap
from xx_kaori.captcha import CaptchaChallenge, CaptchaError, CaptchaHelper, CaptchaSolution, clean_solution
from xx_kaori.config import Config, load_config
from xx_kaori.net.backend import DemoBackend
from xx_kaori.net.rest import CaptchaRequiredError, RestClient
from xx_kaori.privacy import GUARD, lock_down

GOOD = "P1_good-solution-123"
CHALLENGE = {"captcha_key": ["captcha-required"], "captcha_sitekey": "a9b5fb07-92ff-493f-86fe-352a2803b3df",
             "captcha_service": "hcaptcha", "captcha_rqdata": "rq/DATA+1==", "captcha_rqtoken": "rqt",
             "captcha_session_id": "sess-1"}


# ------------------------------------------------------------------ parsing
def test_parse_challenge_variants():
    assert CaptchaChallenge.from_response({"message": "Missing Access", "code": 50001}) is None
    assert CaptchaChallenge.from_response(None) is None
    c = CaptchaChallenge.from_response(CHALLENGE)
    assert (c.service, c.sitekey, c.rqdata, c.rqtoken, c.session_id) == (
        "hcaptcha", CHALLENGE["captcha_sitekey"], "rq/DATA+1==", "rqt", "sess-1")
    assert c.renderable and not c.previous_rejected and "rqdata=yes" in c.describe()
    bad = CaptchaChallenge.from_response({**CHALLENGE, "captcha_key": ["invalid-response"]})
    assert bad.previous_rejected
    weird = CaptchaChallenge.from_response({"captcha_key": "captcha-required", "captcha_service": "recaptcha",
                                            "captcha_url": "javascript:alert(1)"})
    assert weird.keys == ("captcha-required",) and not weird.renderable and weird.url == ""


def test_solution_headers_body_and_validation():
    c = CaptchaChallenge.from_response(CHALLENGE)
    s = CaptchaSolution.for_challenge(c, f'  "{GOOD}" ')
    assert s.headers() == {"X-Captcha-Key": GOOD, "X-Captcha-Rqtoken": "rqt", "X-Captcha-Session-Id": "sess-1"}
    assert s.body_fields() == {"captcha_key": GOOD, "captcha_rqtoken": "rqt"}
    for junk in ("", "short", "has spaces in it ok", "<script>alert(1)</script>xx"):
        with pytest.raises(CaptchaError):
            clean_solution(junk)


# ------------------------------------------------------------------ REST retry
class FakeApi(BaseHTTPRequestHandler):
    seen: list = []

    def log_message(self, *a):
        pass

    def _send(self, code, body):
        raw = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        FakeApi.seen.append((self.path, dict(self.headers), body))
        if self.path == "/api/v10/auth/login":
            key = body.get("captcha_key")
            if key == GOOD and body.get("captcha_rqtoken") == "rqt":
                return self._send(200, {"token": "user.token-from-login-123456"})
            if key:
                return self._send(400, {**CHALLENGE, "captcha_key": ["invalid-response"]})
            return self._send(400, CHALLENGE)
        if self.path == "/api/v10/channels/110/messages":
            if self.headers.get("X-Captcha-Key") == GOOD and self.headers.get("X-Captcha-Rqtoken") == "rqt" \
                    and "captcha_key" not in body:
                return self._send(200, {"id": "77", "channel_id": "110", "content": body["content"],
                                        "author": {"id": "1", "username": "you"},
                                        "timestamp": "2026-11-29T12:00:00+00:00"})
            if self.headers.get("X-Captcha-Key"):
                return self._send(400, {**CHALLENGE, "captcha_key": ["invalid-response"]})
            return self._send(400, CHALLENGE)
        self._send(404, {"message": "no"})


@pytest.fixture
def api():
    FakeApi.seen = []
    server = ThreadingHTTPServer(("127.0.0.1", 0), FakeApi)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    cfg = Config(api_base_url=f"http://127.0.0.1:{server.server_address[1]}/api/v10")
    yield cfg
    server.shutdown()


async def test_login_retried_with_solution(api):
    calls = []

    async def handler(challenge, action):
        calls.append((challenge, action))
        return CaptchaSolution.for_challenge(challenge, GOOD)

    rest = RestClient(api, captcha_handler=handler)
    data = await rest.login("me@example.com", "pw")
    await rest.aclose()
    assert data["token"].startswith("user.token")
    assert len(calls) == 1 and calls[0][1] == "log in" and calls[0][0].rqdata == "rq/DATA+1=="
    retried = FakeApi.seen[-1][2]
    assert retried["captcha_key"] == GOOD and retried["login"] == "me@example.com"


async def test_rejected_solution_asks_again(api):
    answers = iter(["P1_wrong-solution-000", GOOD])
    seen = []

    async def handler(challenge, action):
        seen.append(challenge.previous_rejected)
        return CaptchaSolution.for_challenge(challenge, next(answers))

    rest = RestClient(api, "user.token-123456789_abcdefghij", handler)
    msg = await rest.send_message("110", "hi")
    await rest.aclose()
    assert msg.content == "hi" and seen == [False, True]
    path, headers, body = FakeApi.seen[-1]
    assert headers["X-Captcha-Key"] == GOOD and headers["X-Captcha-Session-Id"] == "sess-1"
    assert "captcha_key" not in body  # only /auth calls get it in the body


async def test_no_handler_cancel_and_give_up(api):
    rest = RestClient(api)
    with pytest.raises(CaptchaRequiredError) as e:
        await rest.login("a", "b")
    assert not e.value.cancelled and e.value.challenge.sitekey and e.value.action == "log in"

    async def cancel(challenge, action):
        return None

    rest.captcha_handler = cancel
    with pytest.raises(CaptchaRequiredError) as e:
        await rest.login("a", "b")
    assert e.value.cancelled

    async def always_wrong(challenge, action):
        return CaptchaSolution.for_challenge(challenge, "P1_wrong-solution-000")

    rest.captcha_handler = always_wrong
    with pytest.raises(CaptchaRequiredError) as e:
        await rest.login("a", "b")
    assert e.value.challenge.previous_rejected
    await rest.aclose()


async def test_password_login_with_captcha_handler(api):
    from xx_kaori import auth

    async def handler(challenge, action):
        return CaptchaSolution.for_challenge(challenge, GOOD)

    assert await auth.password_login(api, "me@example.com", "pw", handler) == "user.token-from-login-123456"

    async def cancel(challenge, action):
        return None

    with pytest.raises(auth.CaptchaRequired) as e:
        await auth.password_login(api, "me@example.com", "pw", cancel)
    assert e.value.cancelled and "cancelled" in str(e.value)


# ------------------------------------------------------------------ helper page
async def _http(port, raw: bytes) -> tuple[int, bytes]:
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(raw)
    await writer.drain()
    data = await reader.read()
    writer.close()
    status = int(data.split(b" ", 2)[1])
    return status, data.split(b"\r\n\r\n", 1)[1]


def _post(port, path, body, host=None, ctype="application/json"):
    payload = json.dumps(body).encode()
    return (f"POST {path} HTTP/1.1\r\nHost: {host or f'127.0.0.1:{port}'}\r\nContent-Type: {ctype}\r\n"
            f"Content-Length: {len(payload)}\r\n\r\n").encode() + payload


async def test_helper_page_security_and_one_shot():
    challenge = CaptchaChallenge.from_response({**CHALLENGE, "captcha_rqdata": "</script><script>alert(1)"})
    helper = CaptchaHelper(challenge, "send a <message>")
    url = await helper.start()
    port, secret = helper.port, helper.secret
    assert url == f"http://127.0.0.1:{port}/{secret}" and len(secret) >= 24
    try:
        status, page = await _http(port, f"GET /{secret} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n".encode())
        assert status == 200 and CHALLENGE["captcha_sitekey"].encode() in page
        assert b"</script><script>alert" not in page and b"\\u003c/script\\u003e" in page
        assert b"send a &lt;message&gt;" in page and b"js.hcaptcha.com" in page
        assert (await _http(port, f"GET /{secret} HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n".encode()))[0] == 403
        assert (await _http(port, f"GET /guess HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n".encode()))[0] == 404
        assert (await _http(port, _post(port, f"/{secret}/solve", {"token": GOOD}, ctype="text/plain")))[0] == 400
        assert (await _http(port, _post(port, f"/{secret}/solve", {"token": "x"})))[0] == 400
        assert not helper.result.done()
        assert (await _http(port, _post(port, f"/{secret}/solve", {"token": GOOD}, host=f"localhost:{port}")))[0] == 200
        assert await helper.wait(1) == GOOD
        assert (await _http(port, _post(port, f"/{secret}/solve", {"token": GOOD})))[0] == 409
    finally:
        await helper.stop()


async def test_helper_timeout_and_unsupported_service():
    helper = CaptchaHelper(CaptchaChallenge(service="recaptcha"), "log in")
    await helper.start()
    try:
        status, page = await _http(helper.port, f"GET /{helper.secret} HTTP/1.1\r\nHost: 127.0.0.1:{helper.port}\r\n\r\n".encode())
        assert status == 200 and b"discord.com/login" in page and b"token login" in page
        with pytest.raises(asyncio.TimeoutError):
            await helper.wait(0.1)
    finally:
        await helper.stop()


# ------------------------------------------------------------------ environment
def test_display_and_ssh_detection():
    assert cap.has_display({"DISPLAY": ":0"}, "linux")
    assert cap.has_display({"WAYLAND_DISPLAY": "wayland-0"}, "linux")
    assert not cap.has_display({}, "linux")
    assert cap.has_display({}, "darwin") and not cap.has_display({"SSH_CONNECTION": "1 2 3 4"}, "darwin")
    assert cap.is_ssh({"SSH_TTY": "/dev/pts/1"}) and not cap.is_ssh({})
    assert "ssh -N -L 8765:127.0.0.1:8765" in cap.ssh_tunnel_hint(8765, {"SSH_CONNECTION": "x"})
    assert cap.ssh_tunnel_hint(8765, {}) == ""


def test_open_in_browser(monkeypatch):
    calls = []
    monkeypatch.setattr(cap.subprocess, "Popen", lambda cmd, **kw: calls.append(cmd))
    monkeypatch.setattr(cap.shutil, "which", lambda name: f"/usr/bin/{name}" if name == "xdg-open" else None)
    assert not cap.open_in_browser("http://127.0.0.1:1/x", {}, "linux")             # headless
    assert not cap.open_in_browser("file:///etc/passwd", {"DISPLAY": ":0"}, "linux")  # only http(s) links
    assert cap.open_in_browser("http://127.0.0.1:1/x", {"DISPLAY": ":0"}, "linux")
    assert calls == [["/usr/bin/xdg-open", "http://127.0.0.1:1/x"]]
    monkeypatch.setattr(cap.shutil, "which", lambda name: None)
    assert not cap.open_in_browser("http://127.0.0.1:1/x", {"DISPLAY": ":0"}, "linux")  # no opener, no error


def test_copy_text_tools(monkeypatch):
    monkeypatch.setattr(cap.shutil, "which", lambda name: None)
    assert cap.copy_text("x", {}) is None  # nothing installed -> quietly None
    ran = []

    class Done:
        returncode = 0

    monkeypatch.setattr(cap.shutil, "which", lambda name: f"/bin/{name}" if name in ("wl-copy", "xclip") else None)
    monkeypatch.setattr(cap.subprocess, "run", lambda cmd, **kw: ran.append(cmd) or Done())
    assert cap.copy_text("x", {"WAYLAND_DISPLAY": "w"}) == "wl-copy"
    assert cap.copy_text("x", {"DISPLAY": ":0"}) == "xclip"
    assert ran[-1] == ["/bin/xclip", "-selection", "clipboard"]

    def boom(cmd, **kw):
        raise OSError("broken")

    monkeypatch.setattr(cap.subprocess, "run", boom)
    assert cap.copy_text("x", {"DISPLAY": ":0"}) is None


def test_captcha_config(tmp_path):
    env = {"XDG_CONFIG_HOME": str(tmp_path), "AUTO_OPEN_CAPTCHA_BROWSER": "false", "XX_KAORI_CAPTCHA_PORT": "8765"}
    cfg = load_config(env_path=tmp_path / "none", environ=env)
    assert not cfg.auto_open_captcha_browser and cfg.captcha_helper_port == 8765 and cfg.captcha_helper
    toml = tmp_path / "c.toml"
    toml.write_text("[captcha]\nauto_open_browser = false\nhelper = false\ntimeout = 60\n")
    cfg = load_config(toml, tmp_path / "none", environ={})
    assert (cfg.auto_open_captcha_browser, cfg.captcha_helper, cfg.captcha_timeout) == (False, False, 60.0)


# ------------------------------------------------------------------ TUI flows
class CaptchaDemo(DemoBackend):
    """Demo account whose message sending goes through the real REST client + fake API."""

    def __init__(self, cfg, api_cfg):
        super().__init__(cfg)
        self.rest = RestClient(api_cfg, "user.token-123456789_abcdefghij")

    async def send(self, channel_id, content, reply_to=None):
        return await self.rest.send_message("110", content, reply_to)

    async def stop(self):
        await self.rest.aclose()


async def _wait(pilot, cond, tries=100):
    for _ in range(tries):
        if cond():
            return True
        await pilot.pause(0.05)
    return cond()


def _app(api, monkeypatch, display=False, opened=None):
    from xx_kaori.ui import captcha_screen
    from xx_kaori.ui.app import KaoriApp

    monkeypatch.setattr(captcha_screen, "has_display", lambda: display)
    monkeypatch.setattr(captcha_screen, "is_ssh", lambda: not display)
    monkeypatch.setattr(captcha_screen, "copy_text", lambda text: None)
    monkeypatch.setattr(captcha_screen, "open_in_browser",
                        lambda url: (opened.append(url) or True) if opened is not None else False)
    cfg = Config()
    backend = CaptchaDemo(cfg, api)
    app = KaoriApp(cfg, backend)
    backend.rest.captcha_handler = app.solve_captcha
    app.bell = lambda: None
    return app


async def _send(app, pilot, text):
    composer = app.main.query_one("#composer", Input)
    composer.value = text
    composer.focus()
    await pilot.press("enter")


async def test_tui_headless_browser_page_solves_and_message_is_sent(api, monkeypatch):
    from xx_kaori.ui.captcha_screen import CaptchaScreen

    lock_down(["127.0.0.1"])
    try:
        app = _app(api, monkeypatch, display=False)
        async with app.run_test(size=(150, 45)) as pilot:
            await pilot.pause(0.3)
            await _send(app, pilot, "needs a captcha")
            assert await _wait(pilot, lambda: isinstance(app.screen, CaptchaScreen))
            screen = app.screen
            assert await _wait(pilot, lambda: screen.helper is not None and screen.helper.port)
            text = str(screen.query_one("#captcha-url").render())
            assert screen.url in text and "ssh -N -L" in text            # headless + SSH: URL + tunnel hint
            assert "No graphical browser" in str(screen.query_one("#captcha-status").render())
            assert app.captcha_pending is not None
            # the human solves it in a browser elsewhere; the page posts the token back
            port, secret = screen.helper.port, screen.helper.secret
            assert (await _http(port, _post(port, f"/{secret}/solve", {"token": GOOD})))[0] == 200
            assert await _wait(pilot, lambda: not isinstance(app.screen, CaptchaScreen))
            assert await _wait(pilot, lambda: any(m.content == "needs a captcha" for m in app.messages["110"]))
            assert app.captcha_pending is None
    finally:
        GUARD.uninstall()


async def test_tui_manual_token_wrong_then_right_and_cancel(api, monkeypatch):
    from xx_kaori.ui.captcha_screen import CaptchaScreen

    lock_down(["127.0.0.1"])
    try:
        app = _app(api, monkeypatch, display=False)
        async with app.run_test(size=(150, 45)) as pilot:
            await pilot.pause(0.3)
            await _send(app, pilot, "first")
            assert await _wait(pilot, lambda: isinstance(app.screen, CaptchaScreen))
            box = app.screen.query_one("#captcha-token", Input)
            box.value = "nope"                       # invalid format -> stays open
            await pilot.press("enter")
            assert isinstance(app.screen, CaptchaScreen)
            assert "doesn't look like" in str(app.screen.query_one("#captcha-status").render())
            box.value = "P1_wrong-solution-000"      # well-formed but Discord rejects it
            await pilot.press("enter")
            assert await _wait(pilot, lambda: isinstance(app.screen, CaptchaScreen)
                               and app.screen.challenge.previous_rejected)
            assert "rejected or expired" in " ".join(str(w.render()) for w in app.screen.query("Static"))
            app.screen.query_one("#captcha-token", Input).value = GOOD
            app.screen.query_one("#captcha-token", Input).focus()
            await pilot.press("enter")
            assert await _wait(pilot, lambda: any(m.content == "first" for m in app.messages["110"]))

            await _send(app, pilot, "second")        # cancel -> not sent, no crash
            assert await _wait(pilot, lambda: isinstance(app.screen, CaptchaScreen))
            await pilot.press("escape")
            assert await _wait(pilot, lambda: not isinstance(app.screen, CaptchaScreen))
            await pilot.pause(0.2)
            assert not any(m.content == "second" for m in app.messages["110"])
            log = " ".join(" ".join(l.text for l in app.main.query_one("#messages").lines).split())
            assert "send failed" in log and "CAPTCHA cancelled" in log
    finally:
        GUARD.uninstall()


async def test_tui_auto_opens_browser_when_display(api, monkeypatch):
    from xx_kaori.ui.captcha_screen import CaptchaScreen

    opened: list = []
    lock_down(["127.0.0.1"])
    try:
        app = _app(api, monkeypatch, display=True, opened=opened)
        async with app.run_test(size=(150, 45)) as pilot:
            await pilot.pause(0.3)
            await _send(app, pilot, "hello")
            assert await _wait(pilot, lambda: isinstance(app.screen, CaptchaScreen) and opened)
            assert opened[0] == app.screen.url and opened[0].startswith("http://127.0.0.1:")
            assert "Opened in your browser" in str(app.screen.query_one("#captcha-status").render())
            await pilot.press("escape")
        # auto-open can be switched off
        opened.clear()
        app = _app(api, monkeypatch, display=True, opened=opened)
        app.cfg.auto_open_captcha_browser = False
        async with app.run_test(size=(150, 45)) as pilot:
            await pilot.pause(0.3)
            await _send(app, pilot, "hello")
            assert await _wait(pilot, lambda: isinstance(app.screen, CaptchaScreen) and app.screen.url)
            await pilot.pause(0.2)
            assert opened == []
            await pilot.press("escape")
    finally:
        GUARD.uninstall()
