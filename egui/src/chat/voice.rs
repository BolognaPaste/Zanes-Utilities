//! Voice chat through Mumble, a free voice program. The app can run Mumble's server (`mumble-server.exe`) on this PC
//! and open the Mumble program pointed at it. The user installs Mumble; the app never downloads it. Ported from
//! mumble-ipc.js.
//!
//! Mumble needs a readable INI during startup. Database profiles remove it after the server reads it.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::tunnel::no_window;
use crate::protect::Protection;

const READY_TIME: Duration = Duration::from_secs(10);
pub const DEFAULT_PORT: u16 = 64738;
const PASSWORD_HINT: &str = "The voice password can use letters, numbers and symbols, but not quotes or backslashes (max 64 characters).";
const NO_SERVER: &str = "The Mumble server (mumble-server.exe) was not found. Follow the setup steps in the voice section.";
const NO_CLIENT: &str = "The Mumble program (mumble.exe) was not found. Follow the setup steps in the voice section.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Client,
    Server,
}

impl Kind {
    fn names(self) -> &'static [&'static str] {
        match self {
            Self::Client => &["mumble.exe"],
            Self::Server => &["mumble-server.exe", "murmur.exe"],
        }
    }

    fn folder(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Server => "server",
        }
    }

    /// The file a user looks for when choosing it.
    pub fn file_name(self) -> &'static str {
        self.names()[0]
    }
}

/// True when a chosen file has the right name for its part of Mumble.
pub fn looks_right(kind: Kind, file: &Path) -> bool {
    let Some(name) = file.file_name().and_then(|n| n.to_str()) else { return false };
    file.is_absolute() && kind.names().iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// Mumble's server reads the password from its settings file between double quotes, so quotes and backslashes are
/// not allowed.
pub fn password_ok(password: &str) -> bool {
    (1..=64).contains(&password.len()) && password.bytes().all(|b| (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\')
}

/// The name used in the `mumble://` address: letters, digits, `_`, space, `.` and `-`.
pub fn clean_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ' ' | '.' | '-')).collect();
    let cut: String = kept.trim().chars().take(24).collect();
    if cut.is_empty() { "host".to_owned() } else { cut }
}

/// What `mumble/mumble.json` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Config {
    client: String,
    server: String,
    port: u16,
    lan: bool,
    password: String,
}

impl Default for Config {
    fn default() -> Self {
        Self { client: String::new(), server: String::new(), port: DEFAULT_PORT, lan: false, password: String::new() }
    }
}

/// What the settings panel shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub client: Option<PathBuf>,
    pub server: Option<PathBuf>,
    pub running: bool,
    pub port: u16,
    pub lan: bool,
    pub has_password: bool,
    /// `mumble://` addresses friends on the network join with.
    pub urls: Vec<String>,
    pub error: String,
}

struct ServerIni {
    path: PathBuf,
    temporary: bool,
}
impl Drop for ServerIni {
    fn drop(&mut self) {
        if self.temporary {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

struct Running {
    child: Arc<Mutex<Child>>,
    port: u16,
    lan: bool,
}

struct State {
    cfg: Config,
    /// The server, once it answers.
    running: Option<Running>,
    /// The server while it starts.
    starting: Option<Arc<Mutex<Child>>>,
    error: String,
    tail: Arc<Mutex<Vec<String>>>,
}

/// Voice chat. Cheap to clone; clones share it.
#[derive(Clone)]
pub struct Voice {
    dir: PathBuf,
    protection: Protection,
    /// Folders next to the app where Mumble may have been put.
    roots: Vec<PathBuf>,
    state: Arc<Mutex<State>>,
}

impl Voice {
    /// `dir` is the data folder's `mumble` folder; `roots` are extra folders to look for Mumble in.
    pub fn new(dir: impl Into<PathBuf>, protection: Protection, roots: Vec<PathBuf>) -> Self {
        let dir = dir.into();
        let mut cfg = Config::default();
        if let Some(saved) =
            protection.read(&dir.join("mumble.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        {
            let text = |key: &str| saved.get(key).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            let (client, server) = (text("client"), text("server"));
            if looks_right(Kind::Client, Path::new(&client)) {
                cfg.client = client;
            }
            if looks_right(Kind::Server, Path::new(&server)) {
                cfg.server = server;
            }
            if let Some(port) =
                saved.get("port").and_then(serde_json::Value::as_f64).filter(|p| p.fract() == 0.0 && (1024.0..=65535.0).contains(p))
            {
                cfg.port = port as u16;
            }
            cfg.lan = super::hub::truthy(saved.get("lan"));
            let password = text("password");
            if password_ok(&password) {
                cfg.password = password;
            }
        }
        let state = State { cfg, running: None, starting: None, error: String::new(), tail: Arc::default() };
        let voice = Self { dir, protection, roots, state: Arc::new(Mutex::new(state)) };
        // Retire only an exact copy of the INI generated by the previous native app.
        if voice.protection.is_database() && voice.protection.status().on {
            let ini = voice.dir.join("server.ini");
            let state = voice.lock();
            let cfg = &state.cfg;
            if std::fs::read_to_string(&ini).is_ok_and(|s| s == voice.ini(cfg.port, cfg.lan, &cfg.password)) {
                let _ = std::fs::remove_file(ini);
            }
        }
        voice
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, cfg: &Config) -> Result<(), String> {
        let text = serde_json::to_string(cfg).map_err(|e| e.to_string())?;
        self.protection
            .write(&self.dir.join("mumble.json"), text.as_bytes())
            .map_err(|e| format!("The voice settings could not be saved: {e}"))
    }

    /// Finds a part of Mumble: the file the user chose, then the folders next to the app, then Mumble's install folder.
    pub fn find(&self, kind: Kind) -> Option<PathBuf> {
        let saved = {
            let state = self.lock();
            match kind {
                Kind::Client => state.cfg.client.clone(),
                Kind::Server => state.cfg.server.clone(),
            }
        };
        let saved = PathBuf::from(saved);
        if looks_right(kind, &saved) && saved.is_file() {
            return Some(saved);
        }
        let mut roots = self.roots.clone();
        roots.push(self.dir.clone());
        for var in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(pf) = std::env::var_os(var) {
                roots.push(PathBuf::from(pf).join("Mumble"));
            }
        }
        roots
            .iter()
            .flat_map(|root| [root.clone(), root.join(kind.folder())])
            .flat_map(|dir| kind.names().iter().map(move |name| dir.join(name)))
            .find(|file| file.is_file())
    }

    pub fn status(&self) -> Status {
        let (client, server) = (self.find(Kind::Client), self.find(Kind::Server));
        let mut state = self.lock();
        // Notice a server that ended by itself.
        if let Some(run) = &state.running {
            let ended = match run.child.lock().unwrap_or_else(|p| p.into_inner()).try_wait() {
                Ok(None) => None,
                Ok(Some(status)) => Some(status.code()),
                Err(_) => Some(None),
            };
            if let Some(code) = ended {
                let code = code.map_or_else(|| "none".to_owned(), |c| c.to_string());
                state.error = format!("The Mumble server stopped (code {code}).");
                state.running = None;
            }
        }
        let (running, port, lan) = match &state.running {
            Some(run) => (true, run.port, run.lan),
            None => (false, state.cfg.port, state.cfg.lan),
        };
        let urls = if running && lan {
            super::server::lan_addresses().into_iter().map(|ip| format!("mumble://{ip}:{port}/")).collect()
        } else {
            Vec::new()
        };
        Status { client, server, running, port, lan, has_password: !state.cfg.password.is_empty(), urls, error: state.error.clone() }
    }

    /// Remembers the file the user chose for a part of Mumble.
    pub fn pick(&self, kind: Kind, file: &Path) -> Result<(), String> {
        if !looks_right(kind, file) {
            return Err(format!("That is not the right file. Look for {}.", kind.file_name()));
        }
        let mut state = self.lock();
        let text = file.to_string_lossy().into_owned();
        match kind {
            Kind::Client => state.cfg.client = text,
            Kind::Server => state.cfg.server = text,
        }
        let cfg = state.cfg.clone();
        drop(state);
        self.save(&cfg)
    }

    /// Sets the voice password, or removes it when `password` is empty.
    pub fn set_password(&self, password: &str) -> Result<(), String> {
        let mut state = self.lock();
        if state.running.is_some() {
            return Err("Stop the voice server first, then change the password.".to_owned());
        }
        if !password.is_empty() && !password_ok(password) {
            return Err(PASSWORD_HINT.to_owned());
        }
        state.cfg.password = password.to_owned();
        let cfg = state.cfg.clone();
        drop(state);
        self.save(&cfg)
    }

    fn ini(&self, port: u16, lan: bool, password: &str) -> String {
        let slashes = |p: PathBuf| p.to_string_lossy().replace('\\', "/");
        let mut lines = vec![
            format!("database={}", slashes(self.dir.join("mumble-server.sqlite"))),
            format!("logfile={}", slashes(self.dir.join("mumble-server.log"))),
            format!("port={port}"),
        ];
        if !lan {
            lines.push("host=127.0.0.1".to_owned());
        }
        if !password.is_empty() {
            lines.push(format!("serverpassword=\"{password}\""));
        }
        lines.extend([
            "users=20".to_owned(),
            "registerName=\"Zane's Utilities\"".to_owned(),
            "welcometext=\"Welcome to the voice chat.\"".to_owned(),
        ]);
        lines.join("\n") + "\n"
    }

    fn write_ini(&self, port: u16, lan: bool, password: &str) -> Result<ServerIni, String> {
        use std::io::Write;
        let temporary = self.protection.is_database();
        let path = if temporary {
            self.dir.join(format!("server-{}.ini", crate::store::random_hex(16).map_err(|e| e.to_string())?))
        } else {
            self.dir.join("server.ini")
        };
        let error = |e| format!("Could not write the voice settings. {e}");
        std::fs::create_dir_all(&self.dir).map_err(error)?;
        let mut file =
            std::fs::OpenOptions::new().write(true).create(true).create_new(temporary).truncate(true).open(&path).map_err(error)?;
        let ini = ServerIni { path, temporary };
        file.write_all(self.ini(port, lan, password).as_bytes()).map_err(error)?;
        Ok(ini)
    }

    /// Starts the voice server and waits (up to 10 seconds) until it answers. A non-empty `password` replaces the saved
    /// one first.
    pub fn start(&self, port: i64, lan: bool, password: &str) -> Result<(), String> {
        {
            let state = self.lock();
            if state.running.is_some() || state.starting.is_some() {
                return Err("The Mumble server is already running.".to_owned());
            }
        }
        if !(1024..=65535).contains(&port) {
            return Err("Choose a port between 1024 and 65535.".to_owned());
        }
        let port = port as u16;
        if !password.is_empty() && !password_ok(password) {
            return Err(PASSWORD_HINT.to_owned());
        }
        let bin = self.find(Kind::Server).ok_or_else(|| NO_SERVER.to_owned())?;
        let (cfg, tail) = {
            let mut state = self.lock();
            if !password.is_empty() {
                state.cfg.password = password.to_owned();
            }
            state.cfg.port = port;
            state.cfg.lan = lan;
            state.error.clear();
            state.tail.lock().unwrap_or_else(|p| p.into_inner()).clear();
            (state.cfg.clone(), state.tail.clone())
        };
        let ini = self.write_ini(port, lan, &cfg.password)?;
        self.save(&cfg)?;
        let mut command = Command::new(&bin);
        command.arg("-ini").arg(&ini.path).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(dir) = bin.parent() {
            command.current_dir(dir);
        }
        let mut child = no_window(&mut command).spawn().map_err(|e| {
            let message = format!("The Mumble server could not be started: {e}");
            self.lock().error = message.clone();
            message
        })?;
        for output in
            [child.stdout.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|o| Box::new(o) as _)]
                .into_iter()
                .flatten()
        {
            let tail = tail.clone();
            std::thread::spawn(move || keep_tail(output, &tail, 15, 200));
        }
        let child = Arc::new(Mutex::new(child));
        self.lock().starting = Some(child.clone());

        let ready = wait_ready(&child, port, &tail);
        let mut state = self.lock();
        let still_mine = state.starting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &child));
        state.starting = None;
        match ready {
            Ok(()) if still_mine => {
                state.running = Some(Running { child, port, lan });
                Ok(())
            }
            Ok(()) => Err("The Mumble server was stopped.".to_owned()),
            Err(message) => {
                state.error = message.clone();
                drop(state);
                kill(&child);
                Err(message)
            }
        }
    }

    /// Stops the voice server.
    pub fn stop(&self) {
        let mut state = self.lock();
        let run = state.running.take().map(|run| run.child);
        let starting = state.starting.take();
        state.error.clear();
        drop(state);
        for child in run.into_iter().chain(starting) {
            kill(&child);
        }
    }

    /// Opens the Mumble program; while the server runs it connects to it as `name`.
    pub fn open(&self, name: &str) -> Result<(), String> {
        let bin = self.find(Kind::Client).ok_or_else(|| NO_CLIENT.to_owned())?;
        let port = self.lock().running.as_ref().map(|run| run.port);
        let mut command = Command::new(&bin);
        if let Some(port) = port {
            command.arg(format!("mumble://{}@127.0.0.1:{port}/", clean_name(name).replace(' ', "%20")));
        }
        if let Some(dir) = bin.parent() {
            command.current_dir(dir);
        }
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // The program keeps running on its own; it is not closed with the app.
        command.spawn().map(drop).map_err(|e| format!("Mumble could not be opened: {e}"))
    }

    /// Sets the password of Mumble's owner account (SuperUser). The server must be stopped.
    pub fn set_owner_password(&self, password: &str) -> Result<(), String> {
        let cfg = {
            let state = self.lock();
            if state.running.is_some() || state.starting.is_some() {
                return Err("Stop the voice server first, then set the owner password.".to_owned());
            }
            state.cfg.clone()
        };
        if !(4..=64).contains(&password.len()) || !password.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            return Err("Use 4 to 64 letters, numbers or symbols for the owner password.".to_owned());
        }
        let bin = self.find(Kind::Server).ok_or_else(|| NO_SERVER.to_owned())?;
        let ini = self.write_ini(cfg.port, cfg.lan, "")?;
        let mut command = Command::new(&bin);
        command.arg("-ini").arg(&ini.path).arg("-supw").arg(password).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(dir) = bin.parent() {
            command.current_dir(dir);
        }
        let mut child = no_window(&mut command).spawn().map_err(|e| format!("Could not run the Mumble server: {e}"))?;
        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        for output in
            [child.stdout.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|o| Box::new(o) as _)]
                .into_iter()
                .flatten()
        {
            let lines = lines.clone();
            std::thread::spawn(move || keep_tail(output, &lines, 200, 200));
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => {
                    let last = lines.lock().unwrap_or_else(|p| p.into_inner()).last().map(|l| format!(" {l}")).unwrap_or_default();
                    let code = status.code().map_or_else(|| "none".to_owned(), |c| c.to_string());
                    return Err(format!("Mumble could not set the password (code {code}).{last}"));
                }
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
                Ok(None) => {
                    let _ = child.kill();
                    return Err("Mumble did not answer in time.".to_owned());
                }
                Err(e) => return Err(format!("Could not run the Mumble server: {e}")),
            }
        }
    }
}

fn kill(child: &Mutex<Child>) {
    let mut child = child.lock().unwrap_or_else(|p| p.into_inner());
    let _ = child.kill();
    let _ = child.wait();
}

/// Keeps the last `keep` lines a program prints, each cut to `width` characters.
fn keep_tail(mut output: Box<dyn std::io::Read + Send>, tail: &Mutex<Vec<String>>, keep: usize, width: usize) {
    let mut buf = [0u8; 4096];
    loop {
        let n = match output.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        let mut tail = tail.lock().unwrap_or_else(|p| p.into_inner());
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            tail.push(line.chars().take(width).collect());
            if tail.len() > keep {
                tail.remove(0);
            }
        }
    }
}

/// Waits until the server accepts connections on `port`, or ends, or 10 seconds pass.
fn wait_ready(child: &Mutex<Child>, port: u16, tail: &Mutex<Vec<String>>) -> Result<(), String> {
    let started = Instant::now();
    let gone = || -> bool { child.lock().unwrap_or_else(|p| p.into_inner()).try_wait().map_or(true, |s| s.is_some()) };
    let gone_error = || {
        let last = tail.lock().unwrap_or_else(|p| p.into_inner()).last().cloned();
        match last {
            Some(line) => format!("The Mumble server stopped right away. {line}"),
            None => format!("The Mumble server stopped right away. Is port {port} already in use?"),
        }
    };
    std::thread::sleep(Duration::from_millis(600));
    loop {
        if gone() {
            return Err(gone_error());
        }
        if started.elapsed() > READY_TIME {
            return Err("The Mumble server did not start in time.".to_owned());
        }
        if TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(1)).is_ok() {
            std::thread::sleep(Duration::from_millis(400));
            return if gone() { Err(gone_error()) } else { Ok(()) };
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_passwords_cannot_break_the_settings_file() {
        assert!(password_ok("letters 123 !#$"));
        assert!(!password_ok(""));
        assert!(!password_ok("with \"quote\""));
        assert!(!password_ok("back\\slash"));
        assert!(!password_ok(&"x".repeat(65)));
        assert!(!password_ok("caf\u{e9}"));
    }

    #[test]
    fn names_in_the_address_are_cleaned() {
        assert_eq!(clean_name("  Zane's PC!  "), "Zanes PC");
        assert_eq!(clean_name("<>"), "host");
        assert_eq!(clean_name(&"a".repeat(40)).len(), 24);
    }

    #[test]
    fn the_settings_file_matches_the_original() {
        let dir = std::env::temp_dir().join(format!("zu-voice-ini-{}", std::process::id()));
        let voice = Voice::new(&dir, Protection::none(), Vec::new());
        let ini = voice.ini(64738, false, "pw");
        let base = dir.to_string_lossy().replace('\\', "/");
        assert_eq!(
            ini,
            format!(
                "database={base}/mumble-server.sqlite\nlogfile={base}/mumble-server.log\nport=64738\nhost=127.0.0.1\nserverpassword=\"pw\"\nusers=20\nregisterName=\"Zane's Utilities\"\nwelcometext=\"Welcome to the voice chat.\"\n"
            )
        );
        assert!(!voice.ini(1234, true, "").contains("host="));
    }
}
