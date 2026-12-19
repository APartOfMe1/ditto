//! Local HTTP API for Stream Deck (its "Web Requests" plugin), scripts and
//! the phone remote. Off by default; every request needs the token.
//!
//! - `GET /?token=…`                      phone remote page
//! - `GET /api/actions?token=…`           every action (id, name, group, hold)
//! - `GET|POST /api/action/<id>?token=…`  run it (`&pressed=0` to release)
//! - `GET /api/state?token=…`             presets, bypass, mute

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ditto_host::Host;
use ditto_strings::tr;
use serde_json::json;

pub struct Remote {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Remote {
    fn drop(&mut self) {
        // The accept loop polls this flag; when it ends, the listener is
        // dropped and the port is free again straight away.
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        set_status(false, None);
    }
}

/// Whether the server is up, and why not if it failed: for the Controllers page.
static STATUS: Mutex<(bool, Option<String>)> = Mutex::new((false, None));

fn set_status(running: bool, error: Option<String>) {
    if let Ok(mut s) = STATUS.lock() {
        *s = (running, error);
    }
}

pub fn status() -> serde_json::Value {
    let (running, error) = STATUS.lock().map(|s| s.clone()).unwrap_or((false, None));
    json!({ "running": running, "error": error })
}

/// Binds the port, waiting briefly for a previous server to let go of it.
fn bind(lan: bool, port: u16) -> std::io::Result<std::net::TcpListener> {
    let ip = if lan { [0, 0, 0, 0] } else { [127, 0, 0, 1] };
    let addr = std::net::SocketAddr::from((ip, port));
    let mut tries = 0;
    loop {
        match std::net::TcpListener::bind(addr) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(150));
            }
            r => return r,
        }
    }
}

/// A sentence saying why the port can't be used, and what to do about it.
fn bind_error(port: u16, e: &std::io::Error) -> String {
    match (e.kind(), e.raw_os_error()) {
        (std::io::ErrorKind::AddrInUse, _) => tr!("controllers.remote_port_in_use", port = port),
        // WSAEACCES: Hyper-V, WSL or Docker have reserved the port.
        (std::io::ErrorKind::PermissionDenied, _) | (_, Some(10013)) => tr!("controllers.remote_port_reserved", port = port),
        _ => tr!("controllers.remote_couldnt_start", port = port, error = e),
    }
}

const PAGE: &str = include_str!("../ui/remote.html");

/// The remote page with its text filled in from Ditto's strings file:
/// `{{group.key}}` in the HTML, `{{json:group.key}}` inside the script.
fn page() -> String {
    let mut out = String::with_capacity(PAGE.len() + 512);
    let mut rest = PAGE;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else {
            rest = &rest[i..];
            break;
        };
        let tag = &after[..j];
        match tag.strip_prefix("json:") {
            Some(key) => out.push_str(&serde_json::to_string(&ditto_strings::format(key, &[])).unwrap_or_default()),
            None => {
                let text = ditto_strings::format(tag, &[]);
                out.push_str(&text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;"));
            }
        }
        rest = &after[j + 2..];
    }
    out.push_str(rest);
    out
}

/// Constant-time compare so the token can't be guessed byte by byte.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn query<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    url.split_once('?')?.1.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v))
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn new_token() -> String {
    // Not security-critical randomness, but unguessable enough for a LAN remote.
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for _ in 0..2 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// This PC's LAN address (no packets are sent).
pub fn lan_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.168.0.1:9").ok()?;
    s.local_addr().ok().map(|a| a.ip().to_string())
}

/// What the remote page needs: switches, presets, collections, Time-Warp,
/// the vocoder and what's playing. Missing modules just leave their part empty.
fn remote_state(h: &mut Host) -> serde_json::Value {
    let snap = h.snapshot();
    let mut call = |m: &str, c: &str, a: serde_json::Value| h.module_call(m, c, a).unwrap_or(serde_json::Value::Null);
    let list = |v: serde_json::Value| if v.is_array() { v } else { json!([]) };
    let collections = list(call("library", "collections", json!({})));
    let playing = list(call("library", "now_playing", json!({})));
    let warp = call("timewarp", "settings", json!({}));
    let warp_status = call("timewarp", "status", json!({}));
    let songs = call("vocoder", "list", json!({}));
    let voc = call("vocoder", "status", json!({}));
    let slots: Vec<serde_json::Value> = warp["slots"].as_array().map(|a| a.iter().map(|s| json!({ "id": s["id"], "name": s["name"] })).collect()).unwrap_or_default();
    json!({
        "status": { "silenced": snap.silenced, "muted": snap.muted, "bypass": snap.bypass },
        "presets": snap.presets.iter().map(|p| json!({ "id": p.id, "name": p.name, "category": p.tags.first(), "favorite": p.favorite })).collect::<Vec<_>>(),
        "active_preset": snap.active_preset,
        "collections": collections,
        "playing": playing,
        "timewarp": { "slots": slots, "replay_secs": warp["replay_secs"], "stoppable": warp_status["stoppable"] },
        "vocoder": {
            "songs": songs.as_array().map(|a| a.iter().map(|s| json!({ "id": s["id"], "title": s["title"], "secs": s["secs"] })).collect::<Vec<_>>()).unwrap_or_default(),
            "song": voc["song"], "playing": voc["playing"], "pos": voc["pos"], "secs": voc["secs"],
        },
    })
}

/// One request, read from a connection.
struct Request {
    method: String,
    url: String,
    token_header: Option<String>,
}

/// Reads the request line and headers (and skips any small body).
fn read_request(stream: &mut std::net::TcpStream) -> Option<Request> {
    use std::io::{BufRead, BufReader, Read};
    let mut r = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let url = parts.next()?.to_string();
    let (mut token_header, mut body_len) = (None, 0usize);
    for _ in 0..64 {
        let mut h = String::new();
        if r.read_line(&mut h).ok()? == 0 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            let (k, v) = (k.trim(), v.trim());
            if k.eq_ignore_ascii_case("x-ditto-token") {
                token_header = Some(v.to_string());
            } else if k.eq_ignore_ascii_case("content-length") {
                body_len = v.parse().unwrap_or(0);
            }
        }
    }
    // Stream Deck plugins may POST a body; read and ignore it (up to 64 KB).
    let mut sink = vec![0u8; body_len.min(64 * 1024)];
    let _ = r.read_exact(&mut sink);
    Some(Request { method, url, token_header })
}

fn respond(stream: &mut std::net::TcpStream, status: u16, content_type: &str, extra: &str, body: &[u8]) {
    use std::io::Write;
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let cache = if extra.contains("Cache-Control") { "" } else { "Cache-Control: no-store\r\n" };
    let head = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{cache}Connection: close\r\n{extra}\r\n", body.len());
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn handle(host: &Arc<Mutex<Host>>, mut stream: std::net::TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let Some(req) = read_request(&mut stream) else { return };
    let json_resp = |stream: &mut std::net::TcpStream, status: u16, v: serde_json::Value| respond(stream, status, "application/json", "", v.to_string().as_bytes());
    if req.method != "GET" && req.method != "POST" {
        return json_resp(&mut stream, 405, json!({ "error": "use GET or POST" }));
    }
    let url = req.url;
    let path = url.split('?').next().unwrap_or("").to_string();
    // The page's fonts: public files, so no token (CSS can't send one).
    if let Some(font) = path.strip_prefix("/fonts/") {
        let bytes: Option<&[u8]> = match font {
            "Barlow-400.woff2" => Some(include_bytes!("../ui/fonts/Barlow-400.woff2")),
            "Barlow-600.woff2" => Some(include_bytes!("../ui/fonts/Barlow-600.woff2")),
            "Barlow-700.woff2" => Some(include_bytes!("../ui/fonts/Barlow-700.woff2")),
            "BarlowSemiCondensed-700.woff2" => Some(include_bytes!("../ui/fonts/BarlowSemiCondensed-700.woff2")),
            "AzeretMono.woff2" => Some(include_bytes!("../ui/fonts/AzeretMono.woff2")),
            _ => None,
        };
        return match bytes {
            Some(b) => respond(&mut stream, 200, "font/woff2", "Cache-Control: max-age=86400\r\n", b),
            None => json_resp(&mut stream, 404, json!({ "error": "not found" })),
        };
    }
    let given = req.token_header.or_else(|| query(&url, "token").map(String::from)).unwrap_or_default();
    // Read each time, so a new token works without restarting the server.
    let token = host.lock().map(|h| h.settings.controls.remote_token.clone()).unwrap_or_default();
    if token.is_empty() || !same(&given, &token) {
        return json_resp(&mut stream, 401, json!({ "error": "missing or wrong token" }));
    }
    match path.as_str() {
        "/" | "/remote" => respond(
            &mut stream,
            200,
            "text/html; charset=utf-8",
            "Content-Security-Policy: default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'\r\n",
            page().as_bytes(),
        ),
        "/api/actions" => match host.lock() {
            Ok(h) => json_resp(&mut stream, 200, json!(h.actions())),
            Err(_) => json_resp(&mut stream, 500, json!({ "error": "busy" })),
        },
        "/api/state" => match host.lock() {
            Ok(h) => {
                let s = h.snapshot();
                json_resp(&mut stream, 200, json!({ "presets": s.presets.iter().map(|p| json!({ "id": p.id, "name": p.name })).collect::<Vec<_>>(), "active_preset": s.active_preset, "bypass": s.bypass, "muted": s.muted, "silenced": s.silenced }))
            }
            Err(_) => json_resp(&mut stream, 500, json!({ "error": "busy" })),
        },
        // Everything the remote page shows, in one go.
        "/api/remote" => match host.lock() {
            Ok(mut h) => {
                let v = remote_state(&mut h);
                json_resp(&mut stream, 200, v)
            }
            Err(_) => json_resp(&mut stream, 500, json!({ "error": "busy" })),
        },
        // Clips for one tab of the soundboard: ?filter=col:<id>|favorites|all&q=…
        "/api/sounds" => {
            let filter = query(&url, "filter").map(decode).unwrap_or_else(|| "all".into());
            let q = query(&url, "q").map(decode).unwrap_or_default();
            match host.lock() {
                Ok(mut h) => {
                    let list = h.module_call("library", "list", json!({ "filter": filter, "query": q, "limit": 400, "sort": if q.is_empty() { "az" } else { "recent" } })).unwrap_or(json!({ "items": [] }));
                    let pads = filter.strip_prefix("col:").and_then(|id| h.module_call("library", "pads", json!({ "id": id })).ok()).unwrap_or(json!([]));
                    json_resp(&mut stream, 200, json!({ "items": list["items"], "total": list["total"], "pads": pads }))
                }
                Err(_) => json_resp(&mut stream, 500, json!({ "error": "busy" })),
            }
        }
        // A short list of safe commands: play or stop clips, drive the vocoder, replays.
        p if p.starts_with("/api/do/") => {
            let cmd = &p["/api/do/".len()..];
            let id = query(&url, "id").map(decode);
            let num = |k: &str| query(&url, k).and_then(|v| v.parse::<f64>().ok());
            let call = match cmd {
                "library.play" => id.map(|id| ("library", "play", json!({ "id": id }))),
                "library.seek" => match (num("voice"), num("secs")) {
                    (Some(v), Some(s)) => Some(("library", "seek", json!({ "voice": v as u64, "secs": s.max(0.0) }))),
                    _ => None,
                },
                "library.stop" => Some(("library", "stop", num("voice").map(|v| json!({ "voice": v as u64 })).unwrap_or(json!({})))),
                "vocoder.select" => id.map(|id| ("vocoder", "select", json!({ "id": id }))),
                "vocoder.toggle" => Some(("vocoder", "toggle", json!({}))),
                "vocoder.seek" => num("secs").map(|s| ("vocoder", "seek", json!({ "secs": s }))),
                "timewarp.replay" => Some(("timewarp", "replay", json!({}))),
                "timewarp.stop" => Some(("timewarp", "stop", json!({}))),
                _ => None,
            };
            match call {
                None => json_resp(&mut stream, 404, json!({ "error": format!("no command {cmd}") })),
                Some((module, c, args)) => match host.lock() {
                    Ok(mut h) => match h.module_call(module, c, args) {
                        Ok(v) => json_resp(&mut stream, 200, json!({ "ok": true, "result": v })),
                        Err(e) => json_resp(&mut stream, 400, json!({ "error": e.to_string() })),
                    },
                    Err(_) => json_resp(&mut stream, 500, json!({ "error": "busy" })),
                },
            }
        }
        p if p.starts_with("/api/action/") => {
            let action = decode(&p["/api/action/".len()..]);
            let pressed = query(&url, "pressed").map(|v| v != "0" && v != "false").unwrap_or(true);
            let found = match host.lock() {
                Ok(mut h) => {
                    let ok = h.actions().iter().any(|a| a.id == action);
                    if ok {
                        h.run_action(&action, pressed);
                    }
                    Some(ok)
                }
                Err(_) => None,
            };
            match found {
                Some(true) => json_resp(&mut stream, 200, json!({ "ok": true })),
                Some(false) => json_resp(&mut stream, 404, json!({ "error": format!("no action {action}") })),
                None => json_resp(&mut stream, 500, json!({ "error": "busy" })),
            }
        }
        _ => json_resp(&mut stream, 404, json!({ "error": "not found" })),
    }
}

/// Starts the server if enabled in settings. Ensures a token exists.
pub fn start(host: &Arc<Mutex<Host>>) -> Option<Remote> {
    let (port, lan) = {
        let mut h = host.lock().ok()?;
        if !h.settings.controls.remote_enabled {
            set_status(false, None);
            return None;
        }
        if h.settings.controls.remote_token.is_empty() {
            h.settings.controls.remote_token = new_token();
            h.save_settings();
        }
        let c = &h.settings.controls;
        (c.remote_port, c.remote_lan)
    };
    let listener = match bind(lan, port).and_then(|l| l.set_nonblocking(true).map(|_| l)) {
        Ok(l) => l,
        Err(e) => {
            let msg = bind_error(port, &e);
            set_status(false, Some(msg.clone()));
            if let Ok(mut h) = host.lock() {
                h.module_toast(&msg);
            }
            return None;
        }
    };
    set_status(true, None);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let host = host.clone();
    let thread = std::thread::Builder::new()
        .name("ditto-remote".into())
        .spawn(move || {
            // Polled so stopping never waits on a blocked accept().
            while !stop2.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let host = host.clone();
                        // Each request on its own short-lived thread, so one
                        // slow client can't hold up a button press.
                        let _ = std::thread::Builder::new().name("ditto-remote-req".into()).spawn(move || handle(&host, stream));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(30)),
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        })
        .ok()?;
    Some(Remote { stop, thread: Some(thread) })
}

#[cfg(test)]
mod tests {
    #[test]
    fn remote_page_text_is_filled_in() {
        let page = super::page();
        assert!(!page.contains("{{"), "a {{key}} was left in the remote page");
        assert!(page.contains(">Clean voice<"));
        assert!(page.contains(r#"hold: "hold""#));
    }

    use super::*;

    #[test]
    fn helpers() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
        assert_eq!(query("/api/x?token=t1&pressed=0", "pressed"), Some("0"));
        assert_eq!(query("/api/x?token=t1", "pressed"), None);
        assert_eq!(decode("library.play.hello%20there"), "library.play.hello there");
        assert_eq!(new_token().len(), 32);
    }

    fn get(port: u16, path: &str) -> (u16, String) {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).unwrap();
        let out = String::from_utf8_lossy(&raw);
        let code = out[9..12].parse().unwrap();
        // Split once: the body itself has blank lines (\r\n\r\n once git checks
        // the page out with CRLF endings, as it does on Windows CI).
        (code, out.split_once("\r\n\r\n").map_or("", |(_, body)| body).to_string())
    }

    #[test]
    fn serves_actions_only_with_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Host::new(ditto_host::DataDir::at(dir.path().to_path_buf()).unwrap()).unwrap();
        h.settings.controls.remote_enabled = true;
        h.settings.controls.remote_port = 17999;
        let host = Arc::new(Mutex::new(h));
        let _server = start(&host).expect("server");
        let token = host.lock().unwrap().settings.controls.remote_token.clone();
        assert_eq!(get(17999, "/api/actions").0, 401);
        assert_eq!(get(17999, "/api/actions?token=wrong").0, 401);
        let (code, body) = get(17999, &format!("/api/actions?token={token}"));
        assert_eq!(code, 200);
        assert!(body.contains("voice.bypass"));
        assert!(!host.lock().unwrap().snapshot().bypass);
        assert_eq!(get(17999, &format!("/api/action/voice.bypass?token={token}")).0, 200);
        assert!(host.lock().unwrap().snapshot().bypass);
        assert_eq!(get(17999, &format!("/api/action/nope?token={token}")).0, 404);
        let (code, page) = get(17999, &format!("/?token={token}"));
        assert_eq!(code, 200);
        assert!(page.contains("/api/remote") && !page.contains("{{"), "the page is served with its text filled in");
        // Everything the page shows, in one call, behind the token.
        assert_eq!(get(17999, "/api/remote").0, 401);
        let (code, body) = get(17999, &format!("/api/remote?token={token}"));
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"]["bypass"], true);
        assert!(v["presets"].is_array() && v["collections"].is_array());
        assert_eq!(get(17999, &format!("/api/sounds?filter=all&token={token}")).0, 200);
        // Only the short list of commands is open to the page.
        assert_ne!(get(17999, &format!("/api/do/library.stop?token={token}")).0, 404);
        assert_eq!(get(17999, &format!("/api/do/library.delete?token={token}")).0, 404);
        assert_eq!(get(17999, "/api/do/library.stop").0, 401);
        // Fonts need no token, since CSS can't send one.
        assert_eq!(get(17999, "/fonts/Barlow-400.woff2").0, 200);
        assert_eq!(get(17999, "/fonts/../settings.json").0, 404);
    }

    #[test]
    fn restarts_on_the_same_port_and_explains_a_busy_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Host::new(ditto_host::DataDir::at(dir.path().to_path_buf()).unwrap()).unwrap();
        h.settings.controls.remote_enabled = true;
        h.settings.controls.remote_port = 17998;
        let host = Arc::new(Mutex::new(h));
        // Stop and start straight away, as a settings change does.
        for _ in 0..3 {
            let s = start(&host).expect("restarts on the same port");
            assert_eq!(status()["running"], true);
            drop(s);
        }
        // A Stream Deck style POST with a body and the token in a header.
        {
            use std::io::{Read, Write};
            let _s = start(&host).unwrap();
            let token = host.lock().unwrap().settings.controls.remote_token.clone();
            let mut c = std::net::TcpStream::connect(("127.0.0.1", 17998)).unwrap();
            write!(c, "POST /api/action/voice.bypass HTTP/1.1\r\nHost: x\r\nX-Ditto-Token: {token}\r\nContent-Length: 7\r\n\r\n{{\"a\":1}}").unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            assert!(out.starts_with("HTTP/1.1 200"), "{out}");
            assert!(host.lock().unwrap().snapshot().bypass);
        }
        // A new token works without a restart.
        let _s = start(&host).unwrap();
        host.lock().unwrap().settings.controls.remote_token = "fresh".into();
        assert_eq!(get(17998, "/api/actions?token=fresh").0, 200);
        drop(_s);

        // Something else holding the port: a clear message, not a raw error.
        let _other = std::net::TcpListener::bind(("127.0.0.1", 17997)).unwrap();
        host.lock().unwrap().settings.controls.remote_port = 17997;
        assert!(start(&host).is_none());
        let err = status()["error"].as_str().unwrap_or_default().to_string();
        assert!(err.contains("17997") && err.contains("already in use"), "{err}");
    }
}
