//! Beta Chat/VoiceChat: the hub's rules (ported from the Electron app's chat-hub tests), its web server, the internet
//! link and voice launchers, and swapping state files and joining servers with the Electron app's own code.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zanes_utilities::chat::Chat;
use zanes_utilities::chat::hub::{self, ChatError, Event, HOST, Hub, JoinRequest};
use zanes_utilities::chat::remote::Remote;
use zanes_utilities::chat::server::ChatServer;
use zanes_utilities::chat::tunnel::{self, Tunnel};
use zanes_utilities::chat::voice::{self, Kind, Voice};
use zanes_utilities::protect::{Protection, is_sealed};

/// A throwaway folder under the temp folder, removed when the test ends.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("zu-chat-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn hub(&self) -> Hub {
        Hub::open(self.path("state.json"), Protection::none())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn code<T: std::fmt::Debug>(result: Result<T, ChatError>) -> u16 {
    result.expect_err("should be refused").code
}

fn join(hub: &mut Hub, name: &str, address: &str) -> Result<hub::Joined, ChatError> {
    hub.join(&JoinRequest { name: name.to_owned(), ..Default::default() }, address)
}

// ---------------------------------------------------------------------------------------------------------------------
// The hub, test for test with the Electron app's chat-hub.test.js

#[test]
fn a_new_hub_starts_with_the_default_channels_and_the_host_identity() {
    let sandbox = Sandbox::new("fresh");
    let hub = sandbox.hub();
    let snap = hub.snapshot(HOST).unwrap();
    assert_eq!(snap.channels.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["general", "off-topic"]);
    assert!(snap.me.host);
    assert_eq!(snap.server.name, "My Server");
}

#[test]
fn joining_without_a_password_works_and_returns_a_usable_token() {
    let sandbox = Sandbox::new("join");
    let mut hub = sandbox.hub();
    let joined = join(&mut hub, "Alice", "10.0.0.2").unwrap();
    assert_eq!(joined.me.name, "Alice");
    assert_eq!(hub.auth(&joined.token).unwrap().id, joined.me.id);
    assert!(hub.auth("short").is_none());
}

#[test]
fn join_validates_names_and_rejects_duplicates_ignoring_case() {
    let sandbox = Sandbox::new("names");
    let mut hub = sandbox.hub();
    assert_eq!(code(join(&mut hub, "A", "x")), 400);
    join(&mut hub, "Bob", "x").unwrap();
    assert_eq!(code(join(&mut hub, "bob", "y")), 400);
    assert_eq!(code(join(&mut hub, "HOST", "y")), 400, "the host's name is taken too");
}

#[test]
fn a_server_password_is_required_and_wrong_guesses_are_rate_limited_per_address() {
    let sandbox = Sandbox::new("password");
    let mut hub = sandbox.hub();
    hub.set_password("hunter22").unwrap();
    let guess = |hub: &mut Hub, password: &str, address: &str| {
        hub.join(&JoinRequest { name: "Eve".to_owned(), password: Some(password.to_owned()), ..Default::default() }, address)
    };
    assert_eq!(code(guess(&mut hub, "nope", "1.2.3.4")), 403);
    for _ in 1..hub::FAIL_MAX {
        let _ = guess(&mut hub, "nope", "1.2.3.4");
    }
    assert_eq!(code(guess(&mut hub, "hunter22", "1.2.3.4")), 429);
    let ok = hub.join(&JoinRequest { name: "Frank".to_owned(), password: Some("hunter22".to_owned()), ..Default::default() }, "5.6.7.8");
    assert!(!ok.unwrap().token.is_empty());
}

#[test]
fn resuming_with_a_token_returns_the_same_identity_and_an_unknown_token_is_401() {
    let sandbox = Sandbox::new("resume");
    let mut hub = sandbox.hub();
    let joined = join(&mut hub, "Carol", "x").unwrap();
    let again = hub.join(&JoinRequest { token: Some(joined.token.clone()), ..Default::default() }, "x").unwrap();
    assert_eq!(again.me.id, joined.me.id);
    assert_eq!(code(hub.join(&JoinRequest { token: Some("f".repeat(48)), ..Default::default() }, "x")), 401);
}

#[test]
fn a_recovery_code_lets_a_returning_person_reclaim_their_identity_with_a_fresh_token() {
    let sandbox = Sandbox::new("recover");
    let mut hub = sandbox.hub();
    let recover = Some("a".repeat(32));
    let first = hub.join(&JoinRequest { name: "Dana".to_owned(), recover: recover.clone(), ..Default::default() }, "x").unwrap();
    let second = hub.join(&JoinRequest { recover, ..Default::default() }, "y").unwrap();
    assert_eq!(second.me.id, first.me.id);
    assert_ne!(second.token, first.token);
    assert!(hub.auth(&first.token).is_none());
}

#[test]
fn messages_are_sequenced_trimmed_and_capped_by_length() {
    let sandbox = Sandbox::new("messages");
    let mut hub = sandbox.hub();
    let a = hub.send(HOST, "general", "  hello  ").unwrap();
    let b = hub.send(HOST, "general", "again").unwrap();
    assert_eq!(b, a + 1);
    assert_eq!(hub.history("general", None, None).unwrap().messages[0].text, "hello");
    assert_eq!(code(hub.send(HOST, "general", "   ")), 400);
    assert_eq!(code(hub.send(HOST, "general", &"x".repeat(hub::TEXT_MAX + 1))), 400);
    assert_eq!(code(hub.send(HOST, "nope", "hi")), 404);
}

#[test]
fn non_host_people_are_limited_to_a_burst_of_messages_and_the_host_is_not() {
    let sandbox = Sandbox::new("burst");
    let mut hub = sandbox.hub();
    let me = join(&mut hub, "Spammer", "x").unwrap().me.id;
    for i in 0..hub::BURST {
        hub.send(&me, "general", &format!("m{i}")).unwrap();
    }
    assert_eq!(code(hub.send(&me, "general", "too fast")), 429);
    for i in 0..hub::BURST + 3 {
        hub.send(HOST, "general", &format!("host {i}")).unwrap();
    }
}

#[test]
fn history_keeps_only_the_newest_messages_and_pages_backwards() {
    let sandbox = Sandbox::new("history");
    let mut hub = sandbox.hub();
    for i in 0..hub::HISTORY + 20 {
        hub.send(HOST, "general", &format!("n{i}")).unwrap();
    }
    let all = hub.channel_messages("general");
    assert_eq!(all.len(), hub::HISTORY);
    assert_eq!(all[0].text, "n20");
    let page = hub.history("general", None, Some(50)).unwrap();
    assert_eq!(page.messages.len(), 50);
    assert!(page.more);
    let first = page.messages[0].id;
    let older = hub.history("general", Some(first), Some(50)).unwrap();
    assert!(older.messages.iter().all(|m| m.id < first));
}

#[test]
fn people_can_delete_only_their_own_messages_and_the_host_can_delete_any() {
    let sandbox = Sandbox::new("delete");
    let mut hub = sandbox.hub();
    let a = join(&mut hub, "Ann", "x").unwrap().me.id;
    let b = join(&mut hub, "Ben", "y").unwrap().me.id;
    let m = hub.send(&a, "general", "mine").unwrap();
    assert_eq!(code(hub.remove(&b, "general", Some(m))), 403);
    hub.remove(HOST, "general", Some(m)).unwrap();
    assert_eq!(code(hub.remove(HOST, "general", Some(m))), 404);
}

#[test]
fn control_characters_and_bidi_overrides_are_stripped_from_names_and_text() {
    let sandbox = Sandbox::new("clean");
    let mut hub = sandbox.hub();
    let me = join(&mut hub, "Zed\u{202E}\u{7} Q", "x").unwrap().me;
    assert_eq!(me.name, "Zed Q");
    let id = hub.send(HOST, "general", "hi\u{200B} there\u{0}").unwrap();
    assert_eq!(hub.channel_messages("general").iter().find(|m| m.id == id).unwrap().text, "hi there");
    assert_eq!(hub::clean_text("a\r\n\r\n\r\n\r\n\r\nb"), "a\n\n\nb");
    assert_eq!(hub::clean_name("  lots \t of \n  space ", 24), "lots of space");
}

#[test]
fn channel_rules_unique_slug_names_at_least_one_channel_and_delete_drops_messages() {
    let sandbox = Sandbox::new("channels");
    let mut hub = sandbox.hub();
    let id = hub.add_channel("Dev Talk!!", "topic").unwrap();
    assert_eq!(hub.channels().iter().find(|c| c.id == id).unwrap().name, "dev-talk");
    assert_eq!(code(hub.add_channel("dev talk", "")), 400);
    hub.send(HOST, &id, "x").unwrap();
    assert!(hub.has_message_list(&id));
    hub.delete_channel(&id).unwrap();
    assert!(!hub.has_message_list(&id));
    hub.delete_channel("general").unwrap();
    assert_eq!(code(hub.delete_channel("off-topic")), 400);
}

#[test]
fn kick_removes_the_person_and_invalidates_their_token() {
    let sandbox = Sandbox::new("kick");
    let mut hub = sandbox.hub();
    let joined = join(&mut hub, "Kim", "x").unwrap();
    hub.kick(&joined.me.id).unwrap();
    assert!(hub.auth(&joined.token).is_none());
    assert_eq!(code(hub.kick(&joined.me.id)), 404);
}

#[test]
fn set_net_and_set_password_validate_their_input() {
    let sandbox = Sandbox::new("validate");
    let mut hub = sandbox.hub();
    assert_eq!(code(hub.set_net(80, true, false)), 400);
    hub.set_net(9000, true, false).unwrap();
    assert_eq!(hub.net(), hub::Net { port: 9000, lan: true, tunnel: false });
    assert_eq!(code(hub.set_password("abc")), 400);
    hub.set_password("").unwrap();
    assert!(!hub.has_password());
}

// ---------------------------------------------------------------------------------------------------------------------
// The hub: events and saving

#[test]
fn subscribers_hear_messages_and_who_comes_online() {
    let sandbox = Sandbox::new("events");
    let mut hub = sandbox.hub();
    let (send, events) = channel();
    let host_send = send.clone();
    hub.subscribe(HOST, move |event| {
        host_send.send(("host", event.clone())).unwrap();
    });
    assert!(events.try_recv().is_err(), "the host's own window does not announce itself");
    let joined = join(&mut hub, "Lia", "x").unwrap();
    let _ = events.try_iter().count();
    let sub = hub.subscribe(&joined.me.id, move |event| {
        send.send(("lia", event.clone())).unwrap();
    });
    let online: Vec<_> = events.try_iter().collect();
    assert!(
        online.iter().any(|(_, e)| matches!(e, Event::Members { members } if members.iter().any(|m| m.name == "Lia" && m.online))),
        "the first window of someone who joined tells everyone they are online: {online:?}"
    );
    hub.send(HOST, "general", "hi all").unwrap();
    let got: Vec<_> = events.try_iter().collect();
    assert_eq!(got.iter().filter(|(_, e)| matches!(e, Event::Message { msg } if msg.text == "hi all")).count(), 2);
    hub.unsubscribe(sub);
    let offline: Vec<_> = events.try_iter().collect();
    assert!(offline.iter().any(|(_, e)| matches!(e, Event::Members { members } if members.iter().any(|m| m.name == "Lia" && !m.online))));
}

#[test]
fn the_state_is_saved_and_read_back() {
    let sandbox = Sandbox::new("save");
    let id = {
        let mut hub = sandbox.hub();
        hub.set_password("hunter22").unwrap();
        let id = hub.add_channel("news", "Daily").unwrap();
        hub.send(HOST, &id, "kept").unwrap();
        hub.flush();
        id
    };
    let mut hub = sandbox.hub();
    assert!(hub.has_password());
    assert_eq!(hub.channel_messages(&id)[0].text, "kept");
    let next = hub.send(HOST, "general", "next").unwrap();
    assert_eq!(next, 2, "message numbers carry on after a restart");
}

#[test]
fn with_data_protection_the_state_file_is_encrypted() {
    let sandbox = Sandbox::new("sealed");
    let protection = Protection::start(sandbox.path("data"));
    let file = sandbox.path("data").join("chat").join("state.json");
    let mut hub = Hub::open(&file, protection.clone());
    hub.send(HOST, "general", "secret plans").unwrap();
    hub.flush();
    let bytes = fs::read(&file).unwrap();
    assert!(is_sealed(&bytes));
    assert!(!String::from_utf8_lossy(&bytes).contains("secret plans"));
    let hub = Hub::open(&file, protection);
    assert_eq!(hub.channel_messages("general")[0].text, "secret plans");
}

// ---------------------------------------------------------------------------------------------------------------------
// Both apps, one state file

/// Runs the Electron app's chat code under Node. Needs `node` on the PATH, as the rest of the repo does.
fn node(args: &[&std::ffi::OsStr]) -> Value {
    let run = node_command(args).output().expect("node must be installed to check the chat against the Electron app");
    assert!(run.status.success(), "chat-interop.js failed: {}", String::from_utf8_lossy(&run.stderr));
    serde_json::from_slice(&run.stdout).expect("the script prints JSON")
}

fn node_command(args: &[&std::ffi::OsStr]) -> Command {
    let script = Path::new(&std::env::var_os("ZU_COMPAT_FIXTURES").expect("Run tests/interop.ps1")).join("chat-interop.js");
    let mut command = Command::new("node");
    command.arg(script).args(args);
    command
}

#[test]
#[ignore = "run tests/interop.ps1 for the external 2.7.0 compatibility fixture"]
fn a_state_file_from_the_electron_app_reads_the_same_and_is_written_back_byte_for_byte() {
    let sandbox = Sandbox::new("interop-theirs");
    let theirs = sandbox.path("theirs.json");
    node(&["state".as_ref(), theirs.as_os_str()]);
    // What the Electron app writes after loading the file (loading gives every channel a message list).
    let reloaded = sandbox.path("reloaded.json");
    node(&["rewrite".as_ref(), theirs.as_os_str(), reloaded.as_os_str()]);

    let mut hub = Hub::open(&theirs, Protection::none());
    assert_eq!(hub.to_json(), fs::read_to_string(&reloaded).unwrap(), "the same state, written the same way");
    let snap = hub.snapshot(HOST).unwrap();
    assert_eq!(snap.server.name, "Node \u{2019}s place");
    assert_eq!(snap.me.name, "Nora");
    assert_eq!(snap.channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["general", "off-topic", "dev-talk"]);
    assert_eq!(hub.net(), hub::Net { port: 9123, lan: true, tunnel: false });
    assert_eq!(hub.channel_messages("general")[0].text, "hello\nworld \u{1F600} <b>&amp;</b>");

    // The password hash is the same scrypt, so the password works here too.
    let wrong = hub.join(&JoinRequest { name: "Zoe".to_owned(), password: Some("nope".to_owned()), ..Default::default() }, "x");
    assert_eq!(code(wrong), 403);
    let ok = hub.join(&JoinRequest { name: "Zoe".to_owned(), password: Some("hunter22".to_owned()), ..Default::default() }, "x");
    assert!(ok.is_ok());
    // So does Ann's recovery code.
    let ann =
        hub.join(&JoinRequest { password: Some("hunter22".to_owned()), recover: Some("b".repeat(32)), ..Default::default() }, "x").unwrap();
    assert_eq!(ann.me.name, "Ann");
}

#[test]
#[ignore = "run tests/interop.ps1 for the external 2.7.0 compatibility fixture"]
fn a_state_file_from_this_app_reads_the_same_in_the_electron_app() {
    let sandbox = Sandbox::new("interop-ours");
    let ours = sandbox.path("ours.json");
    {
        let mut hub = Hub::open(&ours, Protection::none());
        hub.set_server_name("Rusty \u{e9} place").unwrap();
        hub.set_password("swordfish").unwrap();
        let id = hub.add_channel("Late Night", "quotes \" and \\ slashes").unwrap();
        let ann = hub
            .join(
                &JoinRequest {
                    name: "Ann".to_owned(),
                    password: Some("swordfish".to_owned()),
                    recover: Some("c".repeat(40)),
                    ..Default::default()
                },
                "x",
            )
            .unwrap();
        hub.send(HOST, "general", "first \u{1F680}\u{2029}second line").unwrap();
        hub.send(&ann.me.id, &id, "tab\there").unwrap();
        hub.flush();
    }
    // Loading gives every channel a message list (empty ones too), in both apps, so both write the same file back.
    let again = sandbox.path("again.json");
    node(&["rewrite".as_ref(), ours.as_os_str(), again.as_os_str()]);
    let reloaded = Hub::open(&ours, Protection::none()).to_json();
    assert_eq!(fs::read_to_string(&again).unwrap(), reloaded, "the Electron app writes it back as this app does");
    assert!(reloaded.contains("\"off-topic\":[]"));

    let checked = node(&["check".as_ref(), ours.as_os_str(), "swordfish".as_ref()]);
    assert_eq!(checked["snap"]["server"]["name"], "Rusty \u{e9} place");
    assert_eq!(checked["joined"], true, "the password set here works in the Electron app");
    assert_eq!(checked["history"], json!(["first \u{1F680}\u{2029}second line"]));
    let names: Vec<&str> = checked["snap"]["members"].as_array().unwrap().iter().filter_map(|m| m["name"].as_str()).collect();
    assert!(names.contains(&"Ann"));
}

// ---------------------------------------------------------------------------------------------------------------------
// The web server

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("JSON body, got {:?}", String::from_utf8_lossy(&self.body)))
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// One plain HTTP/1.1 request, written by hand so tests can send any header.
fn http(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Reply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(40))).unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Host")) {
        request.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in headers {
        request.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    request.push_str(body.unwrap_or_default());
    stream.write_all(request.as_bytes()).unwrap();
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("a full response");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.lines();
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).collect();
    Reply { status, headers, body: raw[split + 4..].to_vec() }
}

fn post(port: u16, path: &str, token: Option<&str>, body: &Value) -> Reply {
    let auth = token.map(|t| format!("Bearer {t}"));
    let mut headers = vec![("Content-Type", "application/json")];
    if let Some(auth) = &auth {
        headers.push(("Authorization", auth));
    }
    http(port, "POST", path, &headers, Some(&body.to_string()))
}

fn get(port: u16, path: &str, token: Option<&str>) -> Reply {
    let auth = token.map(|t| format!("Bearer {t}"));
    let headers: Vec<(&str, &str)> = auth.iter().map(|a| ("Authorization", a.as_str())).collect();
    http(port, "GET", path, &headers, None)
}

struct Running {
    hub: Arc<Mutex<Hub>>,
    server: ChatServer,
    port: u16,
    _sandbox: Sandbox,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.server.stop();
    }
}

fn start(tag: &str) -> Running {
    let sandbox = Sandbox::new(tag);
    let hub = Arc::new(Mutex::new(sandbox.hub()));
    let server = ChatServer::new(hub.clone());
    let status = server.start(0, false).unwrap();
    assert!(status.running);
    assert_eq!(status.urls, [format!("http://localhost:{}", status.port)]);
    Running { hub, server, port: status.port, _sandbox: sandbox }
}

#[test]
fn chat_history_refuses_requests_without_a_valid_sign_in_token() {
    let run = start("srv-auth");
    run.hub.lock().unwrap().send(HOST, "general", "members only").unwrap();
    for auth in [None, Some(format!("Bearer {}", "ab".repeat(16))), Some("Basic YWxpY2U6eA==".to_owned())] {
        let headers: Vec<(&str, &str)> = auth.iter().map(|a| ("Authorization", a.as_str())).collect();
        let r = http(run.port, "GET", "/api/history?ch=general", &headers, None);
        assert_eq!(r.status, 401, "Authorization: {auth:?}");
        assert_eq!(r.json(), json!({ "error": "Not signed in." }));
    }
}

#[test]
fn chat_history_returns_the_channel_to_a_signed_in_user() {
    let run = start("srv-history");
    run.hub.lock().unwrap().send(HOST, "general", "members only").unwrap();
    let token = join(&mut run.hub.lock().unwrap(), "Alice", "127.0.0.1").unwrap().token;
    let r = get(run.port, "/api/history?ch=general", Some(&token));
    assert_eq!(r.status, 200);
    assert!(r.json()["messages"].as_array().unwrap().iter().any(|m| m["text"] == "members only"));
}

#[test]
fn the_web_client_is_served_with_the_same_security_headers() {
    let run = start("srv-static");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/chat");
    for (path, file, kind) in [
        ("/", "chat-web.html", "text/html; charset=utf-8"),
        ("/chat-web.js", "chat-web.js", "text/javascript; charset=utf-8"),
        ("/chat-ui.js", "chat-ui.js", "text/javascript; charset=utf-8"),
        ("/chat.css", "chat.css", "text/css; charset=utf-8"),
    ] {
        let r = get(run.port, path, None);
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(r.body, fs::read(root.join(file)).unwrap(), "{path} is the embedded browser client file");
        assert_eq!(r.header("Content-Type"), Some(kind));
        assert_eq!(r.header("X-Frame-Options"), Some("DENY"));
        assert!(r.header("Content-Security-Policy").unwrap().starts_with("default-src 'none'; script-src 'self'"));
        assert_eq!(r.header("Cache-Control"), Some("no-store"));
    }
    assert_eq!(get(run.port, "/nothing-here", None).status, 404);
    assert_eq!(
        get(run.port, "/api/info", None).json(),
        json!({ "id": run.hub.lock().unwrap().info().id, "name": "My Server", "passwordRequired": false })
    );
}

#[test]
fn requests_for_other_sites_and_from_other_pages_are_refused() {
    let run = start("srv-origin");
    let host = format!("127.0.0.1:{}", run.port);
    let evil = http(run.port, "GET", "/api/info", &[("Host", "evil.example")], None);
    assert_eq!(evil.status, 403, "DNS rebinding: a name that is not this PC");
    assert_eq!(evil.body, b"Forbidden");
    let other_page = http(run.port, "GET", "/api/info", &[("Origin", "http://evil.example")], None);
    assert_eq!(other_page.status, 403);
    let same = format!("http://{host}");
    assert_eq!(http(run.port, "GET", "/api/info", &[("Origin", &same)], None).status, 200);
    assert_eq!(http(run.port, "GET", "/api/info", &[("Host", &format!("localhost:{}", run.port))], None).status, 200);
    // The internet link's name is let in once the link is open.
    let link = [("Host", "bright-fox.trycloudflare.com")];
    assert_eq!(http(run.port, "GET", "/api/info", &link, None).status, 403);
    run.server.set_tunnel(Some("https://bright-fox.trycloudflare.com"));
    assert_eq!(http(run.port, "GET", "/api/info", &link, None).status, 200);
    let https_origin = [("Host", "bright-fox.trycloudflare.com"), ("Origin", "https://bright-fox.trycloudflare.com")];
    assert_eq!(http(run.port, "GET", "/api/info", &https_origin, None).status, 200);
}

#[test]
fn request_bodies_are_checked() {
    let run = start("srv-body");
    let token = join(&mut run.hub.lock().unwrap(), "Body", "127.0.0.1").unwrap().token;
    let auth = format!("Bearer {token}");
    let wrong_type = http(run.port, "POST", "/api/send", &[("Content-Type", "text/plain"), ("Authorization", &auth)], Some("{}"));
    assert_eq!((wrong_type.status, wrong_type.json()), (415, json!({ "error": "Expected JSON." })));
    let big = json!({ "ch": "general", "text": "x".repeat(9000) });
    assert_eq!(post(run.port, "/api/send", Some(&token), &big).status, 413);
    let broken = http(run.port, "POST", "/api/send", &[("Content-Type", "application/json"), ("Authorization", &auth)], Some("{oops"));
    assert_eq!((broken.status, broken.json()), (400, json!({ "error": "That was not valid JSON." })));
    assert_eq!(get(run.port, "/api/send", Some(&token)).json(), json!({ "error": "Method not allowed." }));
    assert_eq!(post(run.port, "/api/nothing", Some(&token), &json!({})).json(), json!({ "error": "Unknown request." }));
    assert_eq!(post(run.port, "/api/nothing", None, &json!({})).status, 401, "sign-in is checked first");
    let sent = post(run.port, "/api/send", Some(&token), &json!({ "ch": "general", "text": "ok" }));
    assert_eq!(sent.status, 200);
    assert!(sent.json()["id"].as_i64().unwrap() > 0);
    assert_eq!(
        post(run.port, "/api/send", Some(&token), &json!({ "text": "where?" })).json(),
        json!({ "error": "That channel does not exist." })
    );
}

#[test]
fn a_long_poll_waits_for_events_and_events_are_acknowledged() {
    let run = start("srv-poll");
    let token = join(&mut run.hub.lock().unwrap(), "Polly", "127.0.0.1").unwrap().token;
    let sid = post(run.port, "/api/connect", Some(&token), &json!({})).json()["sid"].as_str().unwrap().to_owned();
    // The first stream tells everyone (Polly included) that Polly is online.
    let first = get(run.port, &format!("/api/poll?sid={sid}&ack=0"), Some(&token)).json();
    assert_eq!(first["events"][0]["t"], "members");
    let n = first["n"].as_i64().unwrap();

    let hub = run.hub.clone();
    let sender = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        hub.lock().unwrap().send(HOST, "general", "ping").unwrap();
    });
    let started = Instant::now();
    let second = get(run.port, &format!("/api/poll?sid={sid}&ack={n}"), Some(&token)).json();
    sender.join().unwrap();
    assert!(started.elapsed() >= Duration::from_millis(300), "the poll waited for the message");
    assert!(started.elapsed() < Duration::from_secs(10), "and came back as soon as it arrived");
    assert_eq!(second["events"].as_array().unwrap().len(), 1, "acknowledged events are not sent again");
    assert_eq!(second["events"][0]["t"], "message");
    assert_eq!(second["events"][0]["msg"]["text"], "ping");
    assert_eq!(run.server.status().connected, 1);

    assert_eq!(get(run.port, "/api/poll?sid=nope&ack=0", Some(&token)).status, 410);
}

#[test]
fn a_removed_person_hears_about_it_and_their_stream_ends() {
    let run = start("srv-kick");
    let joined = join(&mut run.hub.lock().unwrap(), "Kicky", "127.0.0.1").unwrap();
    let token = joined.token;
    let sid = post(run.port, "/api/connect", Some(&token), &json!({})).json()["sid"].as_str().unwrap().to_owned();
    let n = get(run.port, &format!("/api/poll?sid={sid}&ack=0"), Some(&token)).json()["n"].as_i64().unwrap();
    let hub = run.hub.clone();
    let id = joined.me.id.clone();
    let kicker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        hub.lock().unwrap().kick(&id).unwrap();
    });
    let r = get(run.port, &format!("/api/poll?sid={sid}&ack={n}"), Some(&token)).json();
    kicker.join().unwrap();
    assert_eq!(r["events"][0]["t"], "kicked");
    assert_eq!(get(run.port, &format!("/api/poll?sid={sid}&ack=0"), Some(&token)).status, 401, "the token stopped working");
    assert_eq!(run.server.status().connected, 0);
}

#[test]
fn too_many_streams_for_one_person_are_refused() {
    let run = start("srv-conns");
    let token = join(&mut run.hub.lock().unwrap(), "Tabby", "127.0.0.1").unwrap().token;
    for _ in 0..5 {
        assert_eq!(post(run.port, "/api/connect", Some(&token), &json!({})).status, 200);
    }
    let sixth = post(run.port, "/api/connect", Some(&token), &json!({}));
    assert_eq!((sixth.status, sixth.json()), (429, json!({ "error": "Too many open connections." })));
}

#[test]
fn the_server_can_stop_and_start_again_on_the_same_port() {
    let run = start("srv-restart");
    let port = run.port;
    run.server.stop();
    assert!(!run.server.running());
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "the port is closed");
    let again = run.server.start(port, false).unwrap();
    assert_eq!(again.port, port);
    assert_eq!(get(port, "/api/info", None).status, 200);
    let busy = ChatServer::new(run.hub.clone()).start(port, false).unwrap_err();
    assert_eq!(busy, format!("Port {port} is already in use. Pick another one."));
}

// ---------------------------------------------------------------------------------------------------------------------
// Joining across the two apps

#[test]
#[ignore = "run tests/interop.ps1 for the external 2.7.0 compatibility fixture"]
fn the_electron_app_can_join_a_server_run_by_this_app() {
    let run = start("cross-electron-joins");
    {
        let mut hub = run.hub.lock().unwrap();
        hub.set_server_name("Native Hall").unwrap();
        hub.set_password("open sesame").unwrap();
        hub.send(HOST, "general", "welcome, node").unwrap();
    }
    let address = format!("127.0.0.1:{}", run.port);
    let r = node(&["client".as_ref(), address.as_ref(), "open sesame".as_ref()]);
    assert_eq!(r["server"], "Native Hall");
    assert_eq!(r["me"]["name"], "Nodey");
    assert_eq!(r["channels"], json!(["general", "off-topic"]));
    assert_eq!(r["before"], json!(["welcome, node"]));
    assert_eq!(r["sawOwnMessage"], true, "the event stream delivered the message");
    assert_eq!(r["refused"], "You can only delete your own messages.");
    let messages = run.hub.lock().unwrap().channel_messages("general");
    let theirs = messages.iter().find(|m| m.text == "hello from node").expect("the message reached this app");
    assert_eq!(theirs.name, "Nodey");
    assert_eq!(Some(theirs.id), r["mineId"].as_i64());
}

fn remote(sandbox: &Sandbox) -> (Remote, Receiver<Event>) {
    let (send, events) = channel();
    let remote = Remote::new(sandbox.path("client"), Protection::none(), move |event| {
        let _ = send.send(event);
    });
    (remote, events)
}

fn wait_for(events: &Receiver<Event>, what: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(event) = events.recv_timeout(left) else { panic!("the event did not arrive in time; these did: {seen:?}") };
        if what(&event) {
            return event;
        }
        seen.push(event);
    }
}

#[test]
#[ignore = "run tests/interop.ps1 for the external 2.7.0 compatibility fixture"]
fn this_app_can_join_a_server_run_by_the_electron_app() {
    let sandbox = Sandbox::new("cross-native-joins");
    let mut child = node_command(&["server".as_ref(), sandbox.path("node").as_os_str(), "letmein".as_ref()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("node must be installed");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let started: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    let port = started["port"].as_u64().unwrap();

    let (remote, events) = remote(&sandbox);
    let address = format!("http://127.0.0.1:{port}");
    assert_eq!(remote.join(&address, "Rusty", "").unwrap_err().message, "This server needs a password.");
    assert_eq!(remote.join(&address, "Rusty", "wrong").unwrap_err().message, "Wrong password.");
    let name = remote.join(&address, "Rusty", "letmein").unwrap();
    assert_eq!(name, "My Server");
    let snap = remote.snapshot().unwrap();
    assert_eq!(snap.me.name, "Rusty");
    assert_eq!(remote.history("general", None).unwrap().messages[0].text, "welcome from the node host");
    remote.send("general", "hello from rust").unwrap();
    wait_for(&events, |e| matches!(e, Event::Message { msg } if msg.text == "hello from rust"));
    remote.leave();

    child.stdin.take().unwrap().write_all(b"done\n").unwrap();
    let report: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    let _ = child.wait();
    assert_eq!(report["general"][1], json!({ "text": "hello from rust", "name": "Rusty" }));
    let saved = String::from_utf8(fs::read(sandbox.path("client").join("remote.json")).unwrap()).unwrap();
    assert_eq!(saved, format!("{{\"address\":\"{address}\",\"name\":\"Rusty\"}}"));
}

#[test]
fn leaving_during_a_slow_join_does_not_reopen_the_chat() {
    let sandbox = Sandbox::new("cancel-join");
    let (remote, _) = remote(&sandbox);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let worker = remote.clone();
    let pending = std::thread::spawn(move || worker.join(&addr, "Alex", ""));
    for body in [r#"{"name":"Fixture","id":"abcdef1234567890"}"#, r#"{"token":"example"}"#] {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut input = BufReader::new(&socket);
        let mut size = 0;
        loop {
            let mut line = String::new();
            assert_ne!(input.read_line(&mut line).unwrap(), 0);
            if line.trim().is_empty() {
                break;
            }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                size = n.trim().parse::<usize>().unwrap();
            }
        }
        if size > 0 {
            input.read_exact(&mut vec![0; size]).unwrap();
            remote.leave();
        }
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    }
    assert_eq!(pending.join().unwrap().unwrap_err().message, "Join cancelled.");
    assert!(!remote.status().on);
    assert!(!sandbox.path("client/remote.json").exists());
    assert!(!sandbox.path("client/identities.json").exists());
}

#[test]
fn joining_keeps_the_same_identity_and_a_removed_member_is_told() {
    let run = start("remote-own");
    run.hub.lock().unwrap().set_password("pass word").unwrap();
    let sandbox = Sandbox::new("remote-own-client");
    let (remote, events) = remote(&sandbox);
    let address = format!("localhost:{}", run.port);
    remote.join(&address, "Wanda", "pass word").unwrap();
    let first = remote.snapshot().unwrap().me.id;
    // Join returns before the listener is running. Wait for its first event before
    // testing the server's two overlapping stream subscriptions below.
    wait_for(&events, |e| matches!(e, Event::Members { .. }));
    remote.leave();
    // A new join with another name is still the same person, thanks to the saved recovery code.
    remote.join(&address, "Wanda again", "pass word").unwrap();
    assert_eq!(remote.snapshot().unwrap().me.id, first);
    assert_eq!(remote.status().name, "Wanda");

    // Once the new event stream is open, Wanda hears her own typing like everyone else. (The first join's stream is
    // still open on the server until it times out, so there are two.)
    let deadline = Instant::now() + Duration::from_secs(10);
    while run.server.status().connected < 2 {
        assert!(Instant::now() < deadline, "the event stream opened");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    remote.typing("general").unwrap();
    wait_for(&events, |e| matches!(e, Event::Typing { name, .. } if name == "Wanda"));
    // Kick while the app waits in a poll. (A kick that lands between two polls ends the session with a 401 instead,
    // as in the Electron app: the sign-in is checked before the waiting events.)
    std::thread::sleep(Duration::from_millis(500));
    run.hub.lock().unwrap().kick(&first).unwrap();
    let ended = wait_for(&events, |e| matches!(e, Event::Ended { .. }));
    assert_eq!(ended, Event::Ended { notice: "You were removed from this server.".to_owned() });
    assert!(!remote.status().on);
    assert_eq!(remote.send("general", "still here?").unwrap_err().message, "You are not connected to a server.");
}

#[test]
fn a_dropped_connection_is_noticed_and_picked_up_again() {
    let run = start("remote-drop");
    let sandbox = Sandbox::new("remote-drop-client");
    let (remote, events) = remote(&sandbox);
    remote.join(&format!("127.0.0.1:{}", run.port), "Dot", "").unwrap();
    wait_for(&events, |e| matches!(e, Event::Members { .. }));
    run.server.stop();
    run.server.start(run.port, false).unwrap();
    wait_for(&events, |e| matches!(e, Event::Resync));
    run.hub.lock().unwrap().send(HOST, "general", "after the restart").unwrap();
    wait_for(&events, |e| matches!(e, Event::Message { msg } if msg.text == "after the restart"));
    remote.leave();
}

// ---------------------------------------------------------------------------------------------------------------------
// The internet link, with a stand-in for cloudflared

#[cfg(windows)]
fn fake_cloudflared(sandbox: &Sandbox, script: &str) -> PathBuf {
    let file = sandbox.path("cloudflared-fake.cmd");
    fs::write(&file, format!("@echo off\r\n{script}\r\n")).unwrap();
    file
}

#[cfg(windows)]
#[test]
fn the_internet_link_reports_its_address_and_closes() {
    let sandbox = Sandbox::new("tunnel-ok");
    let bin = fake_cloudflared(
        &sandbox,
        "echo INF Requesting new quick Tunnel on trycloudflare.com... 1>&2\r\necho INF ^|  https://quiet-river-test.trycloudflare.com  ^| 1>&2\r\necho INF Registered tunnel connection connIndex=0 1>&2\r\nping -n 30 127.0.0.1 >nul",
    );
    let closed = Arc::new(Mutex::new(0));
    let counter = closed.clone();
    let tunnel = Tunnel::new(move || *counter.lock().unwrap() += 1);
    let url = tunnel.start(&bin, 7878).unwrap();
    assert_eq!(url, "https://quiet-river-test.trycloudflare.com");
    assert_eq!(tunnel.status().state, tunnel::State::On);
    assert_eq!(tunnel.start(&bin, 7878).unwrap_err(), "The internet link is already starting or open.");
    tunnel.stop();
    assert_eq!(tunnel.status(), tunnel::Status { state: tunnel::State::Off, url: String::new(), error: String::new() });
    assert_eq!(*closed.lock().unwrap(), 1, "the server is told to stop accepting the link's address");
}

#[cfg(windows)]
#[test]
fn a_failing_internet_link_says_why() {
    let sandbox = Sandbox::new("tunnel-fail");
    let bin = fake_cloudflared(&sandbox, "echo ERR failed to request quick Tunnel: no network 1>&2\r\nexit /b 3");
    let tunnel = Tunnel::new(|| {});
    let err = tunnel.start(&bin, 7878).unwrap_err();
    assert_eq!(err, "cloudflared stopped (code 3). ERR failed to request quick Tunnel: no network");
    assert_eq!(tunnel.status().state, tunnel::State::Error);
    assert_eq!(tunnel.status().error, err);
}

#[test]
fn the_internet_link_needs_a_running_server_and_a_password() {
    let sandbox = Sandbox::new("link-rules");
    let chat = Chat::open(sandbox.path("chat"), Protection::none(), vec![sandbox.path("nowhere")]);
    let s = chat.start_link();
    assert_eq!(s.tunnel.error, "Start the server first.");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let s = chat.start_server(i64::from(port), false, true).unwrap();
    assert_eq!(s.port, port);
    assert!(s.server.running);
    assert!(s.tunnel_wanted);
    assert_eq!(s.tunnel.error, "Set a join password first. The internet link is public, so a password is required.");
    assert_eq!(
        chat.set_password("").unwrap_err().message,
        "Close the internet link before removing the password. The link is public, so it needs one."
    );
    let s = chat.stop_link();
    assert_eq!(s.tunnel.state, tunnel::State::Off);
    chat.set_password("").unwrap();
    assert!(chat.pick_tunnel(Path::new(if cfg!(windows) { "C:\\tools\\notepad.exe" } else { "/tools/notepad" })).is_err());
    let s = chat.stop_server();
    assert!(!s.server.running);
    chat.shutdown();
}

// ---------------------------------------------------------------------------------------------------------------------
// Voice

/// A program with Mumble's server's name that is not Mumble: it complains about the options and exits.
#[cfg(windows)]
fn fake_mumble_server(sandbox: &Sandbox) -> PathBuf {
    let dir = sandbox.path("fake-mumble");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("mumble-server.exe");
    let windir = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    fs::copy(windir.join("System32").join("where.exe"), &file).unwrap();
    file
}

#[cfg(windows)]
#[test]
fn a_voice_server_that_stops_right_away_says_so() {
    let sandbox = Sandbox::new("voice-fake");
    let fake = fake_mumble_server(&sandbox);
    let voice = Voice::new(sandbox.path("mumble"), Protection::none(), vec![]);
    voice.pick(Kind::Server, &fake).unwrap();
    assert_eq!(voice.find(Kind::Server), Some(fake.clone()));
    let err = voice.start(40123, false, "").unwrap_err();
    assert!(err.starts_with("The Mumble server stopped right away."), "{err}");
    assert!(!voice.status().running);
    let err = voice.set_owner_password("owner pw").unwrap_err();
    assert!(err.starts_with("Mumble could not set the password (code "), "{err}");
    assert_eq!(voice.set_owner_password("abc").unwrap_err(), "Use 4 to 64 letters, numbers or symbols for the owner password.");
    assert_eq!(voice.start(80, false, "").unwrap_err(), "Choose a port between 1024 and 65535.");
    assert_eq!(voice.pick(Kind::Client, &fake).unwrap_err(), "That is not the right file. Look for mumble.exe.");

    // The choices are saved the same way as the Electron app saves them.
    voice.set_password("talk talk").unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(sandbox.path("mumble").join("mumble.json")).unwrap()).unwrap();
    assert_eq!(saved, json!({ "client": "", "server": fake.to_string_lossy(), "port": 40123, "lan": false, "password": "talk talk" }));
    let again = Voice::new(sandbox.path("mumble"), Protection::none(), vec![]);
    assert!(again.status().has_password);
    assert_eq!(again.status().port, 40123);
}

/// Starts the real Mumble server, when it is installed. Run with `cargo test -- --ignored`.
#[test]
#[ignore = "needs Mumble's server installed"]
fn the_real_mumble_server_starts_and_stops() {
    let sandbox = Sandbox::new("voice-real");
    let voice = Voice::new(sandbox.path("mumble"), Protection::none(), vec![]);
    assert!(voice.find(Kind::Server).is_some(), "mumble-server.exe was not found");
    let port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    voice.start(i64::from(port), false, "voicepw").unwrap();
    let status = voice.status();
    assert!(status.running);
    assert_eq!(status.port, port);
    assert!(status.urls.is_empty(), "this PC only");
    assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());
    assert_eq!(voice.set_password("other").unwrap_err(), "Stop the voice server first, then change the password.");
    voice.stop();
    assert!(!voice.status().running);
    let ini = fs::read_to_string(sandbox.path("mumble").join("server.ini")).unwrap();
    assert!(ini.contains("serverpassword=\"voicepw\"") && ini.contains("host=127.0.0.1"));
    let _ = voice::DEFAULT_PORT;
}
