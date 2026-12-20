//! Beta Chat/VoiceChat: a chat server like Discord that runs from this PC, with optional voice through Mumble.
//!
//! - [`hub`]: the channels, messages and people, saved in `chat/state.json`.
//! - [`server`]: the web server friends connect to, from a browser or from their own copy of the app.
//! - [`tunnel`]: the optional internet link (cloudflared).
//! - [`remote`]: joining a friend's server from this app.
//! - [`voice`]: running Mumble's voice server and opening Mumble.
//!
//! [`Chat`] ties the host's side together, as the Electron app's chat-ipc.js does.

mod http;
pub mod hub;
pub mod remote;
pub mod server;
pub mod tunnel;
pub mod voice;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use hub::{ChatError, ChatResult, Hub};
use server::ChatServer;
use tunnel::Tunnel;

use crate::protect::Protection;

/// Everything the host's settings panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub server_name: String,
    pub host_name: String,
    pub has_password: bool,
    pub port: u16,
    pub lan: bool,
    pub server: server::Status,
    /// The internet link was asked for when the server last started.
    pub tunnel_wanted: bool,
    /// Where cloudflared is, when it was found.
    pub tunnel_bin: Option<PathBuf>,
    pub tunnel: tunnel::Status,
}

/// The host's side of the chat: the hub, its web server and the internet link.
pub struct Chat {
    hub: Arc<Mutex<Hub>>,
    server: ChatServer,
    tunnel: Tunnel,
    dir: PathBuf,
    protection: Protection,
    /// The cloudflared the user chose.
    picked: Mutex<String>,
    /// Folders next to the app where cloudflared may have been put.
    search: Vec<PathBuf>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

impl Chat {
    /// Opens the chat kept in `dir` (the data folder's `chat` folder). `search` lists extra folders to look for
    /// cloudflared in. A thread saves the hub's changes a moment after they happen.
    pub fn open(dir: impl Into<PathBuf>, protection: Protection, search: Vec<PathBuf>) -> Arc<Self> {
        let dir = dir.into();
        let hub = Arc::new(Mutex::new(Hub::open(dir.join("state.json"), protection.clone())));
        let server = ChatServer::new(hub.clone());
        let tunnel = {
            let server = server.clone();
            Tunnel::new(move || server.set_tunnel(None))
        };
        let picked = protection
            .read(&dir.join("tunnel.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v.get("bin").and_then(serde_json::Value::as_str).map(str::to_owned))
            .filter(|bin| tunnel::looks_right(Path::new(bin)))
            .unwrap_or_default();
        let weak: Weak<Mutex<Hub>> = Arc::downgrade(&hub);
        std::thread::spawn(move || {
            while let Some(hub) = weak.upgrade() {
                lock(&hub).flush_due();
                drop(hub);
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        Arc::new(Self { hub, server, tunnel, dir, protection, picked: Mutex::new(picked), search })
    }

    pub fn hub(&self) -> MutexGuard<'_, Hub> {
        lock(&self.hub)
    }

    pub fn server(&self) -> &ChatServer {
        &self.server
    }

    fn find_bin(&self) -> Option<PathBuf> {
        tunnel::find_binary(&lock(&self.picked), &self.search)
    }

    pub fn settings(&self) -> Settings {
        let (server_name, host_name, has_password, net) = {
            let hub = self.hub();
            (hub.server_name().to_owned(), hub.host_name().to_owned(), hub.has_password(), hub.net())
        };
        Settings {
            server_name,
            host_name,
            has_password,
            port: net.port,
            lan: net.lan,
            server: self.server.status(),
            tunnel_wanted: net.tunnel,
            tunnel_bin: self.find_bin(),
            tunnel: self.tunnel.status(),
        }
    }

    /// Renames the server, then the host (as the original does, a refused host name leaves the new server name).
    pub fn set_names(&self, server_name: &str, host_name: &str) -> ChatResult<()> {
        let mut hub = self.hub();
        hub.set_server_name(server_name)?;
        hub.set_host_name(host_name)
    }

    /// Sets the join password, or removes it when `password` is empty. While the internet link is open it cannot be
    /// removed, because the link is public.
    pub fn set_password(&self, password: &str) -> ChatResult<()> {
        if password.is_empty() && self.tunnel.state() != tunnel::State::Off {
            return Err(ChatError::new("Close the internet link before removing the password. The link is public, so it needs one."));
        }
        self.hub().set_password(password)
    }

    /// Opens the internet link. A missing step shows as the link's error; when cloudflared itself fails, the tunnel
    /// has already recorded why.
    fn try_link(&self) {
        let ready = if !self.server.running() {
            Err("Start the server first.")
        } else if !self.hub().has_password() {
            Err("Set a join password first. The internet link is public, so a password is required.")
        } else {
            self.find_bin().ok_or("cloudflared was not found. Follow the setup steps below the internet link switch.")
        };
        match ready {
            Err(message) => self.tunnel.fail(message),
            Ok(bin) => {
                if let Ok(url) = self.tunnel.start(&bin, self.server.port()) {
                    self.server.set_tunnel(Some(&url));
                }
            }
        }
    }

    /// Starts the server, and the internet link with `tunnel`. Waits for the link (up to 45 seconds), so call it off
    /// the window's thread. A link that fails shows its error in the settings; the server still runs.
    pub fn start_server(&self, port: i64, lan: bool, tunnel: bool) -> Result<Settings, String> {
        self.hub().set_net(port, lan, tunnel).map_err(|e| e.message)?;
        self.server.start(port as u16, lan)?;
        if tunnel {
            self.try_link();
        }
        Ok(self.settings())
    }

    pub fn stop_server(&self) -> Settings {
        self.tunnel.stop();
        self.server.stop();
        self.settings()
    }

    /// Opens the internet link for the running server. Waits up to 45 seconds.
    pub fn start_link(&self) -> Settings {
        self.try_link();
        self.settings()
    }

    pub fn stop_link(&self) -> Settings {
        self.tunnel.stop();
        self.settings()
    }

    /// Remembers the cloudflared the user chose.
    pub fn pick_tunnel(&self, file: &Path) -> Result<Settings, String> {
        if !tunnel::looks_right(file) {
            return Err("That file does not look like cloudflared. Its name should start with \"cloudflared\".".to_owned());
        }
        let text = file.to_string_lossy().into_owned();
        *lock(&self.picked) = text.clone();
        let saved = serde_json::json!({ "bin": text }).to_string();
        self.protection.write(&self.dir.join("tunnel.json"), saved.as_bytes()).map_err(|e| format!("Could not save the choice: {e}"))?;
        Ok(self.settings())
    }

    /// Stops everything and saves. Called when the app closes.
    pub fn shutdown(&self) {
        self.tunnel.stop();
        self.server.stop();
        self.hub().flush();
    }
}
