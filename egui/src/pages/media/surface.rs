//! WebView2 renders Jellyfin or a private local video document. The local protocol
//! has exactly one movie and never interprets a request path as a filesystem path.
use eframe::egui;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
};
use url::Url;
use wry::{
    WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
    http::{Request, Response},
};

pub(super) fn server(input: &str) -> Option<String> {
    let raw = input.trim();
    if raw.is_empty() || raw.contains('\\') || raw.starts_with('/') || raw.chars().any(char::is_control) {
        return None;
    }
    let mut url = if raw.contains("://") { Url::parse(raw) } else { Url::parse(&format!("http://{raw}")) }.ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    let path = url.path();
    let mut end = path.len();
    for (start, _) in path.match_indices('/') {
        if path[start + 1..].split('/').next()?.eq_ignore_ascii_case("web") {
            end = start;
            break;
        }
    }
    Some(format!("{}{}", &url[..url::Position::BeforePath], path[..end].trim_end_matches('/')))
}

const PLAYER: &str = r#"<!doctype html><meta charset=utf-8>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; media-src 'self'; style-src 'unsafe-inline'; script-src 'unsafe-inline'">
<style>body{margin:0;background:#050914}video{width:100vw;height:100vh;display:block}</style>
<video controls autoplay playsinline controlslist="nodownload nofullscreen" disablepictureinpicture></video>
<script>
const v=document.querySelector('video'), send=m=>window.ipc.postMessage(m);
v.onended=()=>send('end');
document.addEventListener('visibilitychange',()=>{if(document.hidden)v.pause()});
v.onerror=()=>send('error');
v.ontimeupdate=()=>send('time '+v.currentTime);
v.onloadedmetadata=()=>send('duration '+v.duration);
v.onplaying=()=>{send('playing');setTimeout(()=>{
 if(!v.paused&&!v.ended&&!v.muted&&v.volume>0&&v.currentTime>1&&v.webkitAudioDecodedByteCount===0)send('silent')
},2500)};
document.onkeydown=e=>{if(e.key==='Escape')send('escape')};
v.src='/movie';
</script>"#;

fn range(header: &str, len: u64) -> Option<(u64, u64)> {
    if len == 0 {
        return None;
    }
    let (start, end) = header.strip_prefix("bytes=")?.split_once('-')?;
    let start = if start.is_empty() { len.saturating_sub(end.parse().ok()?) } else { start.parse().ok()? };
    let end = if end.is_empty() || header.starts_with("bytes=-") { len - 1 } else { end.parse::<u64>().ok()?.min(len - 1) };
    (start <= end).then_some((start, end.min(start.saturating_add(2 * 1024 * 1024 - 1))))
}

fn serve(path: &Path, req: Request<Vec<u8>>) -> std::io::Result<Response<Vec<u8>>> {
    let reply = Response::builder().header("Cache-Control", "no-store");
    match req.uri().path() {
        "/" => return Ok(reply.header("Content-Type", "text/html").body(PLAYER.as_bytes().to_vec()).unwrap()),
        "/movie" => {}
        _ => return Ok(reply.status(404).body(vec![]).unwrap()),
    }
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let header = req.headers().get("range").and_then(|v| v.to_str().ok()).unwrap_or("bytes=0-");
    let Some((a, b)) = range(header, len) else {
        return Ok(reply.status(416).header("Content-Range", format!("bytes */{len}")).body(vec![]).unwrap());
    };
    let mime = match path.extension().unwrap_or_default().to_string_lossy().to_lowercase().as_str() {
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "mpeg" | "mpg" => "video/mpeg",
        "ts" | "m2ts" => "video/mp2t",
        "flv" => "video/x-flv",
        "3gp" => "video/3gpp",
        _ => "video/mp4",
    };
    let mut data = vec![];
    if req.method() != "HEAD" {
        file.seek(SeekFrom::Start(a))?;
        data.resize((b - a + 1) as usize, 0);
        file.read_exact(&mut data)?;
    }
    Ok(reply
        .status(206)
        .header("Content-Type", mime)
        .header("Accept-Ranges", "bytes")
        .header("Content-Length", b - a + 1)
        .header("Content-Range", format!("bytes {a}-{b}/{len}"))
        .body(data)
        .unwrap())
}

pub struct Surface {
    pub view: WebView,
    pub events: Receiver<String>,
    rect: [i32; 4],
}
impl Surface {
    pub fn resize(&mut self, rect: [i32; 4]) {
        if rect != self.rect && self.view.set_bounds(crate::player::bounds(rect)).is_ok() {
            self.rect = rect
        }
    }
    pub fn open(
        frame: &eframe::Frame,
        ctx: &egui::Context,
        dir: &Path,
        rect: [i32; 4],
        movie: Option<PathBuf>,
        base: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut profile = wry::WebContext::new(Some(dir.join(if movie.is_some() { "LocalPlayer" } else { "Jellyfin" })));
        let (send, events) = channel();
        let repaint = ctx.clone();
        let builder = WebViewBuilder::new_with_web_context(&mut profile)
            .with_bounds(crate::player::bounds(rect))
            .with_devtools(false)
            .with_additional_browser_args("--autoplay-policy=no-user-gesture-required")
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false);
        let view = if let Some(path) = movie {
            builder
                .with_asynchronous_custom_protocol("zuvideo".into(), move |_, req, res| {
                    let path = path.clone();
                    std::thread::spawn(move || {
                        res.respond(serve(&path, req).unwrap_or_else(|_| Response::builder().status(500).body(Vec::<u8>::new()).unwrap()))
                    });
                })
                .with_ipc_handler(move |message| {
                    let _ = send.send(message.into_body());
                    repaint.request_repaint();
                })
                .with_navigation_handler(|u| matches!(u.as_str(), "http://zuvideo.localhost/" | "zuvideo://localhost/"))
                .with_url("zuvideo://localhost/")
                .build_as_child(frame)?
        } else {
            let origin = Url::parse(base)?.origin();
            let view = builder
                .with_navigation_handler(move |u| {
                    Url::parse(&u).is_ok_and(|url| url.origin() == origin && url.username().is_empty() && url.password().is_none())
                })
                .build_as_child(frame)?;
            // SAFETY: settings belong to the live child on its UI thread.
            unsafe {
                let core = view.webview();
                let settings = core.Settings()?;
                settings.SetAreHostObjectsAllowed(false)?;
                settings.SetIsWebMessageEnabled(false)?;
                let mut token = 0;
                core.add_NavigationCompleted(
                    &webview2_com::NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                        if let Some(args) = args {
                            let mut ok = windows::core::BOOL::default();
                            args.IsSuccess(&mut ok)?;
                            let _ = send.send(if ok.as_bool() { "connected" } else { "unreachable" }.to_owned());
                            repaint.request_repaint();
                        }
                        Ok(())
                    })),
                    &mut token,
                )?;
            }
            view.load_url(&format!("{base}/web/index.html"))?;
            view
        };
        Ok(Self { view, events, rect })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clean_addresses() {
        assert_eq!(server(" 192.168.1.2:8096/ ").unwrap(), "http://192.168.1.2:8096");
        assert_eq!(server("https://EXAMPLE.org/a%20b/web/index.html?test=abc#home").unwrap(), "https://example.org/a%20b");
        for bad in ["", "file:///a", "ftp://example.com", "https://me:pass@example.com", "//example.com", "host:99999"] {
            assert!(server(bad).is_none(), "{bad}")
        }
    }
    #[test]
    fn seek_ranges() {
        assert_eq!(range("bytes=99-", 100), Some((99, 99)));
        assert_eq!(range("bytes=42-72", 100), Some((42, 72)));
        assert_eq!(range("bytes=-10", 100), Some((90, 99)));
        assert_eq!(range("bytes=0-", 1 << 40), Some((0, 2097151)));
        for bad in ["bytes=10-1", "bytes=101-", "bytes=-0", "bytes=1-2,4-5"] {
            assert!(range(bad, 100).is_none())
        }
    }
    #[test]
    fn movie_bytes_are_scoped() {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/data.bin"));
        let request = |uri| Request::builder().uri(uri).header("Range", "bytes=1-4").body(vec![]).unwrap();
        let reply = serve(path, request("/movie")).unwrap();
        assert_eq!(reply.status(), 206);
        assert_eq!(reply.body(), &std::fs::read(path).unwrap()[1..5]);
        assert_eq!(serve(path, request("/other")).unwrap().status(), 404);
    }
}
