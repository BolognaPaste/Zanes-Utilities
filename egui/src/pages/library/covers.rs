//! Cover pictures for the game tiles: Steam's own art on this PC, the encrypted copies in the data folder, or Steam's servers.
//! The pictures load on background threads (`art::Loader`) and become egui textures here, on the UI thread.

use std::collections::HashMap;
use std::path::PathBuf;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions, load::SizedTexture};
use zanes_utilities::library::art::{self, Kind, Loader, Source};
use zanes_utilities::protect::Protection;

/// Where the cover pictures may come from. `--art` picks it for a run; a normal start uses `Full`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArtMode {
    /// Steam's cache on this PC, then the saved copies, then Steam's servers.
    #[default]
    Full,
    /// Only pictures already on this PC. Nothing is downloaded.
    Local,
    /// No pictures, only coloured tiles. Nothing is read and no thread is started.
    Off,
}

impl ArtMode {
    /// The `--art` value: "on", "local" or "off", in any case.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "on" => Some(Self::Full),
            "local" => Some(Self::Local),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// What is known about one picture.
enum Slot {
    Loading,
    Ready(TextureHandle),
    /// Nothing was found; the tile keeps its colour and the picture is not asked for again this run.
    Missing,
}

/// The pictures asked for so far, by Steam app id and kind.
pub struct Covers {
    mode: ArtMode,
    /// Steam's install folders, whose appcache\librarycache holds the art Steam already downloaded.
    steam: Vec<PathBuf>,
    /// The data folder's `art` folder, where downloaded pictures are kept encrypted.
    cache: PathBuf,
    protection: Protection,
    /// Started on the first request, so `Off` (and a page nobody opens) never starts threads.
    loader: Option<Loader>,
    slots: HashMap<(String, Kind), Slot>,
}

impl Covers {
    /// Remembers where to look. Nothing is read and no thread is started yet.
    pub fn new(mode: ArtMode, steam: Vec<PathBuf>, cache: PathBuf, protection: Protection) -> Self {
        Self { mode, steam, cache, protection, loader: None, slots: HashMap::new() }
    }

    /// The picture of a game, once it is loaded. The first call for a picture starts loading it and returns `None`.
    pub fn get(&mut self, ctx: &egui::Context, app: &str, kind: Kind) -> Option<SizedTexture> {
        // Epic and added games have no app id, so they stay coloured tiles. Bad ids are never looked up.
        if self.mode == ArtMode::Off || !art::valid_app(app) {
            return None;
        }
        let key = (app.to_owned(), kind);
        match self.slots.get(&key) {
            Some(Slot::Ready(handle)) => return Some(SizedTexture::new(handle.id(), handle.size_vec2())),
            Some(Slot::Loading | Slot::Missing) => return None,
            None => {}
        }
        if self.loader.is_none() {
            let repaint = ctx.clone();
            let source = Source {
                steam: self.steam.clone(),
                cache: Some(self.cache.clone()),
                protection: self.protection.clone(),
                download: self.mode == ArtMode::Full,
            };
            self.loader = Some(Loader::new(source, 4, move || repaint.request_repaint()));
        }
        if let Some(loader) = &mut self.loader {
            loader.request(app, kind);
        }
        self.slots.insert(key, Slot::Loading);
        None
    }

    /// Turns the pictures the threads finished into textures. Called every frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(loader) = &mut self.loader else { return };
        for (app, kind, picture) in loader.finished() {
            let slot = match picture {
                // A picture whose size does not match its bytes would make egui panic, so it counts as missing.
                Some(p) if p.width > 0 && p.height > 0 && p.rgba.len() == p.width * p.height * 4 => {
                    let image = ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    Slot::Ready(ctx.load_texture(format!("library-{app}-{kind:?}"), image, TextureOptions::LINEAR))
                }
                _ => Slot::Missing,
            };
            self.slots.insert((app, kind), slot);
        }
    }

    /// True while pictures are still loading (the screenshot waits for them).
    pub fn busy(&self) -> bool {
        self.loader.as_ref().is_some_and(|loader| loader.pending() > 0)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use super::*;

    /// A throwaway folder under the temp folder, removed when the test ends.
    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("zu-library-covers-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        /// Puts a 60x90 picture in Steam's cache folder. It is a PNG, which the decoder accepts under any name.
        fn picture(&self, app: &str) -> PathBuf {
            let path = self.0.join("steam").join("appcache").join("librarycache").join(app).join("library_600x900.jpg");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            image::RgbaImage::from_pixel(60, 90, image::Rgba([200, 40, 40, 255])).save_with_format(&path, image::ImageFormat::Png).unwrap();
            path
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Polls until every requested picture has arrived.
    fn settle(covers: &mut Covers, ctx: &egui::Context) {
        let start = Instant::now();
        loop {
            covers.poll(ctx);
            if !covers.busy() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "pictures did not load within 5 s");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn art_mode_names() {
        assert_eq!(ArtMode::from_name("on"), Some(ArtMode::Full));
        assert_eq!(ArtMode::from_name("LOCAL"), Some(ArtMode::Local));
        assert_eq!(ArtMode::from_name("Off"), Some(ArtMode::Off));
        assert_eq!(ArtMode::from_name("full"), None);
        assert_eq!(ArtMode::from_name(""), None);
        assert_eq!(ArtMode::default(), ArtMode::Full);
    }

    #[test]
    fn off_mode_reads_nothing() {
        let sandbox = Sandbox::new("off");
        sandbox.picture("620");
        let root = &sandbox.0;
        let ctx = egui::Context::default();
        let mut covers = Covers::new(ArtMode::Off, vec![root.join("steam")], root.join("data").join("art"), Protection::none());
        assert!(covers.get(&ctx, "620", Kind::Cover).is_none());
        assert!(covers.get(&ctx, "620", Kind::Cover).is_none());
        assert!(covers.loader.is_none());
        assert!(covers.slots.is_empty());
        assert!(!covers.busy());
        assert!(!root.join("data").join("art").exists());
    }

    #[test]
    fn bad_app_ids_are_never_requested() {
        let sandbox = Sandbox::new("ids");
        let root = &sandbox.0;
        let ctx = egui::Context::default();
        let mut covers = Covers::new(ArtMode::Local, vec![root.join("steam")], root.join("data").join("art"), Protection::none());
        for app in ["", "12a", "../620", "12345678901", "620 "] {
            assert!(covers.get(&ctx, app, Kind::Cover).is_none(), "{app:?}");
        }
        assert!(covers.loader.is_none());
        assert!(covers.slots.is_empty());
    }

    #[test]
    fn local_art_becomes_a_texture() {
        let sandbox = Sandbox::new("local");
        sandbox.picture("620");
        let root = &sandbox.0;
        let ctx = egui::Context::default();
        let mut covers = Covers::new(ArtMode::Local, vec![root.join("steam")], root.join("data").join("art"), Protection::none());
        assert!(covers.get(&ctx, "620", Kind::Cover).is_none());
        assert!(covers.busy());
        assert!(covers.get(&ctx, "70", Kind::Cover).is_none());
        settle(&mut covers, &ctx);
        let texture = covers.get(&ctx, "620", Kind::Cover).expect("the picture should be ready");
        assert_eq!(texture.size, egui::vec2(60.0, 90.0));
        assert!(covers.get(&ctx, "70", Kind::Cover).is_none());
        assert!(matches!(covers.slots.get(&("70".to_owned(), Kind::Cover)), Some(Slot::Missing)));
        // A missing picture is not asked for again.
        assert!(covers.get(&ctx, "70", Kind::Cover).is_none());
        assert!(!covers.busy());
        // Local mode never writes the cache.
        assert!(!root.join("data").join("art").exists());
    }
}
