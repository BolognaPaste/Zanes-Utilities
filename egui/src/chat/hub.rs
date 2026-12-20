//! The chat server's state and rules: channels, messages, the people who joined, and the join password.
//!
//! Ported from the Electron app's chat-core.js. The state file (`chat/state.json`) has the same format, byte for byte,
//! so the same data reads the same way in both apps. It is saved through data protection, a moment after each change.
//!
//! Everything that changes the state also tells the subscribers (the host's window and the people connected to the
//! server) through an [`Event`].

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::history::now_ms;
use crate::protect::Protection;
use crate::store::{hex, random_bytes, random_hex};

pub const NAME_MAX: usize = 24;
pub const TEXT_MAX: usize = 2000;
pub const CHANNEL_MAX: usize = 32;
pub const TOPIC_MAX: usize = 120;
pub const SERVER_NAME_MAX: usize = 40;
/// Messages kept per channel.
pub const HISTORY: usize = 500;
/// Messages sent per history request.
pub const PAGE: usize = 100;
pub const CHANNELS: usize = 30;
pub const USERS: usize = 200;
/// Someone other than the host can send this many messages per `BURST_TIME`.
pub const BURST: usize = 6;
pub const BURST_TIME: Duration = Duration::from_secs(6);
pub const PASSWORD_MIN: usize = 4;
pub const PASSWORD_MAX: usize = 128;
/// Wrong join passwords allowed per address per `FAIL_TIME`, and from everyone per `ALL_FAIL_TIME`.
pub const FAIL_MAX: usize = 8;
pub const FAIL_TIME: Duration = Duration::from_secs(60);
pub const ALL_FAIL_MAX: usize = 40;
pub const ALL_FAIL_TIME: Duration = Duration::from_secs(600);
/// How long after a change the state is saved.
pub const SAVE_DELAY: Duration = Duration::from_millis(600);

pub const COLORS: [&str; 8] = ["#b57bff", "#5ec8ff", "#ff8a80", "#f0b45a", "#6ee7a0", "#ff7ad9", "#9aa5ff", "#e8d36a"];
/// The host's user id.
pub const HOST: &str = "host";

/// A refused request: the message for the person, and the HTTP status the server answers with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatError {
    pub message: String,
    pub code: u16,
}

impl ChatError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::with_code(message, 400)
    }

    pub fn with_code(message: impl Into<String>, code: u16) -> Self {
        Self { message: message.into(), code }
    }
}

impl fmt::Display for ChatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ChatError {}

pub type ChatResult<T> = Result<T, ChatError>;

// ---------------------------------------------------------------------------------------------------------------------
// What the hub hands out. The field names are the ones the web client and the Electron app expect.

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub topic: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub ch: String,
    pub ts: i64,
    pub uid: String,
    pub name: String,
    pub color: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub color: String,
    pub host: bool,
    pub online: bool,
}

/// Who is asking: the host or one of the people who joined.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    pub id: String,
    pub name: String,
    pub color: String,
    pub host: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerName {
    pub name: String,
}

/// Everything a window needs to draw the chat, apart from the messages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub server: ServerName,
    pub me: Me,
    pub channels: Vec<Channel>,
    pub members: Vec<Member>,
}

/// What `/api/info` tells anyone who asks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub id: String,
    pub name: String,
    #[serde(rename = "passwordRequired")]
    pub password_required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Joined {
    pub token: String,
    pub me: Me,
}

/// Part of a channel's messages, oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPage {
    pub messages: Vec<Message>,
    pub more: bool,
}

/// Something that changed. Sent to the host's window and to everyone connected to the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Event {
    Message {
        msg: Message,
    },
    Delete {
        ch: String,
        id: i64,
    },
    Channels {
        channels: Vec<Channel>,
    },
    Members {
        members: Vec<Member>,
    },
    Typing {
        ch: String,
        uid: String,
        name: String,
    },
    Server {
        name: String,
    },
    /// Only for the person who was removed.
    Kicked,
    /// Made by the app when it is connected to someone else's server: the connection dropped or came back.
    Status {
        online: bool,
    },
    /// Made by the app: events were missed, so the window should load everything again.
    Resync,
    /// Made by the app: the connection to someone else's server ended for good.
    Ended {
        notice: String,
    },
    /// An event a newer server sends that this app does not know.
    #[serde(other)]
    Other,
}

/// A join request, as the server reads it from the request body.
#[derive(Clone, Debug, Default)]
pub struct JoinRequest {
    pub token: Option<String>,
    pub password: Option<String>,
    pub recover: Option<String>,
    pub name: String,
}

// ---------------------------------------------------------------------------------------------------------------------
// Text rules, the same as the original's regular expressions.

/// Control characters, zero-width characters and direction overrides, which are dropped from names and messages.
fn is_bad(c: char) -> bool {
    matches!(c as u32, 0..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0x7F | 0x200B..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFEFF)
}

/// What JavaScript's `\s` and `trim()` count as white space.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// The length as JavaScript counts it (UTF-16 units), which is what the limits are measured in.
pub fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The start of `text`, at most `max` UTF-16 units long. (Where JavaScript would cut a character made of two units
/// in half, this stops before it.)
fn cut(text: &str, max: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for c in text.chars() {
        used += c.len_utf16();
        if used > max {
            break;
        }
        out.push(c);
    }
    out
}

/// A name or topic: one line, no hidden characters, runs of spaces made one, trimmed and cut to `max`.
pub fn clean_name(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars().filter(|&c| !is_bad(c)) {
        if is_js_space(c) {
            space = true;
        } else {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(c);
        }
    }
    cut(&out, max)
}

/// A message: no hidden characters, at most two empty lines in a row, trimmed.
pub fn clean_text(text: &str) -> String {
    let unified = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(unified.len());
    let mut newlines = 0;
    for c in unified.chars().filter(|&c| !is_bad(c)) {
        if c == '\n' {
            newlines += 1;
            if newlines > 3 {
                continue;
            }
        } else {
            newlines = 0;
        }
        out.push(c);
    }
    out.trim_matches(is_js_space).to_owned()
}

/// A channel name: lower case letters, digits and single dashes.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in text.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c);
        } else {
            dash = true;
        }
    }
    out.truncate(CHANNEL_MAX);
    out
}

fn sha(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

fn rid() -> String {
    random_hex(4).unwrap_or_else(|_| format!("{:08x}", now_ms() as u32))
}

fn pick_color() -> &'static str {
    let mut byte = [0u8; 1];
    let _ = random_bytes(&mut byte);
    // 256 is a multiple of 8, so every colour is equally likely.
    COLORS[usize::from(byte[0]) % COLORS.len()]
}

fn is_hex(text: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

/// The join password, stored as an scrypt hash.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PasswordHash {
    salt: String,
    hash: String,
}

fn scrypt_hex(password: &str, salt: &str) -> Option<String> {
    let params = scrypt::Params::new(14, 8, 1, 32).ok()?;
    let mut out = [0u8; 32];
    scrypt::scrypt(password.as_bytes(), &unhex(salt)?, &params, &mut out).ok()?;
    Some(hex(&out))
}

fn hash_password(password: &str) -> ChatResult<PasswordHash> {
    let salt = random_hex(16).map_err(|_| ChatError::with_code("Something went wrong.", 500))?;
    let hash = scrypt_hex(password, &salt).ok_or_else(|| ChatError::with_code("Something went wrong.", 500))?;
    Ok(PasswordHash { salt, hash })
}

fn check_password(password: &str, stored: &PasswordHash) -> bool {
    let Some(hash) = scrypt_hex(password, &stored.salt) else { return false };
    match (unhex(&hash), unhex(&stored.hash)) {
        (Some(a), Some(b)) => a.len() == b.len() && bool::from(a.ct_eq(&b)),
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The saved state.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Net {
    pub port: u16,
    pub lan: bool,
    pub tunnel: bool,
}

#[derive(Clone, Debug)]
struct User {
    id: String,
    name: String,
    color: String,
    /// Hash of the person's current sign-in token.
    th: String,
    seen: i64,
    /// Hash of the recovery code their app sends, so they keep the same identity after a new join.
    rh: Option<String>,
}

#[derive(Clone, Debug)]
struct State {
    id: String,
    name: String,
    seq: i64,
    host_name: String,
    host_color: String,
    net: Net,
    pw: Option<PasswordHash>,
    channels: Vec<Channel>,
    /// Per channel id, in the order the channels got their first message (the order JavaScript keeps them in).
    messages: Vec<(String, Vec<Message>)>,
    users: Vec<User>,
}

impl State {
    fn fresh() -> Self {
        Self {
            id: random_hex(8).unwrap_or_else(|_| format!("{:016x}", now_ms())),
            name: "My Server".to_owned(),
            seq: 0,
            host_name: "Host".to_owned(),
            host_color: COLORS[0].to_owned(),
            net: Net { port: 7878, lan: false, tunnel: false },
            pw: None,
            channels: vec![
                Channel { id: "general".to_owned(), name: "general".to_owned(), topic: "Say hello".to_owned() },
                Channel { id: "off-topic".to_owned(), name: "off-topic".to_owned(), topic: String::new() },
            ],
            messages: Vec::new(),
            users: Vec::new(),
        }
    }

    /// Reads a saved state, keeping only what passes the same checks as the original.
    fn from_json(b: &Value) -> Self {
        let mut d = Self::fresh();
        let Some(b) = b.as_object() else { return d };
        if let Some(id) = b.get("id").and_then(Value::as_str).filter(|id| is_hex(id, 16, 16)) {
            d.id = id.to_owned();
        }
        if let Some(name) = b.get("name").and_then(Value::as_str) {
            let name = clean_name(name, SERVER_NAME_MAX);
            if !name.is_empty() {
                d.name = name;
            }
        }
        if let Some(seq) = b.get("seq").and_then(js_integer).filter(|seq| *seq >= 0) {
            d.seq = seq;
        }
        if let Some(host) = b.get("host").and_then(Value::as_object) {
            let name = clean_name(&js_string(host.get("name")), NAME_MAX);
            if !name.is_empty() {
                d.host_name = name;
            }
            if let Some(color) = host.get("color").and_then(Value::as_str).filter(|c| COLORS.contains(c)) {
                d.host_color = color.to_owned();
            }
        }
        if let Some(net) = b.get("net").filter(|net| truthy(Some(net)))
            && let Some(port) = net.get("port").and_then(js_integer).filter(|port| (1024..=65535).contains(port))
        {
            d.net = Net { port: port as u16, lan: truthy(net.get("lan")), tunnel: truthy(net.get("tunnel")) };
        }
        if let Some(pw) = b.get("pw").and_then(Value::as_object) {
            let salt = pw.get("salt").and_then(Value::as_str).filter(|s| is_hex(s, 32, 128));
            let hash = pw.get("hash").and_then(Value::as_str).filter(|s| is_hex(s, 32, 128));
            if let (Some(salt), Some(hash)) = (salt, hash) {
                d.pw = Some(PasswordHash { salt: salt.to_owned(), hash: hash.to_owned() });
            }
        }
        if let Some(list) = b.get("channels").and_then(Value::as_array) {
            let mut channels: Vec<Channel> = Vec::new();
            for c in list {
                if channels.len() >= CHANNELS {
                    break;
                }
                let Some(id) = c.get("id").and_then(Value::as_str) else { continue };
                let id_ok =
                    (1..=CHANNEL_MAX).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if !id_ok || channels.iter().any(|ch| ch.id == id) {
                    continue;
                }
                let name = slug(&js_string(c.get("name")));
                channels.push(Channel {
                    id: id.to_owned(),
                    name: if name.is_empty() { id.to_owned() } else { name },
                    topic: clean_name(&js_string(c.get("topic")), TOPIC_MAX),
                });
            }
            if !channels.is_empty() {
                d.channels = channels;
            }
        }
        if let Some(users) = b.get("users").and_then(Value::as_object) {
            for (id, u) in users {
                let th = u.get("th").and_then(Value::as_str).filter(|th| is_hex(th, 32, 128));
                let (true, Some(th)) = (is_hex(id, 8, 8), th) else { continue };
                let name = clean_name(&js_string(u.get("name")), NAME_MAX);
                if name.is_empty() {
                    continue;
                }
                let color = u.get("color").and_then(Value::as_str).filter(|c| COLORS.contains(c)).unwrap_or(COLORS[1]);
                let rh = u.get("rh").and_then(Value::as_str).filter(|rh| is_hex(rh, 32, 128)).map(str::to_owned);
                let user = User { id: id.clone(), name, color: color.to_owned(), th: th.to_owned(), seen: js_number(u.get("seen")), rh };
                // A key that appears twice keeps its first place and its last value, as in JavaScript.
                match d.users.iter_mut().find(|old| old.id == *id) {
                    Some(old) => *old = user,
                    None => d.users.push(user),
                }
            }
        }
        if let Some(saved) = b.get("messages").and_then(Value::as_object) {
            for c in &d.channels {
                let list = saved.get(&c.id).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
                let valid: Vec<&Value> = list
                    .iter()
                    .filter(|m| {
                        m.get("id").and_then(js_integer).is_some()
                            && m.get("text").is_some_and(Value::is_string)
                            && m.get("uid").is_some_and(Value::is_string)
                    })
                    .collect();
                let keep = &valid[valid.len().saturating_sub(HISTORY)..];
                let messages: Vec<Message> = keep
                    .iter()
                    .map(|m| {
                        let name = clean_name(&js_string(m.get("name")), NAME_MAX);
                        Message {
                            id: m.get("id").and_then(js_integer).unwrap_or_default(),
                            ch: c.id.clone(),
                            ts: js_number(m.get("ts")),
                            uid: m.get("uid").and_then(Value::as_str).unwrap_or_default().to_owned(),
                            name: if name.is_empty() { "?".to_owned() } else { name },
                            color: m.get("color").and_then(Value::as_str).filter(|c| COLORS.contains(c)).unwrap_or(COLORS[1]).to_owned(),
                            text: cut(m.get("text").and_then(Value::as_str).unwrap_or_default(), TEXT_MAX),
                        }
                    })
                    .collect();
                for m in &messages {
                    d.seq = d.seq.max(m.id);
                }
                d.messages.push((c.id.clone(), messages));
            }
        }
        d
    }

    /// The state as JSON, written exactly as JavaScript's `JSON.stringify` writes it.
    fn to_json(&self) -> String {
        let mut out = String::with_capacity(4096);
        out.push_str("{\"v\":1,\"id\":");
        push_str(&mut out, &self.id);
        out.push_str(",\"name\":");
        push_str(&mut out, &self.name);
        out.push_str(&format!(",\"seq\":{},\"host\":{{\"name\":", self.seq));
        push_str(&mut out, &self.host_name);
        out.push_str(",\"color\":");
        push_str(&mut out, &self.host_color);
        out.push_str(&format!("}},\"net\":{{\"port\":{},\"lan\":{},\"tunnel\":{}}},\"pw\":", self.net.port, self.net.lan, self.net.tunnel));
        match &self.pw {
            Some(pw) => {
                out.push_str("{\"salt\":");
                push_str(&mut out, &pw.salt);
                out.push_str(",\"hash\":");
                push_str(&mut out, &pw.hash);
                out.push('}');
            }
            None => out.push_str("null"),
        }
        out.push_str(",\"channels\":[");
        for (i, c) in self.channels.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"id\":");
            push_str(&mut out, &c.id);
            out.push_str(",\"name\":");
            push_str(&mut out, &c.name);
            out.push_str(",\"topic\":");
            push_str(&mut out, &c.topic);
            out.push('}');
        }
        out.push_str("],\"messages\":{");
        for (i, (key, list)) in js_key_order(&self.messages, |(key, _)| key).into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_str(&mut out, key);
            out.push_str(":[");
            for (j, m) in list.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str(&format!("{{\"id\":{},\"ch\":", m.id));
                push_str(&mut out, &m.ch);
                out.push_str(&format!(",\"ts\":{},\"uid\":", m.ts));
                push_str(&mut out, &m.uid);
                out.push_str(",\"name\":");
                push_str(&mut out, &m.name);
                out.push_str(",\"color\":");
                push_str(&mut out, &m.color);
                out.push_str(",\"text\":");
                push_str(&mut out, &m.text);
                out.push('}');
            }
            out.push(']');
        }
        out.push_str("},\"users\":{");
        for (i, u) in js_key_order(&self.users, |u| &u.id).into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_str(&mut out, &u.id);
            out.push_str(":{\"id\":");
            push_str(&mut out, &u.id);
            out.push_str(",\"name\":");
            push_str(&mut out, &u.name);
            out.push_str(",\"color\":");
            push_str(&mut out, &u.color);
            out.push_str(",\"th\":");
            push_str(&mut out, &u.th);
            out.push_str(&format!(",\"seen\":{}", u.seen));
            if let Some(rh) = &u.rh {
                out.push_str(",\"rh\":");
                push_str(&mut out, rh);
            }
            out.push('}');
        }
        out.push_str("}}");
        out
    }

    fn messages(&self, ch: &str) -> &[Message] {
        self.messages.iter().find(|(id, _)| id == ch).map(|(_, list)| list.as_slice()).unwrap_or_default()
    }

    fn messages_mut(&mut self, ch: &str) -> &mut Vec<Message> {
        let index = match self.messages.iter().position(|(id, _)| id == ch) {
            Some(index) => index,
            None => {
                self.messages.push((ch.to_owned(), Vec::new()));
                self.messages.len() - 1
            }
        };
        &mut self.messages[index].1
    }
}

/// A JSON string, escaped as `JSON.stringify` escapes it.
fn push_str(out: &mut String, text: &str) {
    out.push_str(&serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned()));
}

/// The order JavaScript keeps an object's keys in: keys that look like array indexes first, by value, then the
/// others in the order they were added.
fn js_key_order<'a, T>(items: &'a [T], key: impl Fn(&'a T) -> &'a String) -> Vec<&'a T> {
    let index = |k: &str| -> Option<u32> {
        let n: u32 = k.parse().ok()?;
        (n != u32::MAX && n.to_string() == k).then_some(n)
    };
    let mut numeric: Vec<(u32, &T)> = items.iter().filter_map(|item| index(key(item)).map(|n| (n, item))).collect();
    numeric.sort_by_key(|(n, _)| *n);
    let rest = items.iter().filter(|item| index(key(item)).is_none());
    numeric.into_iter().map(|(_, item)| item).chain(rest).collect()
}

/// `Number.isInteger(v) ? v : None`.
fn js_integer(v: &Value) -> Option<i64> {
    let n = v.as_f64()?;
    (n.fract() == 0.0 && n.abs() < 9.0e15).then_some(n as i64)
}

/// `Number(v) || 0`, for times. Fractions of a millisecond are dropped.
fn js_number(v: Option<&Value>) -> i64 {
    let n = match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    };
    if n.is_finite() && n.abs() < 9.0e15 { n as i64 } else { 0 }
}

/// JavaScript's idea of true.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        _ => true,
    }
}

/// `v == null ? '' : String(v)`.
pub fn js_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        Some(Value::Array(items)) => items.iter().map(|item| js_string(Some(item))).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The hub.

/// A subscription, so it can be cancelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SubId(u64);

type Listener = Box<dyn Fn(&Event) + Send>;

struct Sub {
    id: SubId,
    uid: String,
    listener: Listener,
}

#[derive(Default)]
struct Rate {
    sent: Vec<Instant>,
    typed: Option<Instant>,
}

pub struct Hub {
    file: PathBuf,
    protection: Protection,
    d: State,
    subs: Vec<Sub>,
    next_sub: u64,
    /// Token hash to user id.
    hashes: HashMap<String, String>,
    rate: HashMap<String, Rate>,
    fails: HashMap<String, Vec<Instant>>,
    all_fails: Vec<Instant>,
    /// When the state changed without being saved yet.
    dirty: Option<Instant>,
}

impl Hub {
    /// Opens the saved state in `file`, or starts a new one.
    pub fn open(file: impl Into<PathBuf>, protection: Protection) -> Self {
        let file = file.into();
        let d = protection
            .read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .map(|value| State::from_json(&value))
            .unwrap_or_else(State::fresh);
        let hashes = d.users.iter().map(|u| (u.th.clone(), u.id.clone())).collect();
        Self {
            file,
            protection,
            d,
            subs: Vec::new(),
            next_sub: 1,
            hashes,
            rate: HashMap::new(),
            fails: HashMap::new(),
            all_fails: Vec::new(),
            dirty: None,
        }
    }

    fn save(&mut self) {
        self.dirty.get_or_insert_with(Instant::now);
    }

    /// Writes the state now, if anything changed.
    pub fn flush(&mut self) {
        if self.dirty.take().is_some() {
            let _ = self.protection.write(&self.file, self.d.to_json().as_bytes());
        }
    }

    /// Writes the state once a change is `SAVE_DELAY` old.
    pub fn flush_due(&mut self) {
        if self.dirty.is_some_and(|at| at.elapsed() >= SAVE_DELAY) {
            self.flush();
        }
    }

    /// The state as it would be saved.
    pub fn to_json(&self) -> String {
        self.d.to_json()
    }

    /// Calls `listener` with every event meant for `uid`. The first subscription of someone who joined tells everyone
    /// they are online.
    pub fn subscribe(&mut self, uid: &str, listener: impl Fn(&Event) + Send + 'static) -> SubId {
        let first = self.connections(uid) == 0;
        let id = SubId(self.next_sub);
        self.next_sub += 1;
        self.subs.push(Sub { id, uid: uid.to_owned(), listener: Box::new(listener) });
        if first && uid != HOST {
            self.emit_members();
        }
        id
    }

    pub fn unsubscribe(&mut self, id: SubId) {
        let Some(index) = self.subs.iter().position(|sub| sub.id == id) else { return };
        let sub = self.subs.remove(index);
        if sub.uid != HOST && self.connections(&sub.uid) == 0 {
            self.emit_members();
        }
    }

    /// How many subscriptions `uid` has (one per open window or tab).
    pub fn connections(&self, uid: &str) -> usize {
        self.subs.iter().filter(|sub| sub.uid == uid).count()
    }

    fn emit(&self, event: &Event, only: Option<&str>) {
        for sub in &self.subs {
            if only.is_none_or(|uid| uid == sub.uid) {
                (sub.listener)(event);
            }
        }
    }

    fn emit_members(&self) {
        self.emit(&Event::Members { members: self.members() }, None);
    }

    pub fn members(&self) -> Vec<Member> {
        let mut list = vec![Member {
            id: HOST.to_owned(),
            name: self.d.host_name.clone(),
            color: self.d.host_color.clone(),
            host: true,
            online: true,
        }];
        for u in &self.d.users {
            list.push(Member {
                id: u.id.clone(),
                name: u.name.clone(),
                color: u.color.clone(),
                host: false,
                online: self.connections(&u.id) > 0,
            });
        }
        list.sort_by(|a, b| {
            b.host
                .cmp(&a.host)
                .then(b.online.cmp(&a.online))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        list
    }

    fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        let n = name.to_lowercase();
        if except != Some(HOST) && self.d.host_name.to_lowercase() == n {
            return true;
        }
        self.d.users.iter().any(|u| Some(u.id.as_str()) != except && u.name.to_lowercase() == n)
    }

    pub fn info(&self) -> Info {
        Info { id: self.d.id.clone(), name: self.d.name.clone(), password_required: self.d.pw.is_some() }
    }

    pub fn has_password(&self) -> bool {
        self.d.pw.is_some()
    }

    /// Lets someone in: with the token they already have, with their recovery code, or as someone new. `address` is
    /// where the request came from, for counting wrong passwords.
    pub fn join(&mut self, req: &JoinRequest, address: &str) -> ChatResult<Joined> {
        if let Some(token) = req.token.as_deref().filter(|t| !t.is_empty()) {
            let Some(id) = self.auth(token).map(|u| u.id) else {
                return Err(ChatError::with_code("Your session ended. Join again.", 401));
            };
            return Ok(Joined { token: token.to_owned(), me: self.me(&id)? });
        }
        let now = Instant::now();
        let mut fails: Vec<Instant> = self.fails.get(address).cloned().unwrap_or_default();
        fails.retain(|t| now.duration_since(*t) < FAIL_TIME);
        if fails.len() >= FAIL_MAX {
            return Err(ChatError::with_code("Too many wrong passwords. Wait a minute and try again.", 429));
        }
        self.all_fails.retain(|t| now.duration_since(*t) < ALL_FAIL_TIME);
        if self.all_fails.len() >= ALL_FAIL_MAX {
            return Err(ChatError::with_code("Too many wrong passwords were tried. New people cannot join for a few minutes.", 429));
        }
        if let Some(pw) = &self.d.pw
            && !check_password(req.password.as_deref().unwrap_or_default(), pw)
        {
            fails.push(now);
            self.fails.insert(address.to_owned(), fails);
            self.all_fails.push(now);
            return Err(ChatError::with_code("Wrong password.", 403));
        }
        let recover = req.recover.as_deref().filter(|r| is_hex(r, 32, 64)).unwrap_or_default().to_owned();
        if !recover.is_empty() {
            let rh = sha(&recover);
            if let Some(index) = self.d.users.iter().position(|u| u.rh.as_deref() == Some(rh.as_str())) {
                let token = random_hex(24).map_err(|_| ChatError::with_code("Something went wrong.", 500))?;
                let old_th = std::mem::replace(&mut self.d.users[index].th, sha(&token));
                self.hashes.remove(&old_th);
                let user = &mut self.d.users[index];
                user.seen = now_ms();
                self.hashes.insert(user.th.clone(), user.id.clone());
                let id = user.id.clone();
                self.save();
                self.emit_members();
                return Ok(Joined { token, me: self.me(&id)? });
            }
        }
        let name = clean_name(&req.name, NAME_MAX);
        if js_len(&name) < 2 {
            return Err(ChatError::new("Pick a name with at least 2 characters."));
        }
        if self.name_taken(&name, None) {
            return Err(ChatError::new("That name is taken. Pick another one."));
        }
        if self.d.users.len() >= USERS {
            return Err(ChatError::with_code("This server is full.", 403));
        }
        let id = loop {
            let id = rid();
            if id != HOST && !self.d.users.iter().any(|u| u.id == id) {
                break id;
            }
        };
        let token = random_hex(24).map_err(|_| ChatError::with_code("Something went wrong.", 500))?;
        let user = User {
            id: id.clone(),
            name,
            color: pick_color().to_owned(),
            th: sha(&token),
            seen: now_ms(),
            rh: (!recover.is_empty()).then(|| sha(&recover)),
        };
        self.hashes.insert(user.th.clone(), id.clone());
        self.d.users.push(user);
        self.save();
        self.emit_members();
        Ok(Joined { token, me: self.me(&id)? })
    }

    /// The person a sign-in token belongs to.
    pub fn auth(&self, token: &str) -> Option<Me> {
        if !(16..=128).contains(&js_len(token)) {
            return None;
        }
        let id = self.hashes.get(&sha(token))?;
        self.d.users.iter().find(|u| &u.id == id).map(|u| Me {
            id: u.id.clone(),
            name: u.name.clone(),
            color: u.color.clone(),
            host: false,
        })
    }

    pub fn me(&self, uid: &str) -> ChatResult<Me> {
        if uid == HOST {
            return Ok(Me { id: HOST.to_owned(), name: self.d.host_name.clone(), color: self.d.host_color.clone(), host: true });
        }
        let u = self.d.users.iter().find(|u| u.id == uid).ok_or_else(|| ChatError::with_code("Not signed in.", 401))?;
        Ok(Me { id: u.id.clone(), name: u.name.clone(), color: u.color.clone(), host: false })
    }

    pub fn snapshot(&self, uid: &str) -> ChatResult<Snapshot> {
        Ok(Snapshot {
            server: ServerName { name: self.d.name.clone() },
            me: self.me(uid)?,
            channels: self.d.channels.clone(),
            members: self.members(),
        })
    }

    /// Removes someone from the server. Their token stops working; they can join again as someone new.
    pub fn kick(&mut self, uid: &str) -> ChatResult<()> {
        let Some(index) = self.d.users.iter().position(|u| u.id == uid) else {
            return Err(ChatError::with_code("That person is not on the server.", 404));
        };
        self.emit(&Event::Kicked, Some(uid));
        self.subs.retain(|sub| sub.uid != uid);
        let user = self.d.users.remove(index);
        self.hashes.remove(&user.th);
        self.rate.remove(uid);
        self.save();
        self.emit_members();
        Ok(())
    }

    fn channel(&self, id: &str) -> ChatResult<&Channel> {
        self.d.channels.iter().find(|c| c.id == id).ok_or_else(|| ChatError::with_code("That channel does not exist.", 404))
    }

    pub fn channels(&self) -> &[Channel] {
        &self.d.channels
    }

    /// Up to `limit` (at most `PAGE`) of a channel's messages from before message `before`, oldest first.
    pub fn history(&self, ch: &str, before: Option<i64>, limit: Option<usize>) -> ChatResult<HistoryPage> {
        self.channel(ch)?;
        let n = limit.filter(|n| *n > 0).unwrap_or(PAGE).clamp(1, PAGE);
        let older: Vec<&Message> = self.d.messages(ch).iter().filter(|m| before.is_none_or(|b| m.id < b)).collect();
        let start = older.len().saturating_sub(n);
        Ok(HistoryPage { messages: older[start..].iter().map(|m| (*m).clone()).collect(), more: older.len() > n })
    }

    /// Posts a message and returns its number.
    pub fn send(&mut self, uid: &str, ch: &str, text: &str) -> ChatResult<i64> {
        let me = self.me(uid)?;
        self.channel(ch)?;
        let text = clean_text(text);
        if text.is_empty() {
            return Err(ChatError::new("Type a message first."));
        }
        if js_len(&text) > TEXT_MAX {
            return Err(ChatError::new(format!("That message is too long ({TEXT_MAX} characters at most).")));
        }
        let now = Instant::now();
        let rate = self.rate.entry(uid.to_owned()).or_default();
        rate.sent.retain(|t| now.duration_since(*t) < BURST_TIME);
        if uid != HOST && rate.sent.len() >= BURST {
            return Err(ChatError::with_code("Slow down a little.", 429));
        }
        rate.sent.push(now);
        self.d.seq += 1;
        let m = Message { id: self.d.seq, ch: ch.to_owned(), ts: now_ms(), uid: uid.to_owned(), name: me.name, color: me.color, text };
        let list = self.d.messages_mut(ch);
        list.push(m.clone());
        if list.len() > HISTORY {
            let extra = list.len() - HISTORY;
            list.drain(..extra);
        }
        self.save();
        let id = m.id;
        self.emit(&Event::Message { msg: m }, None);
        Ok(id)
    }

    /// Tells the others that `uid` is typing, at most once every two seconds.
    pub fn typing(&mut self, uid: &str, ch: &str) -> ChatResult<()> {
        let me = self.me(uid)?;
        self.channel(ch)?;
        let rate = self.rate.entry(uid.to_owned()).or_default();
        if rate.typed.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return Ok(());
        }
        rate.typed = Some(Instant::now());
        self.emit(&Event::Typing { ch: ch.to_owned(), uid: uid.to_owned(), name: me.name }, None);
        Ok(())
    }

    /// Deletes a message. People can delete their own; the host can delete any.
    pub fn remove(&mut self, uid: &str, ch: &str, id: Option<i64>) -> ChatResult<()> {
        self.me(uid)?;
        self.channel(ch)?;
        let list = self.d.messages_mut(ch);
        let Some(index) = id.and_then(|id| list.iter().position(|m| m.id == id)) else {
            return Err(ChatError::with_code("That message is already gone.", 404));
        };
        if uid != HOST && list[index].uid != uid {
            return Err(ChatError::with_code("You can only delete your own messages.", 403));
        }
        let gone = list.remove(index);
        self.save();
        self.emit(&Event::Delete { ch: ch.to_owned(), id: gone.id }, None);
        Ok(())
    }

    fn channels_changed(&mut self) {
        self.save();
        self.emit(&Event::Channels { channels: self.d.channels.clone() }, None);
    }

    /// Adds a channel and returns its id.
    pub fn add_channel(&mut self, name: &str, topic: &str) -> ChatResult<String> {
        if self.d.channels.len() >= CHANNELS {
            return Err(ChatError::new(format!("That is the most channels allowed ({CHANNELS}).")));
        }
        let s = slug(name);
        if s.is_empty() {
            return Err(ChatError::new("Channel names can use letters, numbers and dashes."));
        }
        if self.d.channels.iter().any(|c| c.name == s) {
            return Err(ChatError::new(format!("There is already a channel called #{s}.")));
        }
        let id = loop {
            let id = rid();
            if !self.d.channels.iter().any(|c| c.id == id) {
                break id;
            }
        };
        self.d.channels.push(Channel { id: id.clone(), name: s, topic: clean_name(topic, TOPIC_MAX) });
        self.channels_changed();
        Ok(id)
    }

    /// Renames a channel and/or changes its topic. `None` leaves that part as it is.
    pub fn edit_channel(&mut self, id: &str, name: Option<&str>, topic: Option<&str>) -> ChatResult<()> {
        self.channel(id)?;
        let new_name = match name {
            Some(name) => {
                let s = slug(name);
                if s.is_empty() {
                    return Err(ChatError::new("Channel names can use letters, numbers and dashes."));
                }
                if self.d.channels.iter().any(|c| c.id != id && c.name == s) {
                    return Err(ChatError::new(format!("There is already a channel called #{s}.")));
                }
                Some(s)
            }
            None => None,
        };
        if let Some(c) = self.d.channels.iter_mut().find(|c| c.id == id) {
            if let Some(s) = new_name {
                c.name = s;
            }
            if let Some(topic) = topic {
                c.topic = clean_name(topic, TOPIC_MAX);
            }
        }
        self.channels_changed();
        Ok(())
    }

    /// Deletes a channel and its messages. The last channel cannot go.
    pub fn delete_channel(&mut self, id: &str) -> ChatResult<()> {
        self.channel(id)?;
        if self.d.channels.len() <= 1 {
            return Err(ChatError::new("The server needs at least one channel."));
        }
        self.d.channels.retain(|c| c.id != id);
        self.d.messages.retain(|(ch, _)| ch != id);
        self.channels_changed();
        Ok(())
    }

    pub fn set_server_name(&mut self, name: &str) -> ChatResult<()> {
        let n = clean_name(name, SERVER_NAME_MAX);
        if n.is_empty() {
            return Err(ChatError::new("The server needs a name."));
        }
        self.d.name = n.clone();
        self.save();
        self.emit(&Event::Server { name: n }, None);
        Ok(())
    }

    pub fn set_host_name(&mut self, name: &str) -> ChatResult<()> {
        let n = clean_name(name, NAME_MAX);
        if js_len(&n) < 2 {
            return Err(ChatError::new("Pick a name with at least 2 characters."));
        }
        if self.name_taken(&n, Some(HOST)) {
            return Err(ChatError::new("Someone on the server already uses that name."));
        }
        self.d.host_name = n;
        self.save();
        self.emit_members();
        Ok(())
    }

    /// Sets the join password, or removes it when `password` is empty.
    pub fn set_password(&mut self, password: &str) -> ChatResult<()> {
        if password.is_empty() {
            self.d.pw = None;
            self.save();
            return Ok(());
        }
        if !(PASSWORD_MIN..=PASSWORD_MAX).contains(&js_len(password)) {
            return Err(ChatError::new(format!("The password needs {PASSWORD_MIN} to {PASSWORD_MAX} characters.")));
        }
        self.d.pw = Some(hash_password(password)?);
        self.save();
        Ok(())
    }

    /// Remembers how the server was last started.
    pub fn set_net(&mut self, port: i64, lan: bool, tunnel: bool) -> ChatResult<()> {
        if !(1024..=65535).contains(&port) {
            return Err(ChatError::new("The port must be a number from 1024 to 65535."));
        }
        self.d.net = Net { port: port as u16, lan, tunnel };
        self.save();
        Ok(())
    }

    pub fn net(&self) -> Net {
        self.d.net.clone()
    }

    pub fn server_name(&self) -> &str {
        &self.d.name
    }

    pub fn host_name(&self) -> &str {
        &self.d.host_name
    }

    /// The messages a channel has, for tests and checks.
    pub fn channel_messages(&self, ch: &str) -> Vec<Message> {
        self.d.messages(ch).to_vec()
    }

    /// True when the channel has an entry in the saved messages (it gets one with its first message).
    pub fn has_message_list(&self, ch: &str) -> bool {
        self.d.messages.iter().any(|(id, _)| id == ch)
    }
}

/// Reads a join request from a request body, converting values the way the original does.
pub fn join_request(body: &Map<String, Value>) -> JoinRequest {
    JoinRequest {
        token: body.get("token").and_then(Value::as_str).map(str::to_owned),
        password: body.get("password").filter(|v| !v.is_null()).map(|v| js_string(Some(v))),
        recover: body.get("recover").and_then(Value::as_str).map(str::to_owned),
        name: js_string(body.get("name")),
    }
}
