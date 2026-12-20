//! The internet link: Cloudflare's free quick tunnel (`cloudflared`), which gives the chat server a public
//! `https://….trycloudflare.com` address with no router settings. The user supplies cloudflared; the app never
//! downloads it. Ported from chat-tunnel.js.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const READY_TIME: Duration = Duration::from_secs(45);
/// Once the address is printed, how long to wait for cloudflared to say the link is registered.
const GRACE_TIME: Duration = Duration::from_secs(15);
const NAMES: [&str; 1] = [if cfg!(windows) { "cloudflared.exe" } else { "cloudflared" }];

/// Keeps a started program from opening a console window.
pub(crate) fn no_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Finds cloudflared: the file the user chose, then the given folders, then the folders on the PATH.
pub fn find_binary(saved: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let saved = Path::new(saved);
    if !saved.as_os_str().is_empty() && saved.is_absolute() && saved.is_file() {
        return Some(saved.to_path_buf());
    }
    let path_dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).filter(|d| !d.as_os_str().is_empty()).collect::<Vec<_>>());
    dirs.iter().chain(path_dirs.iter().flatten()).flat_map(|dir| NAMES.iter().map(move |name| dir.join(name))).find(|file| file.is_file())
}

/// True when a chosen file is named like cloudflared.
pub fn looks_right(file: &Path) -> bool {
    let Some(name) = file.file_name().and_then(|n| n.to_str()) else { return false };
    let lower = name.to_ascii_lowercase();
    file.is_absolute() && lower.starts_with("cloudflared") && (!cfg!(windows) || lower.ends_with(".exe"))
}

/// The quick tunnel's address in a line of cloudflared's output.
pub fn find_url(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(start) = rest.find("https://") {
        let after = &rest[start + 8..];
        let label: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        if !label.is_empty() && after[label.len()..].starts_with(".trycloudflare.com") && label != "api" {
            return Some(format!("https://{label}.trycloudflare.com"));
        }
        rest = after;
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    Starting,
    On,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub url: String,
    pub error: String,
}

/// One run of cloudflared.
struct Run {
    child: Mutex<Child>,
    /// Set when the app ended it on purpose.
    stopped: std::sync::atomic::AtomicBool,
    /// The last lines it printed, for error messages.
    tail: Mutex<Vec<String>>,
}

impl Run {
    fn kill(&self) {
        self.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }

    fn stopped(&self) -> bool {
        self.stopped.load(std::sync::atomic::Ordering::SeqCst)
    }
}

struct Shared {
    state: State,
    url: String,
    error: String,
    run: Option<Arc<Run>>,
}

type OnClose = Arc<dyn Fn() + Send + Sync>;

/// The internet link. Cheap to clone; clones share it.
#[derive(Clone)]
pub struct Tunnel {
    shared: Arc<Mutex<Shared>>,
    /// Called when an open (or opening) link closes, so the server stops accepting its address.
    on_close: OnClose,
}

enum Note {
    Line(String),
    Exit(Option<i32>),
}

impl Tunnel {
    pub fn new(on_close: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Shared { state: State::Off, url: String::new(), error: String::new(), run: None };
        Self { shared: Arc::new(Mutex::new(shared)), on_close: Arc::new(on_close) }
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn state(&self) -> State {
        self.lock().state
    }

    pub fn status(&self) -> Status {
        let s = self.lock();
        Status { state: s.state, url: s.url.clone(), error: s.error.clone() }
    }

    /// Shows an error without starting anything.
    pub fn fail(&self, message: &str) {
        let mut s = self.lock();
        s.state = State::Error;
        s.error = message.to_owned();
        s.url.clear();
    }

    /// Starts cloudflared for the server on `port` and waits (up to 45 seconds) for its public address.
    pub fn start(&self, bin: &Path, port: u16) -> Result<String, String> {
        let (notes, inbox) = mpsc::channel();
        let run = {
            let mut s = self.lock();
            if s.run.is_some() {
                return Err("The internet link is already starting or open.".to_owned());
            }
            s.state = State::Starting;
            s.url.clear();
            s.error.clear();
            let mut command = Command::new(bin);
            command
                .args(["tunnel", "--no-autoupdate", "--url", &format!("http://127.0.0.1:{port}")])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = match no_window(&mut command).spawn() {
                Ok(child) => child,
                Err(err) => {
                    let message = if err.kind() == std::io::ErrorKind::NotFound {
                        "cloudflared could not be started (file not found).".to_owned()
                    } else {
                        format!("cloudflared could not be started: {err}")
                    };
                    s.state = State::Error;
                    s.error = message.clone();
                    return Err(message);
                }
            };
            let outputs: Vec<Box<dyn Read + Send>> = [
                child.stdout.take().map(|o| Box::new(o) as Box<dyn Read + Send>),
                child.stderr.take().map(|o| Box::new(o) as Box<dyn Read + Send>),
            ]
            .into_iter()
            .flatten()
            .collect();
            let run = Arc::new(Run { child: Mutex::new(child), stopped: Default::default(), tail: Mutex::default() });
            for output in outputs {
                let (run, notes) = (run.clone(), notes.clone());
                std::thread::spawn(move || read_lines(output, &run, &notes));
            }
            s.run = Some(run.clone());
            run
        };
        // Watches for cloudflared ending, whether it is starting or already open.
        {
            let (run, tunnel) = (run.clone(), self.clone());
            std::thread::spawn(move || tunnel.watch(&run, &notes));
        }

        let started = Instant::now();
        let mut found: Option<(String, Instant)> = None;
        loop {
            if run.stopped() {
                return Err("The internet link was closed.".to_owned());
            }
            let limit = started + READY_TIME;
            let wait_until = found.as_ref().map_or(limit, |(_, at)| (*at + GRACE_TIME).min(limit));
            let left = wait_until.saturating_duration_since(Instant::now());
            match inbox.recv_timeout(left.max(Duration::from_millis(1))) {
                Ok(Note::Line(line)) => {
                    if found.is_none()
                        && let Some(url) = find_url(&line)
                    {
                        found = Some((url, Instant::now()));
                    }
                    if found.is_some() && line.to_ascii_lowercase().contains("registered tunnel connection") {
                        return Ok(self.opened(&run, found.map(|(url, _)| url).unwrap_or_default()));
                    }
                }
                Ok(Note::Exit(code)) => {
                    if run.stopped() {
                        return Err("The internet link was closed.".to_owned());
                    }
                    let hint = run
                        .tail
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .iter()
                        .rev()
                        .find(|line| {
                            let l = line.to_ascii_lowercase();
                            line.contains("ERR") || l.contains("error") || l.contains("failed")
                        })
                        .map(|line| format!(" {line}"))
                        .unwrap_or_default();
                    let code = code.map_or_else(|| "none".to_owned(), |c| c.to_string());
                    return Err(self.failed(&run, format!("cloudflared stopped (code {code}).{hint}")));
                }
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                    if run.stopped() {
                        return Err("The internet link was closed.".to_owned());
                    }
                    if let Some((url, at)) = &found
                        && at.elapsed() >= GRACE_TIME
                    {
                        return Ok(self.opened(&run, url.clone()));
                    }
                    if started.elapsed() >= READY_TIME {
                        return Err(self.failed(
                            &run,
                            "The internet link did not come up in time. Check your internet connection and try again.".to_owned(),
                        ));
                    }
                }
            }
        }
    }

    fn opened(&self, run: &Arc<Run>, url: String) -> String {
        let mut s = self.lock();
        if s.run.as_ref().is_some_and(|r| Arc::ptr_eq(r, run)) {
            s.state = State::On;
            s.url = url.clone();
        }
        url
    }

    fn failed(&self, run: &Arc<Run>, message: String) -> String {
        let mut s = self.lock();
        if s.run.as_ref().is_some_and(|r| Arc::ptr_eq(r, run)) {
            s.state = State::Error;
            s.error = message.clone();
            s.url.clear();
            s.run = None;
        }
        drop(s);
        run.kill();
        message
    }

    /// Waits for this run of cloudflared to end. If it ends by itself while the link is open, the link shows an error.
    fn watch(&self, run: &Arc<Run>, notes: &mpsc::Sender<Note>) {
        let code = loop {
            let status = run.child.lock().unwrap_or_else(|p| p.into_inner()).try_wait();
            match status {
                Ok(Some(status)) => break status.code(),
                Ok(None) => std::thread::sleep(Duration::from_millis(150)),
                Err(_) => break None,
            }
        };
        if run.stopped() {
            let _ = notes.send(Note::Exit(code));
            return;
        }
        let mut s = self.lock();
        let mine = s.run.as_ref().is_some_and(|r| Arc::ptr_eq(r, run));
        if mine && s.state == State::On {
            s.run = None;
            s.state = State::Error;
            s.error = "The internet link closed unexpectedly.".to_owned();
            s.url.clear();
            drop(s);
            (self.on_close)();
            return;
        }
        if mine && s.state != State::Starting {
            s.run = None;
        }
        drop(s);
        let _ = notes.send(Note::Exit(code));
    }

    /// Closes the link.
    pub fn stop(&self) {
        let mut s = self.lock();
        let had = matches!(s.state, State::On | State::Starting);
        let run = s.run.take();
        s.state = State::Off;
        s.url.clear();
        s.error.clear();
        drop(s);
        if let Some(run) = run {
            run.kill();
        }
        if had {
            (self.on_close)();
        }
    }
}

/// Collects cloudflared's output line by line: kept for error messages and passed on to the start-up check. Keeps
/// reading to the end, so cloudflared never blocks on a full pipe.
fn read_lines(mut output: Box<dyn Read + Send>, run: &Run, notes: &mpsc::Sender<Note>) {
    let mut buf = [0u8; 4096];
    let mut pending = Vec::new();
    loop {
        let n = match output.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        pending.extend_from_slice(&buf[..n]);
        while let Some(end) = pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            take_line(&String::from_utf8_lossy(&line), run, notes);
        }
    }
    if !pending.is_empty() {
        take_line(&String::from_utf8_lossy(&pending), run, notes);
    }
}

fn take_line(line: &str, run: &Run, notes: &mpsc::Sender<Note>) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let mut tail = run.tail.lock().unwrap_or_else(|p| p.into_inner());
    tail.push(line.chars().take(300).collect());
    if tail.len() > 25 {
        tail.remove(0);
    }
    drop(tail);
    let _ = notes.send(Note::Line(line.to_owned()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quick_tunnel_address_is_found() {
        let line = "2026-01-01T00:00:00Z INF |  https://some-words-here.trycloudflare.com  |";
        assert_eq!(find_url(line).as_deref(), Some("https://some-words-here.trycloudflare.com"));
        assert_eq!(
            find_url("see https://api.trycloudflare.com and HTTPS://Bright-Fox.TryCloudflare.com").as_deref(),
            Some("https://bright-fox.trycloudflare.com")
        );
        assert_eq!(find_url("https://example.com"), None);
    }

    #[test]
    fn only_files_named_like_cloudflared_are_accepted() {
        let root = if cfg!(windows) { "C:\\tools\\" } else { "/tools/" };
        assert!(looks_right(Path::new(&format!("{root}cloudflared-windows-amd64.exe"))));
        assert!(!looks_right(Path::new(&format!("{root}notepad.exe"))));
        assert!(!looks_right(Path::new("cloudflared.exe")));
    }
}
