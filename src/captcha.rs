//! CAPTCHA challenges - *you* solve them, XX Kaori delivers the answer and retries.
//!
//! On `captcha_key` / `captcha_sitekey` / `captcha_service` / `captcha_rqdata` /
//! `captcha_rqtoken` the REST layer asks the UI; the UI starts a one-time helper page
//! on 127.0.0.1 (random secret path, Host check, one-shot JSON POST) that renders hCaptcha,
//! opens it in a browser when a display exists, otherwise prints/copies the link (with an
//! `ssh -L` hint) and accepts a pasted token. No automatic solving, no solver services,
//! no pretending to be discord.com.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Challenge {
    pub service: String,
    pub sitekey: String,
    pub rqdata: String,
    pub rqtoken: String,
    pub session_id: String,
    pub keys: Vec<String>,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string()
}

impl Challenge {
    pub fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        if !["captcha_key", "captcha_sitekey", "captcha_service"].iter().any(|k| obj.contains_key(*k)) {
            return None;
        }
        let keys = match v.get("captcha_key") {
            Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            Some(Value::String(x)) => vec![x.clone()],
            _ => vec![],
        };
        let service = s(v, "captcha_service");
        Some(Self {
            service: if service.is_empty() { "hcaptcha".into() } else { service.to_ascii_lowercase() },
            sitekey: s(v, "captcha_sitekey"),
            rqdata: s(v, "captcha_rqdata"),
            rqtoken: s(v, "captcha_rqtoken"),
            session_id: s(v, "captcha_session_id"),
            keys,
        })
    }
    pub fn previous_rejected(&self) -> bool {
        self.keys.iter().any(|k| matches!(k.as_str(), "invalid-response" | "expired" | "captcha-expired"))
    }
    pub fn renderable(&self) -> bool {
        self.service == "hcaptcha" && !self.sitekey.is_empty()
    }
    pub fn describe(&self) -> String {
        let mut p = vec![format!("service={}", self.service)];
        if !self.sitekey.is_empty() {
            p.push(format!("sitekey={}", self.sitekey));
        }
        if !self.rqdata.is_empty() {
            p.push("rqdata=yes".into());
        }
        if !self.rqtoken.is_empty() {
            p.push("rqtoken=yes".into());
        }
        p.join(" ")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Solution {
    pub key: String,
    pub rqtoken: String,
    pub session_id: String,
}

impl Solution {
    pub fn new(ch: &Challenge, raw: &str) -> Result<Self, String> {
        Ok(Self { key: clean_solution(raw)?, rqtoken: ch.rqtoken.clone(), session_id: ch.session_id.clone() })
    }
    pub fn headers(&self) -> Vec<(&'static str, String)> {
        let mut h = vec![("X-Captcha-Key", self.key.clone())];
        if !self.rqtoken.is_empty() {
            h.push(("X-Captcha-Rqtoken", self.rqtoken.clone()));
        }
        if !self.session_id.is_empty() {
            h.push(("X-Captcha-Session-Id", self.session_id.clone()));
        }
        h
    }
    /// For /auth/* JSON bodies.
    pub fn add_to_body(&self, body: &mut Value) {
        if let Some(o) = body.as_object_mut() {
            o.insert("captcha_key".into(), Value::String(self.key.clone()));
            if !self.rqtoken.is_empty() {
                o.insert("captcha_rqtoken".into(), Value::String(self.rqtoken.clone()));
            }
        }
    }
}

pub fn clean_solution(raw: &str) -> Result<String, String> {
    let k = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    let ok_chars = k.chars().all(|c| c.is_ascii_alphanumeric() || "_-.:=+/".contains(c));
    if (10..=20000).contains(&k.len()) && ok_chars {
        Ok(k.to_string())
    } else {
        Err("that doesn't look like a CAPTCHA response token (paste the whole token)".into())
    }
}

// ----------------------------------------------------------------------------- environment
pub fn is_ssh(env: &HashMap<String, String>) -> bool {
    ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"].iter().any(|k| env.get(*k).is_some_and(|v| !v.is_empty()))
}

pub fn has_display(env: &HashMap<String, String>, os: &str) -> bool {
    match os {
        "macos" => !is_ssh(env),
        "windows" => true,
        _ => ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|k| env.get(*k).is_some_and(|v| !v.is_empty())),
    }
}

fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

pub fn browser_command(target: &str, os: &str) -> Option<Vec<String>> {
    match os {
        "macos" => which("open").map(|o| vec![o.display().to_string(), target.into()]),
        "windows" => Some(vec!["cmd".into(), "/c".into(), "start".into(), String::new(), target.into()]),
        _ => ["xdg-open", "gio", "sensible-browser", "x-www-browser"].iter().find_map(|n| {
            which(n).map(|p| {
                let p = p.display().to_string();
                if *n == "gio" { vec![p, "open".into(), target.into()] } else { vec![p, target.into()] }
            })
        }),
    }
}

/// Open an http(s) link in the local browser when a display exists. Never panics.
pub fn open_in_browser(url: &str, env: &HashMap<String, String>) -> bool {
    if !(url.starts_with("https://") || url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:")) {
        return false;
    }
    if !has_display(env, std::env::consts::OS) {
        return false;
    }
    let Some(cmd) = browser_command(url, std::env::consts::OS) else { return false };
    Command::new(&cmd[0]).args(&cmd[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok()
}

/// Copy with the first clipboard tool that works; returns its name. Never panics.
pub fn copy_text(text: &str, env: &HashMap<String, String>) -> Option<&'static str> {
    let tools: [(&'static str, &[&str], Option<&str>); 5] = [
        ("pbcopy", &[], None),
        ("wl-copy", &[], Some("WAYLAND_DISPLAY")),
        ("xclip", &["-selection", "clipboard"], Some("DISPLAY")),
        ("xsel", &["--clipboard", "--input"], Some("DISPLAY")),
        ("clip.exe", &[], None),
    ];
    for (name, args, needs) in tools {
        if needs.is_some_and(|k| env.get(k).is_none_or(|v| v.is_empty())) {
            continue;
        }
        let Some(bin) = which(name) else { continue };
        let child = Command::new(bin).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if let Ok(mut c) = child {
            if let Some(mut stdin) = c.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(text.as_bytes());
            }
            if c.wait().map(|s| s.success()).unwrap_or(false) {
                return Some(name);
            }
        }
    }
    None
}

pub fn ssh_hint(port: u16, ssh: bool) -> String {
    if !ssh {
        return String::new();
    }
    format!("on SSH: run  ssh -N -L {port}:127.0.0.1:{port} <this-host>  on your computer and open the link there")
}

// ----------------------------------------------------------------------------- helper page
fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn render_page(ch: &Challenge, action: &str) -> String {
    if !ch.renderable() {
        return format!(
            "<!doctype html><html><head><meta charset=utf-8><title>XX Kaori - CAPTCHA</title></head>\
             <body style='background:#0b1220;color:#dbeafe;font:16px system-ui;padding:3em'>\
             <h1>XX Kaori - Discord wants a CAPTCHA</h1><p>The challenge type <code>{}</code> can't be shown \
             outside Discord's own website. Log in once at <a style='color:#5ab4ff' href='https://discord.com/login'>\
             discord.com/login</a>, then use token login in XX Kaori.</p></body></html>",
            html_escape(&ch.service)
        );
    }
    let cfg = serde_json::json!({"sitekey": ch.sitekey, "rqdata": ch.rqdata}).to_string();
    let cfg = cfg.replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026");
    format!(
        r#"<!doctype html><html lang=en><head><meta charset=utf-8><meta name=referrer content=no-referrer>
<title>XX Kaori - CAPTCHA</title>
<style>body{{background:#0b1220;color:#dbeafe;font:16px/1.5 system-ui;display:flex;justify-content:center;padding:3em 1em}}
main{{max-width:40em}}textarea{{width:100%;height:6em;background:#000;color:#9fe;border:1px solid #2a4a73}}
.ok{{color:#4fd1c5}}.bad{{color:#f7768e}}small{{color:#6f8bb0}}</style>
<script src="https://js.hcaptcha.com/1/api.js?render=explicit&onload=xk" async defer></script></head>
<body><main><h1>XX Kaori - Discord wants a CAPTCHA</h1>
<p>Action: <b>{action}</b>. Solve it below; the answer goes straight back to your XX Kaori window.</p>
<div id=w></div><p id=s><small>loading hCaptcha...</small></p>
<p><small>No auto-send? Paste this token into the XX Kaori CAPTCHA dialog:</small></p>
<textarea id=t readonly></textarea>
<p><small>If hCaptcha says the site key is not valid for this domain, Discord restricts this challenge to
its own website: log in once at discord.com in a normal browser, then use token login.</small></p></main>
<script>const C={cfg};
function done(tok){{document.getElementById('t').value=tok;
fetch(location.pathname+'/solve',{{method:'POST',headers:{{'Content-Type':'application/json'}},body:JSON.stringify({{token:tok}})}})
.then(r=>r.ok?r.text():Promise.reject(r.status)).then(()=>{{const s=document.getElementById('s');s.className='ok';
s.textContent='Done - go back to the terminal.';}}).catch(e=>{{const s=document.getElementById('s');s.className='bad';
s.textContent='Could not reach XX Kaori ('+e+'); copy the token below.';}});}}
function xk(){{const id=hcaptcha.render('w',{{sitekey:C.sitekey,theme:'dark',callback:done}});
if(C.rqdata){{hcaptcha.setData(id,{{rqdata:C.rqdata}});}}document.getElementById('s').innerHTML='<small>solve it</small>';}}
</script></body></html>"#,
        action = html_escape(action)
    )
}

pub struct Helper {
    pub url: String,
    pub port: u16,
    #[cfg_attr(not(test), allow(dead_code))]
    pub secret: String,
    pub result: oneshot::Receiver<String>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn secret() -> String {
    use rand::RngExt;
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut rng = rand::rng();
    (0..32).map(|_| A[rng.random_range(0..A.len())] as char).collect()
}

/// Start the one-time helper page on 127.0.0.1:`port` (0 = random).
pub async fn start_helper(ch: Challenge, action: String, port: u16) -> std::io::Result<Helper> {
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let port = listener.local_addr()?.port();
    let secret = secret();
    let (tx, rx) = oneshot::channel::<String>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let page = render_page(&ch, &action);
    let sec = secret.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let (tx, page, sec) = (tx.clone(), page.clone(), sec.clone());
            tokio::spawn(async move {
                let (status, ctype, body) = handle(&mut sock, port, &sec, &page, &tx).await;
                let head = format!(
                    "HTTP/1.1 {status} {}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
                     Referrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n\
                     Connection: close\r\n\r\n",
                    if status == 200 { "OK" } else { "Error" },
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    Ok(Helper { url: format!("http://127.0.0.1:{port}/{secret}"), port, secret, result: rx, task })
}

type Reply = (u16, &'static str, Vec<u8>);

async fn handle(
    sock: &mut tokio::net::TcpStream,
    port: u16,
    sec: &str,
    page: &str,
    tx: &Arc<Mutex<Option<oneshot::Sender<String>>>>,
) -> Reply {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let read = tokio::time::timeout(std::time::Duration::from_secs(10), sock.read(&mut chunk)).await;
        match read {
            Ok(Ok(n)) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => return (400, "text/plain", b"bad request".to_vec()),
        }
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > 16 * 1024 {
            return (400, "text/plain", b"too large".to_vec());
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, path) = (first.next().unwrap_or_default(), first.next().unwrap_or_default());
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())))
        .collect();
    let host = headers.get("host").cloned().unwrap_or_default();
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return (403, "text/plain", b"wrong host".to_vec());
    }
    let base = format!("/{sec}");
    if method == "GET" && path == base {
        return (200, "text/html; charset=utf-8", page.as_bytes().to_vec());
    }
    if method == "POST" && path == format!("{base}/solve") {
        let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        if len == 0 || len > 32 * 1024 || !headers.get("content-type").is_some_and(|c| c.starts_with("application/json")) {
            return (400, "text/plain", b"bad body".to_vec());
        }
        let mut body = buf[header_end..].to_vec();
        while body.len() < len {
            match tokio::time::timeout(std::time::Duration::from_secs(10), sock.read(&mut chunk)).await {
                Ok(Ok(n)) if n > 0 => body.extend_from_slice(&chunk[..n]),
                _ => return (400, "text/plain", b"short body".to_vec()),
            }
        }
        let token = serde_json::from_slice::<Value>(&body[..len])
            .ok()
            .and_then(|v| v.get("token").and_then(|t| t.as_str()).map(String::from))
            .unwrap_or_default();
        let Ok(token) = clean_solution(&token) else { return (400, "text/plain", b"bad token".to_vec()) };
        let sender = tx.lock().ok().and_then(|mut g| g.take());
        return match sender {
            Some(s) => {
                let _ = s.send(token);
                (200, "text/plain", b"ok".to_vec())
            }
            None => (409, "text/plain", b"already used".to_vec()),
        };
    }
    (404, "text/plain", b"not found".to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::net::TcpStream;

    fn challenge() -> Challenge {
        Challenge::from_json(&json!({"captcha_key": ["captcha-required"], "captcha_sitekey": "site-1",
            "captcha_service": "hcaptcha", "captcha_rqdata": "</script><script>alert(1)", "captcha_rqtoken": "rqt",
            "captcha_session_id": "s1"}))
        .unwrap()
    }

    #[test]
    fn parse_and_solution() {
        assert!(Challenge::from_json(&json!({"message": "Missing Access"})).is_none());
        let c = challenge();
        assert!(c.renderable() && !c.previous_rejected());
        let bad = Challenge::from_json(&json!({"captcha_key": "invalid-response", "captcha_service": "recaptcha"})).unwrap();
        assert!(bad.previous_rejected() && !bad.renderable());
        let s = Solution::new(&c, " \"P1_good-solution-123\" ").unwrap();
        assert_eq!(s.headers(), vec![("X-Captcha-Key", "P1_good-solution-123".into()),
            ("X-Captcha-Rqtoken", "rqt".into()), ("X-Captcha-Session-Id", "s1".into())]);
        let mut body = json!({"login": "x"});
        s.add_to_body(&mut body);
        assert_eq!(body["captcha_key"], "P1_good-solution-123");
        for junk in ["", "short", "has spaces in it", "<script>alert(1)</script>"] {
            assert!(clean_solution(junk).is_err());
        }
    }

    #[test]
    fn environment() {
        let e = |p: &[(&str, &str)]| p.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>();
        assert!(has_display(&e(&[("DISPLAY", ":0")]), "linux"));
        assert!(!has_display(&e(&[]), "linux"));
        assert!(!has_display(&e(&[("SSH_CONNECTION", "x")]), "macos"));
        assert!(ssh_hint(8765, true).contains("ssh -N -L 8765:127.0.0.1:8765"));
        assert!(!open_in_browser("file:///etc/passwd", &e(&[("DISPLAY", ":0")])));
        assert!(copy_text("x", &e(&[])).is_none() || cfg!(target_os = "macos"));
    }

    async fn http(port: u16, req: String) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let status = out.split(' ').nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
        (status, out.split("\r\n\r\n").nth(1).unwrap_or_default().to_string())
    }

    fn post(port: u16, path: &str, body: &str, host: &str, ctype: &str) -> String {
        format!("POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()).replace("{port}", &port.to_string())
    }

    #[tokio::test]
    async fn helper_page_security_one_shot() {
        let mut h = start_helper(challenge(), "send a <message>".into(), 0).await.unwrap();
        let (p, sec) = (h.port, h.secret.clone());
        let (st, page) = http(p, format!("GET /{sec} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n")).await;
        assert_eq!(st, 200);
        assert!(page.contains("site-1") && !page.contains("</script><script>alert") && page.contains("\\u003c/script"));
        assert!(page.contains("send a &lt;message&gt;"));
        assert_eq!(http(p, format!("GET /{sec} HTTP/1.1\r\nHost: evil:{p}\r\n\r\n")).await.0, 403);
        assert_eq!(http(p, format!("GET /guess HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n")).await.0, 404);
        let host = format!("127.0.0.1:{p}");
        let path = format!("/{sec}/solve");
        assert_eq!(http(p, post(p, &path, r#"{"token":"P1_good-solution-123"}"#, &host, "text/plain")).await.0, 400);
        assert_eq!(http(p, post(p, &path, r#"{"token":"x"}"#, &host, "application/json")).await.0, 400);
        assert_eq!(http(p, post(p, &path, r#"{"token":"P1_good-solution-123"}"#, &format!("localhost:{p}"), "application/json")).await.0, 200);
        assert_eq!((&mut h.result).await.unwrap(), "P1_good-solution-123");
        assert_eq!(http(p, post(p, &path, r#"{"token":"P1_good-solution-123"}"#, &host, "application/json")).await.0, 409);
    }
}
