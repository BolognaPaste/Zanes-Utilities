//! The chat's web server. Friends open its address in a browser (it serves the same web client as the Electron app),
//! or join from their own copy of the app. Ported from chat-server.js, with the same API:
//!
//! - `GET /api/info`, `POST /api/join` (anyone); `GET /api/snapshot`, `GET /api/history`, `POST /api/send`,
//!   `/api/typing`, `/api/delete` (signed in with `Authorization: Bearer <token>`).
//! - `POST /api/connect` opens an event stream and `GET /api/poll?sid=..&ack=..` long-polls it: the request waits up
//!   to 25 seconds for something to happen.
//!
//! Each connection has its own thread, so a waiting poll holds nothing else up.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::http::{self, Request, Response};
use super::hub::{ChatError, ChatResult, Event, Hub, Me, SubId, join_request, js_string};
use crate::store::random_hex;

const HTML: &[u8] = include_bytes!("../../assets/chat/chat-web.html");
const WEB_JS: &[u8] = include_bytes!("../../assets/chat/chat-web.js");
const UI_JS: &[u8] = include_bytes!("../../assets/chat/chat-ui.js");
const CSS: &[u8] = include_bytes!("../../assets/chat/chat.css");

/// The web client's files, by path: the same files the Electron app serves.
fn static_file(path: &str) -> Option<(&'static [u8], &'static str)> {
    Some(match path {
        "/" => (HTML, "text/html; charset=utf-8"),
        "/chat-web.js" => (WEB_JS, "text/javascript; charset=utf-8"),
        "/chat-ui.js" => (UI_JS, "text/javascript; charset=utf-8"),
        "/chat.css" => (CSS, "text/css; charset=utf-8"),
        _ => return None,
    })
}

const HEADERS: [(&str, &str); 6] = [
    ("Cache-Control", "no-store"),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("X-Frame-Options", "DENY"),
    (
        "Content-Security-Policy",
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("Content-Type", ""),
];
const JSON_TYPE: &str = "application/json; charset=utf-8";
const TEXT_TYPE: &str = "text/plain; charset=utf-8";
const MAX_BODY: usize = 8 * 1024;
const MAX_CONNS: usize = 150;
const MAX_PER_USER: usize = 5;
const POLL_TIME: Duration = Duration::from_secs(25);
const IDLE_TIME: Duration = Duration::from_secs(50);
const REAP_EVERY: Duration = Duration::from_secs(10);
const QUEUE_MAX: usize = 400;

/// What the host's window shows about the server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub running: bool,
    pub port: u16,
    pub lan: bool,
    /// The addresses friends can open.
    pub urls: Vec<String>,
    /// Open event streams (one per browser tab or app window).
    pub connected: usize,
}

/// One open event stream.
struct Conn {
    uid: String,
    sub: Mutex<Option<SubId>>,
    state: Mutex<ConnState>,
    wake: Condvar,
}

#[derive(Default)]
struct ConnState {
    /// Events not yet acknowledged, numbered.
    queue: Vec<(u64, Event)>,
    n: u64,
    /// Events were dropped because nobody collected them; the client must load everything again.
    over: bool,
    seen: Option<Instant>,
    /// Polls waiting right now.
    waiting: usize,
    /// Raised to send a waiting poll home (a newer poll arrived).
    nudge: u64,
    ended: bool,
}

impl Conn {
    fn state(&self) -> MutexGuard<'_, ConnState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct Running {
    http: http::Server,
    reaper: JoinHandle<()>,
    stop: Arc<AtomicBool>,
    port: u16,
    lan: bool,
}

struct Inner {
    hub: Arc<Mutex<Hub>>,
    conns: Mutex<HashMap<String, Arc<Conn>>>,
    run: Mutex<Option<Running>>,
    /// The host name of the internet link, which is then allowed in the Host header.
    tunnel_host: Mutex<Option<String>>,
    hostname: String,
}

/// The chat's web server. Cheap to clone; clones share the server.
#[derive(Clone)]
pub struct ChatServer(Arc<Inner>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The IPv4 addresses of this PC's network adapters, apart from the loopback one.
pub fn lan_addresses() -> Vec<String> {
    if_addrs::get_if_addrs()
        .map(|list| list.into_iter().filter(|a| !a.is_loopback() && a.ip().is_ipv4()).map(|a| a.ip().to_string()).collect())
        .unwrap_or_default()
}

impl ChatServer {
    pub fn new(hub: Arc<Mutex<Hub>>) -> Self {
        let hostname = gethostname::gethostname().to_string_lossy().to_lowercase();
        Self(Arc::new(Inner { hub, conns: Mutex::new(HashMap::new()), run: Mutex::new(None), tunnel_host: Mutex::new(None), hostname }))
    }

    pub fn running(&self) -> bool {
        lock(&self.0.run).is_some()
    }

    /// The port the server listens on, or 0.
    pub fn port(&self) -> u16 {
        lock(&self.0.run).as_ref().map_or(0, |run| run.port)
    }

    pub fn status(&self) -> Status {
        let (port, lan) = match lock(&self.0.run).as_ref() {
            Some(run) => (run.port, run.lan),
            None => return Status::default(),
        };
        let mut urls = vec![format!("http://localhost:{port}")];
        if lan {
            urls.extend(lan_addresses().into_iter().map(|ip| format!("http://{ip}:{port}")));
        }
        Status { running: true, port, lan, urls, connected: lock(&self.0.conns).len() }
    }

    /// Allows the internet link's address (or no link, with `None`).
    pub fn set_tunnel(&self, url: Option<&str>) {
        let host = url.and_then(|url| {
            let rest = url.split_once("://")?.1;
            let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
            let host = host.split(':').next()?.to_lowercase();
            (!host.is_empty()).then_some(host)
        });
        *lock(&self.0.tunnel_host) = host;
    }

    /// Starts listening on `port`: on every network adapter with `lan`, otherwise on this PC only. Port 0 picks a free
    /// one (for tests).
    pub fn start(&self, port: u16, lan: bool) -> Result<Status, String> {
        let mut run = lock(&self.0.run);
        if run.is_some() {
            return Err("The server is already running.".to_owned());
        }
        let ip: IpAddr = if lan { [0, 0, 0, 0].into() } else { [127, 0, 0, 1].into() };
        let listener = bind(SocketAddr::new(ip, port)).map_err(|err| match err.kind() {
            std::io::ErrorKind::AddrInUse => format!("Port {port} is already in use. Pick another one."),
            std::io::ErrorKind::PermissionDenied => format!("Windows would not let the app use port {port}. Pick another one."),
            _ => format!("Could not start: {err}"),
        })?;
        let weak = Arc::downgrade(&self.0);
        let http = http::Server::start(listener, MAX_BODY, move |req| match weak.upgrade() {
            Some(inner) => ChatServer(inner).handle(req),
            None => Response { status: 503, headers: Vec::new(), body: Vec::new(), close: true },
        })
        .map_err(|err| format!("Could not start: {err}"))?;
        let port = http.port();
        let stop = Arc::new(AtomicBool::new(false));
        let reaper = {
            let (stop, inner) = (stop.clone(), Arc::downgrade(&self.0));
            std::thread::spawn(move || {
                let mut last = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));
                    if last.elapsed() >= REAP_EVERY {
                        last = Instant::now();
                        let Some(inner) = inner.upgrade() else { return };
                        ChatServer(inner).reap();
                    }
                }
            })
        };
        *run = Some(Running { http, reaper, stop, port, lan });
        drop(run);
        Ok(self.status())
    }

    /// Stops the server, ends every open event stream and closes every connection.
    pub fn stop(&self) {
        let Some(mut run) = lock(&self.0.run).take() else { return };
        run.stop.store(true, Ordering::Relaxed);
        let sids: Vec<String> = lock(&self.0.conns).keys().cloned().collect();
        for sid in sids {
            self.drop_conn(&sid);
        }
        *lock(&self.0.tunnel_host) = None;
        run.http.stop();
        let _ = run.reaper.join();
    }

    fn drop_conn(&self, sid: &str) {
        let Some(conn) = lock(&self.0.conns).remove(sid) else { return };
        if let Some(sub) = lock(&conn.sub).take() {
            lock(&self.0.hub).unsubscribe(sub);
        }
        conn.state().ended = true;
        conn.wake.notify_all();
    }

    /// Ends event streams nobody has polled for a while (the browser tab was closed).
    fn reap(&self) {
        let idle: Vec<String> = lock(&self.0.conns)
            .iter()
            .filter(|(_, conn)| {
                let state = conn.state();
                state.waiting == 0 && state.seen.is_none_or(|seen| seen.elapsed() > IDLE_TIME)
            })
            .map(|(sid, _)| sid.clone())
            .collect();
        for sid in idle {
            self.drop_conn(&sid);
        }
    }

    // -----------------------------------------------------------------------------------------------------------------
    // Requests

    fn handle(&self, req: &Request) -> Response {
        let (status, body, content_type) = match self.route(req) {
            Ok(reply) => reply,
            Err(err) => (err.code, json!({ "error": err.message }).to_string().into_bytes(), JSON_TYPE),
        };
        let headers =
            HEADERS.iter().map(|(name, value)| (*name, if *name == "Content-Type" { content_type } else { value }.to_owned())).collect();
        // The rest of a body that was too long is never read, so that connection cannot carry another request.
        Response { status, headers, body, close: status == 413 }
    }

    fn route(&self, req: &Request) -> Result<(u16, Vec<u8>, &'static str), ChatError> {
        let ok = |value: Value| Ok((200, value.to_string().into_bytes(), JSON_TYPE));
        let text = |code: u16, body: &str| Ok((code, body.as_bytes().to_vec(), TEXT_TYPE));
        if !self.allowed(req) {
            return text(403, "Forbidden");
        }
        let (path, query) = split_url(&req.url);
        let get = req.method == "GET";
        if get && let Some((bytes, content_type)) = static_file(path) {
            return Ok((200, bytes.to_vec(), content_type));
        }
        if !path.starts_with("/api/") {
            return text(404, "Not found");
        }
        let hub = &self.0.hub;
        if get {
            match path {
                "/api/info" => return ok(json!(lock(hub).info())),
                "/api/poll" => {
                    let user = self.user(req)?;
                    let sid = query_get(query, "sid").unwrap_or_default();
                    let ack = query_get(query, "ack").and_then(|v| js_number_text(&v)).unwrap_or(0.0);
                    return self.poll(&user, &sid, ack);
                }
                "/api/snapshot" => {
                    let user = self.user(req)?;
                    return ok(json!(lock(hub).snapshot(&user.id)?));
                }
                "/api/history" => {
                    // The sign-in check: history is for people who joined.
                    self.user(req)?;
                    // When `before` is not a whole number, every message counts as older.
                    let before = query_get(query, "before").and_then(|v| js_number_text(&v)).filter(|n| n.fract() == 0.0).map(|n| n as i64);
                    let ch = query_get(query, "ch").unwrap_or_else(|| "null".to_owned());
                    return ok(json!(lock(hub).history(&ch, before, None)?));
                }
                _ => {}
            }
        }
        if req.method != "POST" {
            return Err(ChatError::with_code("Method not allowed.", 405));
        }
        let body = read_body(req)?;
        if path == "/api/join" {
            let who = self.who(req);
            return ok(json!(lock(hub).join(&join_request(&body), &who)?));
        }
        let user = self.user(req)?;
        let ch = || js_string_or_undefined(body.get("ch"));
        match path {
            "/api/connect" => ok(json!({ "sid": self.connect(&user)? })),
            "/api/send" => ok(json!({ "id": lock(hub).send(&user.id, &ch(), &js_string(body.get("text")))? })),
            "/api/typing" => {
                lock(hub).typing(&user.id, &ch())?;
                ok(json!({}))
            }
            "/api/delete" => {
                let id = body.get("id").and_then(js_number_value).filter(|n| n.fract() == 0.0).map(|n| n as i64);
                lock(hub).remove(&user.id, &ch(), id)?;
                ok(json!({}))
            }
            _ => Err(ChatError::with_code("Unknown request.", 404)),
        }
    }

    /// Only requests addressed to this PC (by name, IP address or the internet link) get in. Pages on other sites
    /// cannot call the API from a visitor's browser, because their Origin does not match.
    fn allowed(&self, req: &Request) -> bool {
        let host = req.header("Host").unwrap_or_default();
        let name = strip_port(host).trim_start_matches('[').trim_end_matches(']').to_lowercase();
        let tunnel = lock(&self.0.tunnel_host).as_deref().is_some_and(|t| t == name);
        let me = &self.0.hostname;
        let ok = tunnel || name == "localhost" || name.parse::<IpAddr>().is_ok() || name == *me || name == format!("{me}.local");
        if !ok {
            return false;
        }
        match req.header("Origin") {
            None => true,
            Some(origin) => origin == format!("http://{host}") || (tunnel && origin == format!("https://{host}")),
        }
    }

    /// Who is asking, for counting wrong passwords. Through the internet link everything comes from cloudflared on this
    /// PC, which passes the visitor's address along.
    fn who(&self, req: &Request) -> String {
        let ip = req.remote.ip();
        if lock(&self.0.tunnel_host).is_some() && ip.is_loopback() {
            let forwarded = req.header("CF-Connecting-IP").unwrap_or_default();
            if let Ok(ip) = forwarded.trim().parse::<IpAddr>() {
                return ip.to_string();
            }
        }
        ip.to_string()
    }

    fn user(&self, req: &Request) -> ChatResult<Me> {
        let auth = req.header("Authorization").unwrap_or_default();
        let token = auth
            .strip_prefix("Bearer ")
            .filter(|t| (16..=128).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        token.and_then(|t| lock(&self.0.hub).auth(t)).ok_or_else(|| ChatError::with_code("Not signed in.", 401))
    }

    fn connect(&self, user: &Me) -> ChatResult<String> {
        let sid = random_hex(16).map_err(|_| ChatError::with_code("Something went wrong.", 500))?;
        let conn = Arc::new(Conn { uid: user.id.clone(), sub: Mutex::new(None), state: Mutex::default(), wake: Condvar::new() });
        conn.state().seen = Some(Instant::now());
        {
            let mut conns = lock(&self.0.conns);
            let mine = conns.values().filter(|c| c.uid == user.id).count();
            if conns.len() >= MAX_CONNS || mine >= MAX_PER_USER {
                return Err(ChatError::with_code("Too many open connections.", 429));
            }
            conns.insert(sid.clone(), conn.clone());
        }
        let weak: Weak<Conn> = Arc::downgrade(&conn);
        let sub = lock(&self.0.hub).subscribe(&user.id, move |event| {
            let Some(conn) = weak.upgrade() else { return };
            let mut state = conn.state();
            if state.queue.len() >= QUEUE_MAX {
                state.queue.clear();
                state.over = true;
                return;
            }
            state.n += 1;
            let n = state.n;
            state.queue.push((n, event.clone()));
            drop(state);
            conn.wake.notify_all();
        });
        *lock(&conn.sub) = Some(sub);
        // The stream may have been dropped (the server stopped) while subscribing.
        if !lock(&self.0.conns).contains_key(&sid)
            && let Some(sub) = lock(&conn.sub).take()
        {
            lock(&self.0.hub).unsubscribe(sub);
        }
        Ok(sid)
    }

    fn poll(&self, user: &Me, sid: &str, ack: f64) -> Result<(u16, Vec<u8>, &'static str), ChatError> {
        let conn = lock(&self.0.conns).get(sid).filter(|c| c.uid == user.id).cloned();
        let Some(conn) = conn else { return Err(ChatError::with_code("Session ended.", 410)) };
        let mut state = conn.state();
        state.queue.retain(|(n, _)| *n as f64 > ack);
        state.seen = Some(Instant::now());
        if state.waiting > 0 {
            // A newer poll: the waiting one goes home with what there is.
            state.nudge += 1;
            conn.wake.notify_all();
        }
        if state.queue.is_empty() && !state.over {
            let nudge = state.nudge;
            let deadline = Instant::now() + POLL_TIME;
            state.waiting += 1;
            loop {
                if state.ended || state.nudge != nudge || !state.queue.is_empty() || state.over {
                    break;
                }
                let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else { break };
                state = conn.wake.wait_timeout(state, left).unwrap_or_else(|poisoned| poisoned.into_inner()).0;
            }
            state.waiting -= 1;
            state.seen = Some(Instant::now());
            if state.ended && state.queue.is_empty() {
                return Err(ChatError::with_code("Session ended.", 410));
            }
        }
        let events: Vec<&Event> = state.queue.iter().map(|(_, ev)| ev).collect();
        let kicked = events.iter().any(|ev| matches!(ev, Event::Kicked));
        let mut body = json!({ "events": events, "n": state.n });
        if state.over {
            body["resync"] = Value::Bool(true);
            state.over = false;
        }
        drop(state);
        if kicked {
            let sids: Vec<String> = lock(&self.0.conns).iter().filter(|(_, c)| Arc::ptr_eq(c, &conn)).map(|(s, _)| s.clone()).collect();
            for sid in sids {
                self.drop_conn(&sid);
            }
        }
        Ok((200, body.to_string().into_bytes(), JSON_TYPE))
    }
}

/// Binds the listening socket. Right after the server stops, the old socket can take a moment to close.
fn bind(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let mut tries = 0;
    loop {
        match TcpListener::bind(addr) {
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse && addr.port() != 0 && tries < 6 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

/// `host.replace(/:\d+$/, '')`.
fn strip_port(host: &str) -> &str {
    match host.rfind(':') {
        Some(i) if i + 1 < host.len() && host[i + 1..].bytes().all(|b| b.is_ascii_digit()) => &host[..i],
        _ => host,
    }
}

fn split_url(url: &str) -> (&str, &str) {
    let url = url.split('#').next().unwrap_or_default();
    match url.split_once('?') {
        Some((path, query)) => (path, query),
        None => (url, ""),
    }
}

/// The first value of `key` in a query string, decoded.
fn query_get(query: &str, key: &str) -> Option<String> {
    query.split('&').filter(|part| !part.is_empty()).find_map(|part| {
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        (decode(k) == key).then(|| decode(v))
    })
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => match (digit(bytes[i + 1]), digit(bytes[i + 2])) {
                (Some(high), Some(low)) => {
                    out.push(high * 16 + low);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `Number(text)`: a decimal number with spaces around it; an empty text is 0.
fn js_number_text(text: &str) -> Option<f64> {
    let t = text.trim();
    if t.is_empty() {
        return Some(0.0);
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|n| n as f64);
    }
    if t.chars().any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E') && t != "Infinity" && t != "-Infinity" && t != "+Infinity" {
        return None;
    }
    match t {
        "Infinity" | "+Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        _ => t.parse::<f64>().ok(),
    }
}

/// `Number(value)` for a JSON value.
fn js_number_value(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => js_number_text(s),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Null => Some(0.0),
        _ => None,
    }
}

/// `String(value)`, where a missing value is "undefined".
fn js_string_or_undefined(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        other => js_string(other),
    }
}

fn read_body(req: &Request) -> ChatResult<Map<String, Value>> {
    let content_type = req.header("Content-Type").unwrap_or_default().to_ascii_lowercase();
    let json_type = content_type
        .strip_prefix("application/json")
        .is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_'));
    if !json_type {
        return Err(ChatError::with_code("Expected JSON.", 415));
    }
    let bytes = req.body.as_slice();
    if bytes.len() > MAX_BODY {
        return Err(ChatError::with_code("Request too large.", 413));
    }
    if bytes.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Ok(Map::new()),
        Err(_) => Err(ChatError::new("That was not valid JSON.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_decoded() {
        assert_eq!(query_get("ch=general&before=12", "before").as_deref(), Some("12"));
        assert_eq!(query_get("ch=dev%2Dtalk", "ch").as_deref(), Some("dev-talk"));
        assert_eq!(query_get("a=b+c", "a").as_deref(), Some("b c"));
        assert_eq!(query_get("a=%zz", "a").as_deref(), Some("%zz"));
        assert_eq!(query_get("a=%4", "a").as_deref(), Some("%4"));
        assert_eq!(query_get("a=1", "b"), None);
    }

    #[test]
    fn numbers_read_like_javascript() {
        assert_eq!(js_number_text(""), Some(0.0));
        assert_eq!(js_number_text(" 5 "), Some(5.0));
        assert_eq!(js_number_text("0x10"), Some(16.0));
        assert_eq!(js_number_text("abc"), None);
        assert_eq!(js_number_text("1e3"), Some(1000.0));
    }

    #[test]
    fn ports_are_stripped_from_host_headers() {
        assert_eq!(strip_port("localhost:7878"), "localhost");
        assert_eq!(strip_port("[::1]:7878"), "[::1]");
        assert_eq!(strip_port("example"), "example");
    }
}
