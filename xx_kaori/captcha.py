"""CAPTCHA challenges from Discord — solved by *you*, delivered by XX Kaori.

When an API call answers with ``captcha_key`` / ``captcha_sitekey`` /
``captcha_service`` / ``captcha_rqdata`` / ``captcha_rqtoken``, XX Kaori:

1. parses the challenge (``CaptchaChallenge.from_response``);
2. shows it to the human: a one-time local helper page on 127.0.0.1 that
   renders the hCaptcha widget with the given sitekey/rqdata, opened in a
   browser when a display is available, or printed (and copied) for
   headless/SSH/TTY use; the solution can also be pasted by hand;
3. retries the original request with the solution
   (``X-Captcha-Key`` / ``X-Captcha-Rqtoken`` / ``X-Captcha-Session-Id`` headers,
   and ``captcha_key`` / ``captcha_rqtoken`` in the JSON body for /auth calls).

What it deliberately does NOT do: solve CAPTCHAs automatically, talk to
CAPTCHA-solving services, or pretend to be discord.com. hCaptcha site keys can
be restricted to Discord's own domains — if the widget refuses to load on the
helper page, log in once in a normal browser and use token login instead.
"""

from __future__ import annotations

import asyncio
import html
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
from dataclasses import dataclass, field
from typing import Any, Mapping

CAPTCHA_FIELDS = ("captcha_key", "captcha_sitekey", "captcha_service", "captcha_rqdata", "captcha_rqtoken",
                  "captcha_session_id")
_SOLUTION_RE = re.compile(r"^[A-Za-z0-9_\-.:=+/]{10,20000}$")
MAX_BODY = 32 * 1024


# ---------------------------------------------------------------------------- model
@dataclass(frozen=True)
class CaptchaChallenge:
    service: str = "hcaptcha"
    sitekey: str = ""
    rqdata: str = ""
    rqtoken: str = ""
    session_id: str = ""
    keys: tuple[str, ...] = ()          # e.g. ("captcha-required",) or ("invalid-response",)
    url: str = ""                       # if a server ever sends a direct challenge URL
    extra: Mapping[str, Any] = field(default_factory=dict)

    @classmethod
    def from_response(cls, data: Any) -> "CaptchaChallenge | None":
        """Return a challenge if ``data`` (a JSON error body) asks for a CAPTCHA, else None."""
        if not isinstance(data, dict):
            return None
        if not any(k in data for k in ("captcha_key", "captcha_sitekey", "captcha_service")):
            return None
        raw_keys = data.get("captcha_key") or []
        keys = tuple(str(k) for k in (raw_keys if isinstance(raw_keys, list) else [raw_keys]))
        url = str(data.get("captcha_url") or data.get("url") or "")
        return cls(
            service=str(data.get("captcha_service") or "hcaptcha").lower(),
            sitekey=str(data.get("captcha_sitekey") or ""),
            rqdata=str(data.get("captcha_rqdata") or ""),
            rqtoken=str(data.get("captcha_rqtoken") or ""),
            session_id=str(data.get("captcha_session_id") or ""),
            keys=keys,
            url=url if url.startswith("https://") else "",
            extra={k: v for k, v in data.items() if k.startswith("captcha_") and k not in CAPTCHA_FIELDS},
        )

    @property
    def previous_rejected(self) -> bool:
        """Discord says the solution we sent was wrong or expired."""
        return any(k in ("invalid-response", "expired", "captcha-expired") for k in self.keys)

    @property
    def renderable(self) -> bool:
        """Can the local helper show this challenge (needs an hCaptcha sitekey)?"""
        return self.service == "hcaptcha" and bool(self.sitekey)

    def describe(self) -> str:
        parts = [f"service={self.service}"]
        if self.sitekey:
            parts.append(f"sitekey={self.sitekey}")
        if self.rqdata:
            parts.append("rqdata=yes")
        if self.rqtoken:
            parts.append("rqtoken=yes")
        if self.keys:
            parts.append("keys=" + ",".join(self.keys))
        return " ".join(parts)


@dataclass(frozen=True)
class CaptchaSolution:
    key: str
    rqtoken: str = ""
    session_id: str = ""

    @classmethod
    def for_challenge(cls, challenge: CaptchaChallenge, key: str) -> "CaptchaSolution":
        return cls(clean_solution(key), challenge.rqtoken, challenge.session_id)

    def headers(self) -> dict[str, str]:
        h = {"X-Captcha-Key": self.key}
        if self.rqtoken:
            h["X-Captcha-Rqtoken"] = self.rqtoken
        if self.session_id:
            h["X-Captcha-Session-Id"] = self.session_id
        return h

    def body_fields(self) -> dict[str, str]:
        b = {"captcha_key": self.key}
        if self.rqtoken:
            b["captcha_rqtoken"] = self.rqtoken
        return b


class CaptchaError(ValueError):
    pass


def clean_solution(raw: str) -> str:
    key = raw.strip().strip('"').strip("'")
    if not _SOLUTION_RE.match(key):
        raise CaptchaError("that doesn't look like a CAPTCHA response token (paste the whole token)")
    return key


# ---------------------------------------------------------------------------- environment
def is_ssh(environ: Mapping[str, str] | None = None) -> bool:
    env = os.environ if environ is None else environ
    return bool(env.get("SSH_CONNECTION") or env.get("SSH_CLIENT") or env.get("SSH_TTY"))


def has_display(environ: Mapping[str, str] | None = None, platform: str | None = None) -> bool:
    """Is there a graphical session where a browser could open (on *this* machine)?"""
    env = os.environ if environ is None else environ
    plat = platform or sys.platform
    if plat == "darwin":
        return not is_ssh(env)  # over SSH `open` would pop up on the remote Mac's screen
    if plat.startswith("win"):
        return True
    return bool(env.get("DISPLAY") or env.get("WAYLAND_DISPLAY"))


def browser_command(url: str, platform: str | None = None) -> list[str] | None:
    plat = platform or sys.platform
    if plat == "darwin":
        tool = shutil.which("open")
        return [tool, url] if tool else None
    if plat.startswith("win"):
        return ["cmd", "/c", "start", "", url]
    for name in ("xdg-open", "gio", "sensible-browser", "x-www-browser"):
        tool = shutil.which(name)
        if tool:
            return [tool, "open", url] if name == "gio" else [tool, url]
    return None


def open_in_browser(url: str, environ: Mapping[str, str] | None = None, platform: str | None = None) -> bool:
    """Open ``url`` in the local browser when a display exists. Never raises."""
    if not url.startswith(("http://127.0.0.1:", "http://localhost:", "https://")):
        return False
    if not has_display(environ, platform):
        return False
    cmd = browser_command(url, platform)
    if cmd is None:
        return False
    try:
        subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL,
                         start_new_session=True)
        return True
    except OSError:
        return False


CLIPBOARD_TOOLS = (
    ("pbcopy", []),
    ("wl-copy", []),
    ("xclip", ["-selection", "clipboard"]),
    ("xsel", ["--clipboard", "--input"]),
    ("clip.exe", []),
)


def copy_text(text: str, environ: Mapping[str, str] | None = None) -> str | None:
    """Copy with the first available clipboard tool. Returns its name, or None (never raises)."""
    env = os.environ if environ is None else environ
    for name, args in CLIPBOARD_TOOLS:
        if name == "wl-copy" and not env.get("WAYLAND_DISPLAY"):
            continue
        if name in ("xclip", "xsel") and not env.get("DISPLAY"):
            continue
        tool = shutil.which(name)
        if not tool:
            continue
        try:
            proc = subprocess.run([tool, *args], input=text.encode(), timeout=3,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
        except (OSError, subprocess.SubprocessError):
            continue
        if proc.returncode == 0:
            return name
    return None


def ssh_tunnel_hint(port: int, environ: Mapping[str, str] | None = None, ssh: bool | None = None) -> str:
    if not (is_ssh(environ) if ssh is None else ssh):
        return ""
    return (f"you're on SSH: on your own computer run  ssh -N -L {port}:127.0.0.1:{port} <this-host>  "
            f"and open the URL there")


# ---------------------------------------------------------------------------- helper page
PAGE = """<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="referrer" content="no-referrer">
<title>XX Kaori — CAPTCHA</title>
<style>
 body{{background:#0b1220;color:#dbeafe;font:16px/1.5 system-ui,sans-serif;display:flex;justify-content:center;padding:3em 1em}}
 main{{max-width:40em}} code,textarea{{font-family:ui-monospace,monospace}} h1{{font-size:1.3em}}
 textarea{{width:100%;height:6em;background:#000;color:#9fe;border:1px solid #2a4a73}}
 .ok{{color:#4fd1c5}} .bad{{color:#f7768e}} small{{color:#6f8bb0}}
</style>
<script src="https://js.hcaptcha.com/1/api.js?render=explicit&onload=xxKaoriReady" async defer></script>
</head><body><main>
<h1>XX Kaori — Discord wants a CAPTCHA</h1>
<p>Action: <b>{action}</b>. Solve the challenge below; the answer goes straight back to the
XX Kaori window that opened this page (on this machine, port {port}).</p>
<div id="w"></div>
<p id="s"><small>loading hCaptcha…</small></p>
<p><small>No auto-send? Copy this token into the XX Kaori CAPTCHA dialog:</small></p>
<textarea id="t" readonly placeholder="the token appears here after solving"></textarea>
<p><small>If hCaptcha says the site key is not valid for this domain, Discord restricts this
challenge to its own website: log in once in a normal browser at discord.com, then use token login
in XX Kaori.</small></p>
</main>
<script>
const CFG = {cfg};
function done(token) {{
  document.getElementById('t').value = token;
  fetch(location.pathname + '/solve', {{method:'POST', headers:{{'Content-Type':'application/json'}},
        body: JSON.stringify({{token: token}})}})
    .then(r => r.ok ? r.text() : Promise.reject(r.status))
    .then(() => {{ const s=document.getElementById('s'); s.className='ok';
                   s.textContent='Done — you can close this tab and go back to the terminal.'; }})
    .catch(e => {{ const s=document.getElementById('s'); s.className='bad';
                   s.textContent='Could not reach XX Kaori ('+e+'). Copy the token below into the terminal.'; }});
}}
function xxKaoriReady() {{
  const id = hcaptcha.render('w', {{sitekey: CFG.sitekey, theme: 'dark', callback: done,
             'expired-callback': () => {{ document.getElementById('s').textContent='expired — solve again'; }}}});
  if (CFG.rqdata) {{ hcaptcha.setData(id, {{rqdata: CFG.rqdata}}); }}
  document.getElementById('s').innerHTML = '<small>solve the challenge</small>';
}}
</script></body></html>
"""

UNSUPPORTED_PAGE = """<!doctype html><html><head><meta charset="utf-8"><title>XX Kaori — CAPTCHA</title></head>
<body style="background:#0b1220;color:#dbeafe;font:16px system-ui;padding:3em">
<h1>XX Kaori — Discord wants a CAPTCHA</h1>
<p>The challenge type <code>{service}</code> can't be shown outside Discord's own website.</p>
<p>Log in once in a normal browser at <a style="color:#5ab4ff" href="https://discord.com/login">discord.com/login</a>
(solving the CAPTCHA there), then use <b>token login</b> in XX Kaori.</p></body></html>
"""


def render_page(challenge: CaptchaChallenge, action: str, port: int) -> str:
    if not challenge.renderable:
        return UNSUPPORTED_PAGE.format(service=html.escape(challenge.service))
    cfg = json.dumps({"sitekey": challenge.sitekey, "rqdata": challenge.rqdata})
    cfg = cfg.replace("<", "\\u003c").replace(">", "\\u003e").replace("&", "\\u0026")  # safe inside <script>
    return PAGE.format(action=html.escape(action), port=port, cfg=cfg)


class CaptchaHelper:
    """One-shot local web page on 127.0.0.1 that hands the human's solution back.

    * random secret path (unguessable URL), Host header must be 127.0.0.1/localhost
      (blocks DNS-rebinding), JSON-only POST, small body limit, single use;
    * closes itself after a solution or ``stop()``.
    """

    def __init__(self, challenge: CaptchaChallenge, action: str, port: int = 0) -> None:
        self.challenge = challenge
        self.action = action
        self.want_port = port
        self.secret = secrets.token_urlsafe(24)
        self.port = 0
        self._server: asyncio.base_events.Server | None = None
        self.result: asyncio.Future[str] | None = None

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}/{self.secret}"

    async def start(self) -> str:
        self.result = asyncio.get_running_loop().create_future()
        self._server = await asyncio.start_server(self._handle, "127.0.0.1", self.want_port)
        self.port = self._server.sockets[0].getsockname()[1]
        return self.url

    async def stop(self) -> None:
        if self._server is not None:
            self._server.close()
            try:
                await asyncio.wait_for(self._server.wait_closed(), 2)
            except (asyncio.TimeoutError, Exception):
                pass
            self._server = None
        if self.result is not None and not self.result.done():
            self.result.cancel()

    async def wait(self, timeout: float | None = None) -> str:
        assert self.result is not None, "start() first"
        return await asyncio.wait_for(asyncio.shield(self.result), timeout)

    async def _handle(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            status, ctype, body = await self._respond(reader)
        except Exception:
            status, ctype, body = 400, "text/plain", b"bad request"
        head = (f"HTTP/1.1 {status} {'OK' if status == 200 else 'Error'}\r\n"
                f"Content-Type: {ctype}\r\nContent-Length: {len(body)}\r\n"
                "Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n"
                "X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n")
        try:
            writer.write(head.encode() + body)
            await writer.drain()
        finally:
            writer.close()

    async def _respond(self, reader: asyncio.StreamReader) -> tuple[int, str, bytes]:
        request_line = (await asyncio.wait_for(reader.readline(), 10)).decode("latin-1").strip()
        method, path, _ = (request_line.split(" ") + ["", "", ""])[:3]
        headers: dict[str, str] = {}
        while True:
            line = (await asyncio.wait_for(reader.readline(), 10)).decode("latin-1")
            if line in ("\r\n", "\n", ""):
                break
            k, _, v = line.partition(":")
            headers[k.strip().lower()] = v.strip()
        host = headers.get("host", "")
        if host not in (f"127.0.0.1:{self.port}", f"localhost:{self.port}"):
            return 403, "text/plain", b"wrong host"
        base = f"/{self.secret}"
        if method == "GET" and path == base:
            return 200, "text/html; charset=utf-8", render_page(self.challenge, self.action, self.port).encode()
        if method == "POST" and path == base + "/solve":
            length = int(headers.get("content-length", "0") or 0)
            if length <= 0 or length > MAX_BODY or not headers.get("content-type", "").startswith("application/json"):
                return 400, "text/plain", b"bad body"
            data = json.loads(await asyncio.wait_for(reader.readexactly(length), 10))
            token = clean_solution(str(data.get("token", "")))
            if self.result is None or self.result.done():
                return 409, "text/plain", b"already used"
            self.result.set_result(token)
            return 200, "text/plain", b"ok"
        return 404, "text/plain", b"not found"
