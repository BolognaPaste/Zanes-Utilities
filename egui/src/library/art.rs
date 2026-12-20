//! Steam cover art for the game library.
//! A picture is looked for in Steam's own cache on this PC, then in our sealed copy in the data folder, then on Steam's servers
//! when downloads are on. Ported from `arts()` in app.js, which loaded library_600x900.jpg and then header.jpg from the same CDN.

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::protect::Protection;

/// The folder (inside the data folder) that holds the sealed copies of pictures.
pub const CACHE_DIR: &str = "art";
/// Where Steam's pictures are downloaded from. The app id and the file name follow it.
pub const CDN: &str = "https://cdn.cloudflare.steamstatic.com/steam/apps/";
/// The largest size of a cover picture, width and height. Larger ones are shrunk.
pub const COVER_MAX: [u32; 2] = [300, 450];
/// The largest size of a header picture, width and height. Larger ones are shrunk.
pub const HEADER_MAX: [u32; 2] = [460, 215];

/// The largest picture file read from disk or downloaded.
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SIDE: u32 = 4096;
const MAX_ALLOC: u64 = 64 * 1024 * 1024;
const FETCH_TIME: Duration = Duration::from_secs(15);

/// Which picture of a game is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// The portrait tile picture. It falls back to the header.
    Cover,
    /// The wide banner shown in Properties.
    Header,
}

impl Kind {
    fn names(self) -> [&'static str; 2] {
        match self {
            Kind::Cover => ["library_600x900.jpg", "library_capsule.jpg"],
            Kind::Header => ["header.jpg", "library_header.jpg"],
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Kind::Cover => "cover",
            Kind::Header => "header",
        }
    }

    fn max(self) -> [u32; 2] {
        match self {
            Kind::Cover => COVER_MAX,
            Kind::Header => HEADER_MAX,
        }
    }
}

/// A decoded picture: 4 bytes (RGBA, not premultiplied) per pixel, rows from top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// The pixels, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

/// Where pictures come from.
#[derive(Clone, Debug, Default)]
pub struct Source {
    /// Steam's install folders. Each one holds `appcache\librarycache`.
    pub steam: Vec<PathBuf>,
    /// The folder for our sealed copies (the page passes `<data>\art`). `None` means no cache.
    pub cache: Option<PathBuf>,
    /// Data protection for the cache files.
    pub protection: Protection,
    /// Fetch pictures that are missing from Steam's servers.
    pub download: bool,
}

/// True when `app` can be a Steam app id: 1 to 10 ASCII digits. This also keeps path tricks and odd URLs out.
pub fn valid_app(app: &str) -> bool {
    (1..=10).contains(&app.len()) && app.bytes().all(|b| b.is_ascii_digit())
}

/// Finds a picture in Steam's own cache. It checks the old layout (`<app>_<name>`), then `<app>\<name>`, then the same
/// names in any subfolder of `<app>`. Never writes.
pub fn find_local(steam: &[PathBuf], app: &str, kind: Kind) -> Option<PathBuf> {
    if !valid_app(app) {
        return None;
    }
    for root in steam {
        let cache = root.join("appcache").join("librarycache");
        for name in kind.names() {
            let path = cache.join(format!("{app}_{name}"));
            if path.is_file() {
                return Some(path);
            }
        }
        for name in kind.names() {
            let path = cache.join(app).join(name);
            if path.is_file() {
                return Some(path);
            }
        }
        let mut folders: Vec<PathBuf> = match std::fs::read_dir(cache.join(app)) {
            Ok(entries) => entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect(),
            Err(_) => Vec::new(),
        };
        folders.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        for name in kind.names() {
            for folder in &folders {
                let path = folder.join(name);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// The addresses to try on Steam's servers, best first. Empty when `app` is not a valid app id.
pub fn cdn_urls(app: &str, kind: Kind) -> Vec<String> {
    if !valid_app(app) {
        return Vec::new();
    }
    match kind {
        Kind::Cover => vec![format!("{CDN}{app}/library_600x900.jpg"), format!("{CDN}{app}/header.jpg")],
        Kind::Header => vec![format!("{CDN}{app}/header.jpg")],
    }
}

/// The sealed copy of a picture inside the cache folder, such as `<cache>\620-cover.bin`.
pub fn cache_file(cache: &Path, app: &str, kind: Kind) -> PathBuf {
    cache.join(format!("{app}-{}.bin", kind.tag()))
}

/// Decodes PNG or JPEG bytes (the format is sniffed from the bytes) and shrinks the picture to fit `max` when it is
/// larger. Small pictures are not enlarged. Empty, damaged or unsupported data, and anything over 4096 pixels on a side,
/// gives `None`.
pub fn decode(bytes: &[u8], max: [u32; 2]) -> Option<Picture> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut image = reader.decode().ok()?;
    if image.width() > max[0] || image.height() > max[1] {
        image = image.thumbnail(max[0], max[1]);
    }
    let rgba = image.to_rgba8();
    Some(Picture { width: rgba.width() as usize, height: rgba.height() as usize, rgba: rgba.into_raw() })
}

/// Loads one picture, trying every place in turn. This may download, so call it off the window's thread.
pub fn load(source: &Source, app: &str, kind: Kind) -> Option<Picture> {
    let agent = source.download.then(new_agent);
    load_with(source, agent.as_ref(), app, kind)
}

fn new_agent() -> ureq::Agent {
    // Steam's old cdn.cloudflare addresses may redirect, so a few redirects are followed.
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(FETCH_TIME)).max_redirects(3).build(),
    )
}

fn fetch(agent: &ureq::Agent, url: &str) -> Option<Vec<u8>> {
    let mut response = agent.get(url).call().ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    let bytes = response.body_mut().with_config().limit(MAX_BYTES).read_to_vec().ok()?;
    if bytes.is_empty() { None } else { Some(bytes) }
}

fn read_local(path: &Path) -> Option<Vec<u8>> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    std::fs::read(path).ok()
}

fn load_with(source: &Source, agent: Option<&ureq::Agent>, app: &str, kind: Kind) -> Option<Picture> {
    if !valid_app(app) {
        return None;
    }
    let agent = agent.filter(|_| source.download);
    let cache = source.cache.as_deref().map(|dir| cache_file(dir, app, kind));
    let max = kind.max();
    let local =
        |which: Kind| find_local(&source.steam, app, which).and_then(|path| read_local(&path)).and_then(|bytes| decode(&bytes, max));
    let cached = || {
        let path = cache.as_ref()?;
        source.protection.read(path).ok().and_then(|bytes| decode(&bytes, max))
    };
    // Downloads one address. A picture that decodes is kept (as downloaded) in the cache; write errors are ignored.
    let download = |url: &str| {
        let bytes = fetch(agent?, url)?;
        let picture = decode(&bytes, max)?;
        if let Some(path) = &cache {
            let _ = source.protection.write(path, &bytes);
        }
        Some(picture)
    };
    let urls = cdn_urls(app, kind);
    match kind {
        Kind::Cover => {
            local(Kind::Cover).or_else(cached).or_else(|| download(&urls[0])).or_else(|| local(Kind::Header)).or_else(|| download(&urls[1]))
        }
        Kind::Header => local(Kind::Header).or_else(cached).or_else(|| download(&urls[0])),
    }
}

/// A small pool of background threads that load pictures. Dropping it stops the threads after the picture they are on.
pub struct Loader {
    jobs: Sender<(String, Kind)>,
    results: Receiver<(String, Kind, Option<Picture>)>,
    stop: Arc<AtomicBool>,
    refused: Vec<(String, Kind, Option<Picture>)>,
    pending: usize,
}

type Ready = Arc<dyn Fn() + Send + Sync>;

fn worker(
    jobs: Arc<Mutex<Receiver<(String, Kind)>>>,
    done: Sender<(String, Kind, Option<Picture>)>,
    ready: Ready,
    stop: Arc<AtomicBool>,
    source: Arc<Source>,
    agent: Option<ureq::Agent>,
) {
    loop {
        // The guard is a temporary, so it is released at the end of this statement and other workers can take jobs.
        let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
        let Ok((app, kind)) = job else { break };
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // A decoder panic on a bad file must not kill the worker or leave the job pending for ever.
        let picture = catch_unwind(AssertUnwindSafe(|| load_with(&source, agent.as_ref(), &app, kind))).unwrap_or(None);
        if done.send((app, kind, picture)).is_err() {
            break;
        }
        ready();
    }
}

impl Loader {
    /// Starts `threads` workers (at least one). `ready` is called after each finished picture.
    pub fn new(source: Source, threads: usize, ready: impl Fn() + Send + Sync + 'static) -> Self {
        let (jobs, job_rx) = mpsc::channel::<(String, Kind)>();
        let (done_tx, results) = mpsc::channel();
        let job_rx = Arc::new(Mutex::new(job_rx));
        let ready: Ready = Arc::new(ready);
        let stop = Arc::new(AtomicBool::new(false));
        // One agent, cloned into each worker: the clones share one connection pool.
        let agent = source.download.then(new_agent);
        let source = Arc::new(source);
        for i in 0..threads.max(1) {
            let (job_rx, done_tx, ready, stop) = (job_rx.clone(), done_tx.clone(), ready.clone(), stop.clone());
            let (source, agent) = (source.clone(), agent.clone());
            let _ = std::thread::Builder::new()
                .name(format!("library-art-{i}"))
                .spawn(move || worker(job_rx, done_tx, ready, stop, source, agent));
        }
        // The local receiver and sender are dropped here. If no worker started, requests see a send error.
        Self { jobs, results, stop, refused: Vec::new(), pending: 0 }
    }

    /// Queues a picture. Ask once for each app and kind; the answer comes from `finished`.
    pub fn request(&mut self, app: &str, kind: Kind) {
        if self.jobs.send((app.to_owned(), kind)).is_ok() {
            self.pending += 1;
        } else {
            // No worker is alive: answer at once with nothing, so a caller never waits for ever.
            self.refused.push((app.to_owned(), kind, None));
        }
    }

    /// The pictures that have been loaded since the last call (`None` when there was none). Never blocks.
    pub fn finished(&mut self) -> Vec<(String, Kind, Option<Picture>)> {
        let mut done = std::mem::take(&mut self.refused);
        while let Ok(item) = self.results.try_recv() {
            done.push(item);
            self.pending = self.pending.saturating_sub(1);
        }
        done
    }

    /// How many requested pictures `finished` has not returned yet.
    pub fn pending(&self) -> usize {
        self.pending
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        // The sender is dropped right after, so idle workers wake with an error and exit. The threads are never joined:
        // a download can take a while and the window's thread must not wait.
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl std::fmt::Debug for Loader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Loader").field("pending", &self.pending).finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("zu-art-unit-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 30, 255]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(w, h, image::Rgb([20, 120, 220]))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
            .unwrap();
        bytes
    }

    fn put(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn librarycache(root: &Path) -> PathBuf {
        root.join("appcache").join("librarycache")
    }

    #[test]
    fn valid_app_accepts_only_short_digit_ids() {
        assert!(valid_app("620"));
        assert!(valid_app("1234567890"));
        assert!(!valid_app(""));
        assert!(!valid_app("12345678901"));
        assert!(!valid_app("62a"));
        assert!(!valid_app("../1"));
        assert!(!valid_app("６"));
        assert_eq!(cdn_urls("620", Kind::Cover), vec![format!("{CDN}620/library_600x900.jpg"), format!("{CDN}620/header.jpg")]);
        assert_eq!(cdn_urls("620", Kind::Header), vec![format!("{CDN}620/header.jpg")]);
        assert!(cdn_urls("x", Kind::Cover).is_empty());
        assert_eq!(cache_file(Path::new("c"), "620", Kind::Header), Path::new("c").join("620-header.bin"));
    }

    #[test]
    fn find_local_checks_old_then_new_then_subfolders() {
        let sandbox = Sandbox::new("find");
        let empty = sandbox.0.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let root = sandbox.0.join("steam");
        let lc = librarycache(&root);
        put(&lc.join("10_library_600x900.jpg"), b"");
        put(&lc.join("10").join("library_600x900.jpg"), b"");
        put(&lc.join("20").join("library_capsule.jpg"), b"");
        put(&lc.join("20").join("abc").join("library_600x900.jpg"), b"");
        put(&lc.join("30").join("bbb").join("library_header.jpg"), b"");
        put(&lc.join("30").join("aaa").join("library_header.jpg"), b"");
        let roots = vec![empty, root];
        assert_eq!(find_local(&roots, "10", Kind::Cover), Some(lc.join("10_library_600x900.jpg")));
        assert_eq!(find_local(&roots, "20", Kind::Cover), Some(lc.join("20").join("library_capsule.jpg")));
        assert_eq!(find_local(&roots, "30", Kind::Header), Some(lc.join("30").join("aaa").join("library_header.jpg")));
        assert_eq!(find_local(&roots, "30", Kind::Cover), None);
        assert_eq!(find_local(&roots, "../x", Kind::Cover), None);
    }

    #[test]
    fn decode_shrinks_large_pictures_and_keeps_small_ones() {
        let big = decode(&png(1000, 600), COVER_MAX).unwrap();
        assert_eq!((big.width, big.height), (300, 180));
        assert_eq!(big.rgba.len(), 300 * 180 * 4);
        let small = decode(&png(100, 50), COVER_MAX).unwrap();
        assert_eq!((small.width, small.height), (100, 50));
        let header = decode(&png(920, 430), HEADER_MAX).unwrap();
        assert_eq!((header.width, header.height), (460, 215));
        let photo = decode(&jpeg(600, 900), COVER_MAX).unwrap();
        assert_eq!((photo.width, photo.height), (300, 450));
        assert_eq!(decode(&png(4097, 1), COVER_MAX), None);
        assert_eq!(decode(b"not a picture", COVER_MAX), None);
        assert_eq!(decode(b"", COVER_MAX), None);
    }

    #[test]
    fn load_prefers_local_then_cache_and_never_writes_without_download() {
        let sandbox = Sandbox::new("load");
        let root = sandbox.0.join("steam");
        let cache = sandbox.0.join("cache");
        let source = Source { steam: vec![root.clone()], cache: Some(cache.clone()), protection: Protection::none(), download: false };
        let local = librarycache(&root).join("620").join("library_600x900.jpg");
        put(&local, &png(60, 90));
        put(&cache_file(&cache, "620", Kind::Cover), &png(10, 10));
        let size = |p: Option<Picture>| p.map(|p| (p.width, p.height));
        assert_eq!(size(load(&source, "620", Kind::Cover)), Some((60, 90)));
        std::fs::remove_file(&local).unwrap();
        assert_eq!(size(load(&source, "620", Kind::Cover)), Some((10, 10)));

        put(&librarycache(&root).join("70_header.jpg"), &png(460, 215));
        assert_eq!(size(load(&source, "70", Kind::Cover)), Some((300, 140)));
        assert_eq!(size(load(&source, "70", Kind::Header)), Some((460, 215)));
        assert!(!cache_file(&cache, "70", Kind::Cover).exists());
        assert!(!cache_file(&cache, "70", Kind::Header).exists());

        assert_eq!(load(&source, "99", Kind::Cover), None);
        assert_eq!(load(&source, "99", Kind::Header), None);
        assert_eq!(load(&source, "../620", Kind::Cover), None);
    }

    #[test]
    fn load_reads_a_sealed_cache() {
        let sandbox = Sandbox::new("sealed");
        let cache = sandbox.0.join("cache");
        let protection = Protection::start_with(crate::keystore::Keystore::without_windows(&sandbox.0));
        let file = cache_file(&cache, "5", Kind::Header);
        protection.write(&file, &png(20, 10)).unwrap();
        assert!(crate::protect::is_sealed(&std::fs::read(&file).unwrap()));
        let source = Source { steam: Vec::new(), cache: Some(cache), protection, download: false };
        let picture = load(&source, "5", Kind::Header).unwrap();
        assert_eq!((picture.width, picture.height), (20, 10));
        let plain = Source { protection: Protection::none(), ..source };
        assert_eq!(load(&plain, "5", Kind::Header), None);
    }

    #[test]
    fn loader_answers_every_request() {
        let sandbox = Sandbox::new("loader");
        let root = sandbox.0.join("steam");
        put(&librarycache(&root).join("620").join("library_600x900.jpg"), &png(30, 45));
        let source = Source { steam: vec![root], cache: None, protection: Protection::none(), download: false };
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let mut loader = Loader::new(source, 2, move || {
            seen.fetch_add(1, Ordering::Relaxed);
        });
        loader.request("620", Kind::Cover);
        loader.request("999", Kind::Cover);
        assert_eq!(loader.pending(), 2);
        let start = Instant::now();
        let mut got = Vec::new();
        while got.len() < 2 && start.elapsed() < Duration::from_secs(5) {
            got.extend(loader.finished());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got.len(), 2);
        let hit = got.iter().find(|item| item.0 == "620").unwrap();
        let miss = got.iter().find(|item| item.0 == "999").unwrap();
        assert_eq!(hit.1, Kind::Cover);
        assert_eq!(hit.2.as_ref().map(|p| (p.width, p.height)), Some((30, 45)));
        assert_eq!(miss.2, None);
        assert_eq!(loader.pending(), 0);
        assert!(count.load(Ordering::Relaxed) >= 2);
        drop(loader);
    }
}
