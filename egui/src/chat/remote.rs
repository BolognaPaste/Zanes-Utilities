//! Joining a friend's chat server from the app: their server can be this app or the Electron app, on the same
//! network, a VPN, or behind their internet link. Ported from chat-remote.js.
//!
//! The address and name last used are kept in `chat/remote.json`, and one recovery code per server in
//! `chat/identities.json`, so joining the same server again keeps the same identity. Both go through data protection.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::hub::{Event, HistoryPage, Snapshot};
use crate::protect::Protection;
use crate::store::random_hex;

const CALL_TIME: Duration = Duration::from_secs(20);
const POLL_CALL_TIME: Duration = Duration::from_secs(40);

/// A failed request: the message to show, and the HTTP status when the server answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteError {
    pub message: String,
    pub status: Option<u16>,
}

impl RemoteError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), status: None }
    }
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

type RemoteResult<T> = Result<T, RemoteError>;

/// Turns what the user typed into a server's origin (`http://host:port`). Without a scheme, a trycloudflare.com
/// address gets `https://` and anything else `http://`.
pub fn normalize(input: &str) -> RemoteResult<String> {
    let mut s = input.trim().to_owned();
    if s.is_empty() {
        return Err(RemoteError::new("Type the server address first."));
    }
    let has_scheme = s.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    });
    if !has_scheme {
        let lower = s.to_ascii_lowercase();
        let cloud = lower.match_indices(".trycloudflare.com").any(|(i, m)| {
            let after = &lower[i + m.len()..];
            after.is_empty() || after.starts_with(':') || after.starts_with('/')
        });
        s = format!("{}{s}", if cloud { "https://" } else { "http://" });
    }
    let bad = || RemoteError::new("That does not look like a server address.");
    let uri: ureq::http::Uri = s.parse().map_err(|_| bad())?;
    let scheme = uri.scheme_str().map(str::to_ascii_lowercase).ok_or_else(bad)?;
    if scheme != "http" && scheme != "https" {
        return Err(RemoteError::new("The address must start with http:// or https://."));
    }
    let authority = uri.authority().ok_or_else(bad)?;
    if authority.as_str().contains('@') {
        return Err(RemoteError::new("Leave the user name and password out of the address."));
    }
    let host = authority.host().to_ascii_lowercase();
    if host.is_empty() || host == "[]" {
        return Err(bad());
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    Ok(match authority.port_u16().filter(|p| *p != default_port) {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub on: bool,
    /// The server's address while connected, otherwise the one used last.
    pub address: String,
    /// The name in that chat while connected, otherwise the one used last.
    pub name: String,
}

struct State {
    base: String,
    token: String,
    name: String,
    /// Raised on every join and leave, so an old event loop knows to stop.
    generation: u64,
    on: bool,
}

struct Inner {
    state: Mutex<State>,
    emit: Box<dyn Fn(Event) + Send + Sync>,
    state_file: PathBuf,
    id_file: PathBuf,
    protection: Protection,
    agent: ureq::Agent,
}

/// The connection to a friend's server. Cheap to clone; clones share it.
#[derive(Clone)]
pub struct Remote(Arc<Inner>);

impl Remote {
    /// `dir` is the data folder's `chat` folder. `emit` gets the server's events, plus `Status`, `Resync` and `Ended`.
    pub fn new(dir: impl Into<PathBuf>, protection: Protection, emit: impl Fn(Event) + Send + Sync + 'static) -> Self {
        let dir = dir.into();
        // Chat servers (this app's and the Electron app's) listen on IPv4 only. Trying a name's IPv6 address first
        // costs about two seconds on Windows before it is refused.
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_global(Some(CALL_TIME))
            .build();
        Self(Arc::new(Inner {
            state: Mutex::new(State { base: String::new(), token: String::new(), name: String::new(), generation: 0, on: false }),
            emit: Box::new(emit),
            state_file: dir.join("remote.json"),
            id_file: dir.join("identities.json"),
            protection,
            agent: ureq::Agent::new_with_config(config),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn read_json(&self, file: &std::path::Path) -> Option<Map<String, Value>> {
        match serde_json::from_slice(&self.0.protection.read(file).ok()?).ok()? {
            Value::Object(map) => Some(map),
            _ => None,
        }
    }

    /// The address and name used last.
    pub fn saved(&self) -> (String, String) {
        let saved = self.read_json(&self.0.state_file).unwrap_or_default();
        let text = |key: &str| super::hub::js_string(saved.get(key));
        (text("address"), text("name"))
    }

    pub fn status(&self) -> Status {
        let state = self.lock();
        if state.on {
            return Status { on: true, address: state.base.clone(), name: state.name.clone() };
        }
        drop(state);
        let (address, name) = self.saved();
        Status { on: false, address, name }
    }

    fn save_key(&self, server_id: &str, key: &str) {
        let mut keys = self.read_json(&self.0.id_file).unwrap_or_default();
        keys.insert(server_id.to_owned(), Value::String(key.to_owned()));
        let _ = self.0.protection.write(&self.0.id_file, Value::Object(keys).to_string().as_bytes());
    }

    /// One request to the server. `base` and `token` are passed in, so a request never mixes two servers.
    fn call(&self, base: &str, token: &str, method: &str, path: &str, body: Option<&Value>, time: Duration) -> RemoteResult<Value> {
        let url = format!("{base}{path}");
        let result = if method == "POST" {
            let mut req = self.0.agent.post(&url).header("Content-Type", "application/json");
            if !token.is_empty() {
                req = req.header("Authorization", format!("Bearer {token}"));
            }
            let body = body.map(Value::to_string).unwrap_or_else(|| "{}".to_owned());
            req.config().timeout_global(Some(time)).build().send(body)
        } else {
            let mut req = self.0.agent.get(&url);
            if !token.is_empty() {
                req = req.header("Authorization", format!("Bearer {token}"));
            }
            req.config().timeout_global(Some(time)).build().call()
        };
        let mut response = result.map_err(|err| match err {
            ureq::Error::Timeout(_) => RemoteError::new("The server took too long to answer."),
            _ => RemoteError::new("Could not reach the server. Check the address, and that the host has started their server."),
        })?;
        let status = response.status().as_u16();
        let data: Value =
            response.body_mut().read_to_string().ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            let message = data.get("error").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned);
            return Err(RemoteError { message: message.unwrap_or_else(|| format!("Request failed ({status}).")), status: Some(status) });
        }
        Ok(if data.is_null() { json!({}) } else { data })
    }

    /// A request that needs the sign-in. A 401 ends the connection.
    fn authed(&self, method: &str, path: &str, body: Option<&Value>) -> RemoteResult<Value> {
        let (base, token, generation) = {
            let state = self.lock();
            if !state.on {
                return Err(RemoteError::new("You are not connected to a server."));
            }
            (state.base.clone(), state.token.clone(), state.generation)
        };
        let result = self.call(&base, &token, method, path, body, CALL_TIME);
        if let Err(err) = &result
            && err.status == Some(401)
        {
            self.end_session(generation, "Your session ended. Join again.");
        }
        result
    }

    /// Joins a server and starts listening for its events. Returns the server's name. Blocks while it talks to the
    /// server, so call it off the window's thread.
    pub fn join(&self, address: &str, name: &str, password: &str) -> RemoteResult<String> {
        let joining = self.disconnect();
        let base = normalize(address)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(RemoteError::new("Pick a name to use in the chat."));
        }
        let info = self.call(&base, "", "GET", "/api/info", None, CALL_TIME)?;
        let Some(server_name) = info.get("name").and_then(Value::as_str).map(str::to_owned) else {
            return Err(RemoteError::new("That address is not a Zane's Utilities chat server."));
        };
        let needs_password = super::hub::truthy(info.get("passwordRequired"));
        if needs_password && password.is_empty() {
            return Err(RemoteError::new("This server needs a password."));
        }
        let server_id = info
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        let key = server_id.map(|id| {
            let saved = self.read_json(&self.0.id_file).and_then(|keys| keys.get(id).and_then(Value::as_str).map(str::to_owned));
            saved.unwrap_or_else(|| random_hex(24).unwrap_or_default())
        });
        let mut body = Map::new();
        body.insert("name".to_owned(), Value::String(name.to_owned()));
        if needs_password {
            body.insert("password".to_owned(), Value::String(password.to_owned()));
        }
        if let Some(key) = key.as_ref().filter(|k| !k.is_empty()) {
            body.insert("recover".to_owned(), Value::String(key.clone()));
        }
        let joined = self.call(&base, "", "POST", "/api/join", Some(&Value::Object(body)), CALL_TIME)?;
        let token = joined.get("token").and_then(Value::as_str).unwrap_or_default().to_owned();
        let me_name = joined.pointer("/me/name").and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or(name).to_owned();
        let generation = {
            let mut state = self.lock();
            if state.generation != joining {
                return Err(RemoteError::new("Join cancelled."));
            }
            if let (Some(id), Some(key)) = (server_id, key.as_ref()) {
                self.save_key(id, key);
            }
            let saved = json!({ "address": base, "name": me_name });
            let _ = self.0.protection.write(&self.0.state_file, saved.to_string().as_bytes());
            state.base = base.clone();
            state.token = token;
            state.name = me_name.clone();
            state.on = true;
            state.generation += 1;
            state.generation
        };
        let me = self.clone();
        std::thread::spawn(move || me.live(generation));
        Ok(server_name)
    }

    fn current(&self, generation: u64) -> bool {
        self.lock().generation == generation
    }

    fn connect(&self, base: &str, token: &str) -> RemoteResult<String> {
        let r = self.call(base, token, "POST", "/api/connect", Some(&json!({})), CALL_TIME)?;
        r.get("sid")
            .and_then(Value::as_str)
            .filter(|sid| !sid.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| RemoteError::new("The server did not open an event stream."))
    }

    /// Long-polls the server's events until the connection is left or ends.
    fn live(&self, generation: u64) {
        // A late connect or poll from a previous session must never move a new stream's cursor.
        let mut sid = String::new();
        let mut ack = 0.0;
        let mut fails: u64 = 0;
        let mut offline = false;
        let back = |offline: &mut bool| {
            if *offline {
                *offline = false;
                (self.0.emit)(Event::Status { online: true });
                (self.0.emit)(Event::Resync);
            }
        };
        loop {
            let (base, token) = {
                let state = self.lock();
                if state.generation != generation {
                    return;
                }
                (state.base.clone(), state.token.clone())
            };
            let result = (|| {
                if sid.is_empty() {
                    sid = self.connect(&base, &token)?;
                    if !self.current(generation) {
                        return Err(RemoteError::new("Disconnected."));
                    }
                }
                let path = format!("/api/poll?sid={}&ack={}", encode(&sid), js_number(ack));
                self.call(&base, &token, "GET", &path, None, POLL_CALL_TIME)
            })();
            if !self.current(generation) {
                return;
            }
            match result {
                Ok(r) => {
                    back(&mut offline);
                    fails = 0;
                    if let Some(n) = r.get("n").and_then(Value::as_f64) {
                        ack = n;
                    }
                    for raw in r.get("events").and_then(Value::as_array).into_iter().flatten() {
                        if !self.current(generation) {
                            return;
                        }
                        let Ok(event) = serde_json::from_value::<Event>(raw.clone()) else { continue };
                        let kicked = event == Event::Kicked;
                        (self.0.emit)(event);
                        if kicked {
                            self.end_session(generation, "You were removed from this server.");
                            return;
                        }
                    }
                    if super::hub::truthy(r.get("resync")) {
                        (self.0.emit)(Event::Resync);
                    }
                }
                Err(err) => {
                    if err.status == Some(401) {
                        self.end_session(generation, "Your session ended. Join again.");
                        return;
                    }
                    if err.status == Some(410) {
                        match self.connect(&base, &token) {
                            Ok(new_sid) => {
                                if !self.current(generation) {
                                    return;
                                }
                                sid = new_sid;
                                ack = 0.0;
                                offline = true;
                                back(&mut offline);
                                continue;
                            }
                            Err(again) if again.status == Some(401) => {
                                self.end_session(generation, "Your session ended. Join again.");
                                return;
                            }
                            Err(_) => {}
                        }
                    }
                    if !self.current(generation) {
                        return;
                    }
                    if !offline {
                        offline = true;
                        (self.0.emit)(Event::Status { online: false });
                    }
                    fails += 1;
                    std::thread::sleep(Duration::from_millis((1000 * fails).min(5000)));
                }
            }
        }
    }

    /// Ends the connection and tells the window why.
    pub fn end(&self, notice: &str) {
        let generation = self.lock().generation;
        self.end_session(generation, notice);
    }

    fn end_session(&self, generation: u64, notice: &str) {
        {
            let mut state = self.lock();
            if !state.on || state.generation != generation {
                return;
            }
            state.generation += 1;
            state.on = false;
            state.token.clear();
        }
        (self.0.emit)(Event::Ended { notice: notice.to_owned() });
    }

    /// Leaves the server quietly.
    pub fn leave(&self) {
        self.disconnect();
    }

    fn disconnect(&self) -> u64 {
        let mut state = self.lock();
        state.generation += 1;
        state.on = false;
        state.token.clear();
        state.generation
    }

    pub fn snapshot(&self) -> RemoteResult<Snapshot> {
        let v = self.authed("GET", "/api/snapshot", None)?;
        serde_json::from_value(v).map_err(|_| RemoteError::new("The server sent something this app does not understand."))
    }

    pub fn history(&self, ch: &str, before: Option<i64>) -> RemoteResult<HistoryPage> {
        let before = before.filter(|b| *b != 0).map(|b| format!("&before={b}")).unwrap_or_default();
        let v = self.authed("GET", &format!("/api/history?ch={}{before}", encode(ch)), None)?;
        serde_json::from_value(v).map_err(|_| RemoteError::new("The server sent something this app does not understand."))
    }

    pub fn send(&self, ch: &str, text: &str) -> RemoteResult<()> {
        self.authed("POST", "/api/send", Some(&json!({ "ch": ch, "text": text }))).map(drop)
    }

    pub fn typing(&self, ch: &str) -> RemoteResult<()> {
        self.authed("POST", "/api/typing", Some(&json!({ "ch": ch }))).map(drop)
    }

    pub fn remove(&self, ch: &str, id: i64) -> RemoteResult<()> {
        self.authed("POST", "/api/delete", Some(&json!({ "ch": ch, "id": id }))).map(drop)
    }
}

/// `encodeURIComponent`.
fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A number as JavaScript prints it in a URL.
fn js_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e21 { format!("{}", n as i64) } else { n.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_normalized_like_the_original() {
        assert_eq!(normalize("192.168.1.5:7878").unwrap(), "http://192.168.1.5:7878");
        assert_eq!(normalize("  bright-fox.trycloudflare.com ").unwrap(), "https://bright-fox.trycloudflare.com");
        assert_eq!(normalize("HTTP://LocalHost:80/some/page").unwrap(), "http://localhost");
        assert_eq!(normalize("https://example.com:8443/x").unwrap(), "https://example.com:8443");
        assert_eq!(normalize("").unwrap_err().message, "Type the server address first.");
        assert_eq!(normalize("ftp://example.com").unwrap_err().message, "The address must start with http:// or https://.");
        assert_eq!(normalize("http://me:pw@example.com").unwrap_err().message, "Leave the user name and password out of the address.");
        assert_eq!(normalize("http://exa mple").unwrap_err().message, "That does not look like a server address.");
    }

    #[test]
    fn query_values_are_encoded_like_encode_uri_component() {
        assert_eq!(encode("dev-talk"), "dev-talk");
        assert_eq!(encode("a b&c"), "a%20b%26c");
    }
}
