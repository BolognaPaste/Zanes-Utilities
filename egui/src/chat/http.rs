//! A small HTTP/1.1 server for the chat: one thread per connection, keep-alive, bodies with a Content-Length, and a
//! stop that closes every open connection at once (as Node's `closeAllConnections` does), so browsers and apps
//! notice straight away instead of waiting on a connection nobody serves any more.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// How long a client gets to send a request's head, and how long a kept-alive connection may sit idle.
const HEAD_TIME: Duration = Duration::from_secs(15);
const MAX_HEAD: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 400;

pub struct Request {
    pub method: String,
    /// The request target: path and query.
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// The body, at most `max_body + 1` bytes (one more than allowed shows it was too long).
    pub body: Vec<u8>,
    pub remote: SocketAddr,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
    /// Close the connection after this response.
    pub close: bool,
}

type Handler = Arc<dyn Fn(&Request) -> Response + Send + Sync>;

struct Shared {
    stop: AtomicBool,
    next: AtomicU64,
    /// Every open connection, so a stop can close them.
    open: Mutex<HashMap<u64, TcpStream>>,
}

impl Shared {
    fn open(&self) -> MutexGuard<'_, HashMap<u64, TcpStream>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// A running server. Dropping it does not stop it; call `stop`.
pub struct Server {
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
    addr: SocketAddr,
}

impl Server {
    /// Serves `listener` with `handler`. Request bodies longer than `max_body` are cut there.
    pub fn start(
        listener: TcpListener,
        max_body: usize,
        handler: impl Fn(&Request) -> Response + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared { stop: AtomicBool::new(false), next: AtomicU64::new(1), open: Mutex::new(HashMap::new()) });
        let handler: Handler = Arc::new(handler);
        let accept = {
            let shared = shared.clone();
            std::thread::Builder::new().name("chat-accept".to_owned()).spawn(move || {
                for stream in listener.incoming() {
                    if shared.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    if shared.open().len() >= MAX_CONNECTIONS {
                        let _ = stream.shutdown(Shutdown::Both);
                        continue;
                    }
                    let (shared, handler) = (shared.clone(), handler.clone());
                    let _ =
                        std::thread::Builder::new().name("chat-conn".to_owned()).spawn(move || serve(stream, &shared, &handler, max_body));
                }
            })?
        };
        Ok(Self { shared, accept: Some(accept), addr })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Stops listening and closes every open connection.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop: it is waiting for a connection.
        let me = SocketAddr::from(([127, 0, 0, 1], self.addr.port()));
        let _ = TcpStream::connect_timeout(&me, Duration::from_millis(500));
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
        for (_, stream) in self.shared.open().drain() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// Serves one connection until it closes.
fn serve(mut stream: TcpStream, shared: &Shared, handler: &Handler, max_body: usize) {
    let Ok(remote) = stream.peer_addr() else { return };
    let id = shared.next.fetch_add(1, Ordering::SeqCst);
    match stream.try_clone() {
        Ok(copy) => {
            shared.open().insert(id, copy);
        }
        Err(_) => return,
    }
    // A stop may have come between accepting and registering.
    if !shared.stop.load(Ordering::SeqCst) {
        let _ = stream.set_read_timeout(Some(HEAD_TIME));
        let _ = stream.set_nodelay(true);
        let mut buf: Vec<u8> = Vec::new();
        while let Some(request) = read_request(&mut stream, &mut buf, remote, max_body) {
            let (request, keep_alive) = match request {
                Ok(pair) => pair,
                Err(status) => {
                    let _ =
                        write_response(&mut stream, &Response { status, headers: Vec::new(), body: Vec::new(), close: true }, false, false);
                    break;
                }
            };
            let response = handler(&request);
            let keep = keep_alive && !response.close && !shared.stop.load(Ordering::SeqCst);
            if write_response(&mut stream, &response, keep, request.method == "HEAD").is_err() || !keep {
                break;
            }
        }
    }
    shared.open().remove(&id);
    let _ = stream.shutdown(Shutdown::Both);
}

/// Reads one request. `None` when the connection closed or went quiet; `Some(Err(status))` for a bad request.
fn read_request(stream: &mut TcpStream, buf: &mut Vec<u8>, remote: SocketAddr, max_body: usize) -> Option<Result<(Request, bool), u16>> {
    let mut chunk = [0u8; 4096];
    let (head_len, method, url, headers, version) = loop {
        let mut slots = [httparse::EMPTY_HEADER; 64];
        let mut parsed = httparse::Request::new(&mut slots);
        match parsed.parse(buf) {
            Ok(httparse::Status::Complete(len)) => {
                let headers =
                    parsed.headers.iter().map(|h| (h.name.to_owned(), String::from_utf8_lossy(h.value).into_owned())).collect::<Vec<_>>();
                break (
                    len,
                    parsed.method.unwrap_or_default().to_owned(),
                    parsed.path.unwrap_or_default().to_owned(),
                    headers,
                    parsed.version.unwrap_or(1),
                );
            }
            Ok(httparse::Status::Partial) => {}
            Err(httparse::Error::TooManyHeaders) => return Some(Err(431)),
            Err(_) => return Some(Err(400)),
        }
        if buf.len() > MAX_HEAD {
            return Some(Err(431));
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    };
    let find = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_ascii_lowercase());
    if find("Transfer-Encoding").is_some() {
        return Some(Err(411));
    }
    let length = match find("Content-Length") {
        None => 0,
        Some(v) => match v.parse::<usize>() {
            Ok(n) => n,
            Err(_) => return Some(Err(400)),
        },
    };
    let connection = find("Connection").unwrap_or_default();
    let keep_alive = if version == 0 { connection.contains("keep-alive") } else { !connection.contains("close") };
    if length > 0 && find("Expect").is_some_and(|e| e == "100-continue") {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    buf.drain(..head_len);
    // Read the body, keeping at most one byte more than allowed; the rest of a body that is too long is not read,
    // and the connection is closed after the answer.
    let wanted = length.min(max_body + 1);
    while buf.len() < wanted {
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    let body: Vec<u8> = buf.drain(..wanted).collect();
    let keep_alive = keep_alive && length <= max_body;
    Some(Ok((Request { method, url, headers, body, remote }, keep_alive)))
}

fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        410 => "Gone",
        411 => "Length Required",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    }
}

fn write_response(stream: &mut TcpStream, response: &Response, keep_alive: bool, head_only: bool) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", response.status, reason(response.status));
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
    head.push_str(if keep_alive { "Connection: keep-alive\r\nKeep-Alive: timeout=15\r\n\r\n" } else { "Connection: close\r\n\r\n" });
    let mut out = head.into_bytes();
    if !head_only {
        out.extend_from_slice(&response.body);
    }
    stream.write_all(&out)?;
    stream.flush()
}
