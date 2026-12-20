//! The app shell: which page is open, the navigation rail, and routing to the pages.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{
    self, Button, CentralPanel, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Margin, Panel, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, ViewportCommand, vec2,
};
use zanes_utilities::history::History;
use zanes_utilities::library::scan::Roots;
use zanes_utilities::library::{Search, Store};
use zanes_utilities::optimizer::{Optimizer, ReadOnly, System, fake::FakeSystem, this_pc::ThisPc};
use zanes_utilities::protect::Protection;
use zanes_utilities::settings::{Settings, Skin};
use zanes_utilities::shred::Stats;

use crate::pages::dialog;
use crate::pages::lock::{LockPage, paint_padlock};
use crate::pages::settings::{Action, Section, SettingsPage};
use crate::pages::{
    chat::ChatPage,
    crash::CrashPage,
    history::HistoryPage,
    home,
    library::{ArtMode, LibraryPage},
    optimizer::OptimizerPage,
    shred::ShredPage,
    ssh::SshPage,
    vault::VaultPage,
    web_games::GamesPage,
};
use crate::theme;

/// Every screen in the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    Home,
    Chat,
    Library,
    Crash,
    History,
    Optimizer,
    Media,
    WebGames,
    Fmhy,
    Drivers,
    Phone,
    Shredder,
    Vault,
    Ssh,
    Settings,
}

impl Page {
    /// The name in the navigation rail.
    pub fn title(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Chat => "Beta Chat/VoiceChat",
            Self::Library => "Game library",
            Self::Crash => "Crash analyzer",
            Self::History => "Past scans",
            Self::Optimizer => "Game optimizer",
            Self::Media => "Media player",
            Self::WebGames => "Web games",
            Self::Fmhy => "FMHY",
            Self::Drivers => "Driver updater",
            Self::Phone => "Phone Link",
            Self::Shredder => "File shredder",
            Self::Vault => "Encrypted vault",
            Self::Ssh => "SSH terminal",
            Self::Settings => "Settings",
        }
    }

    /// One line about the tool, as on the Home cards.
    pub fn blurb(self) -> &'static str {
        match self {
            Self::Home => "",
            Self::Chat => "A chat server like Discord that runs from this PC, with optional voice.",
            Self::Library => "Your favorite games, one click from launching.",
            Self::Crash => "Drop in crash logs or minidumps and get a ranked list of likely causes.",
            Self::History => "Every scan you run is saved on this PC. Tick two to compare them.",
            Self::Optimizer => "Rate this PC for gaming and choose in-game settings for image quality or smoother play.",
            Self::Media => "Your Jellyfin server and local videos, inside the app.",
            Self::WebGames => "Browse GameMonetize and Coolmath Games. Play in a separate window.",
            Self::Fmhy => "Browse FMHY and open shortcuts in separate windows with ad and tracker filtering.",
            Self::Drivers => "Find newer Microsoft-signed drivers for this PC and install the ones you pick.",
            Self::Phone => "See and control your Android phone on this PC over USB, with scrcpy.",
            Self::Shredder => "Overwrite files and folders 5 times, scrambling names and dates too, before deleting.",
            Self::Vault => "Lock private files inside one container, encrypted with AES-256 and your password.",
            Self::Ssh => "Open a terminal on a server or another computer over SSH, with trusted-server checks.",
            Self::Settings => "Appearance, app lock, data protection, FMHY shortcuts, ad blocker and diagnostics.",
        }
    }

    /// The short name used by `--page`.
    fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "home" => Self::Home,
            "chat" => Self::Chat,
            "library" | "next" => Self::Library,
            "optimizer" | "opt" => Self::Optimizer,
            "media" => Self::Media,
            "fmhy" => Self::Fmhy,
            "drivers" | "drv" => Self::Drivers,
            "phone" | "phone-link" => Self::Phone,
            "ssh" | "terminal" => Self::Ssh,
            "games" | "web-games" => Self::WebGames,
            "crash" => Self::Crash,
            "hist" | "history" => Self::History,
            "shred" => Self::Shredder,
            "vault" => Self::Vault,
            "settings" => Self::Settings,
            _ => return None,
        })
    }
}

/// Number of tools in the original desktop app.
pub const TOOL_COUNT: usize = 14;

/// The rail lists Home and Past scans alongside tools. App lock and Settings have their own buttons.
pub fn native_tools() -> impl Iterator<Item = &'static str> {
    NAV.iter()
        .flat_map(|(_, pages)| pages.iter().copied())
        .filter(|page| !matches!(page, Page::Home | Page::History))
        .map(Page::title)
        .chain(["App lock", Page::Settings.title()])
}

const NAV: &[(Option<&str>, &[Page])] = &[
    (None, &[Page::Home, Page::Chat]),
    (Some("Game tools"), &[Page::Library, Page::Crash, Page::History, Page::Optimizer]),
    (Some("Entertainment"), &[Page::Media, Page::WebGames, Page::Fmhy]),
    (Some("PC & devices"), &[Page::Drivers, Page::Phone]),
    (Some("Privacy & security"), &[Page::Shredder, Page::Vault, Page::Ssh]),
];

/// Command-line options. They exist for testing and screenshots; a normal start passes none.
#[derive(Default)]
pub struct Options {
    page: Option<Page>,
    /// Crash files to scan as soon as the app starts.
    scan: Vec<PathBuf>,
    /// Compare the two newest saved scans on the Past scans page.
    compare: bool,
    /// Save a picture of the window to this PNG file, then exit.
    screenshot: Option<PathBuf>,
    /// Keep app data in this folder instead of the normal one.
    data_dir: Option<PathBuf>,
    /// Hold the crash results scrolled this far down, for screenshots of long results.
    scroll: Option<f32>,
    /// Open the Settings page at this section ("lock" or "data").
    section: Option<Section>,
    /// Files or folders to put in the shredder's list. Nothing is shredded without the confirmation in the window.
    shred_add: Vec<PathBuf>,
    /// Open the shredder's "Shred permanently?" question for that list.
    shred_ask: bool,
    /// A vault file to unlock at start, with the password from the ZU_VAULT_PASSWORD environment variable.
    vault: Option<PathBuf>,
    /// Open the chat's "settings" panel or its "join" form, or start its server for this PC only ("live").
    chat: Option<String>,
    /// Show this skin for this run, without saving it.
    skin: Option<Skin>,
    /// No moving effects for this run, without saving it.
    still: bool,
    /// Send a big ripple from the middle of the window a moment after start, so a screenshot shows the effects.
    demo_ripple: bool,
    /// Pretend the pointer rests at this spot ("x,y" in window points), so a screenshot shows the hover effects.
    demo_pointer: Option<egui::Pos2>,
    /// For testing: search this folder (laid out like Steam's and Epic's folders) instead of the ones on this PC, and search it at start.
    library_dir: Option<PathBuf>,
    opt_specs: Option<PathBuf>,
    opt_tab: Option<String>,
    driver_tab: Option<String>,
    video: Option<PathBuf>,
    skyline: bool,
    /// Where the game library's cover pictures may come from: "on" (the default), "local" (no downloads) or "off" (coloured tiles only).
    art: Option<ArtMode>,
}

impl Options {
    pub fn hd_preview(&self) -> bool {
        self.skyline && self.screenshot.is_some()
    }

    pub fn from_args(mut args: impl Iterator<Item = String>) -> Self {
        let mut options = Self::default();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--skyline" => options.skyline = true,
                "--video" => {
                    options.video = args.next().map(PathBuf::from);
                    options.page = Some(Page::Media);
                }
                "--page" => options.page = args.next().as_deref().and_then(Page::from_key),
                "--scan" => options.scan.extend(args.next().map(PathBuf::from)),
                "--compare" => options.compare = true,
                "--screenshot" => options.screenshot = args.next().map(PathBuf::from),
                "--data-dir" => options.data_dir = args.next().map(PathBuf::from),
                "--scroll" => options.scroll = args.next().and_then(|v| v.parse().ok()),
                "--section" => {
                    options.section = args.next().as_deref().and_then(Section::from_key);
                }
                "--shred-add" => options.shred_add.extend(args.next().map(PathBuf::from)),
                "--shred-ask" => options.shred_ask = true,
                "--vault" => options.vault = args.next().map(PathBuf::from),
                "--chat" => options.chat = args.next(),
                "--skin" => options.skin = args.next().as_deref().and_then(Skin::from_name),
                "--library-dir" => options.library_dir = args.next().map(PathBuf::from),
                "--opt-specs" => options.opt_specs = args.next().map(PathBuf::from),
                "--opt-tab" => options.opt_tab = args.next(),
                "--driver-tab" => options.driver_tab = args.next(),
                "--art" => options.art = args.next().as_deref().and_then(ArtMode::from_name),
                "--still" => options.still = true,
                "--demo-ripple" => options.demo_ripple = true,
                "--demo-pointer" => {
                    options.demo_pointer = args.next().and_then(|at| {
                        let (x, y) = at.split_once(',')?;
                        Some(egui::pos2(x.trim().parse().ok()?, y.trim().parse().ok()?))
                    });
                }
                _ => {}
            }
        }
        options
    }
}

/// Where this build keeps its data. Separate from the Electron app's folder so the two never touch each other's files.
fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Zanes Utilities Native")
}

/// A pending `--screenshot`: wait until the window has settled, capture it, then close.
struct Shot {
    path: PathBuf,
    settled_frames: u32,
    requested: bool,
    saved: Arc<AtomicBool>,
}

pub struct App {
    page: Page,
    history: History,
    crash: CrashPage,
    past: HistoryPage,
    shred: ShredPage,
    vault: VaultPage,
    chat: ChatPage,
    /// The game library page.
    library: LibraryPage,
    optimizer: OptimizerPage,
    games: GamesPage,
    media: crate::pages::media::MediaPage,
    fmhy: crate::pages::fmhy::Fmhy,
    drivers: crate::pages::drivers::Drivers,
    phone: crate::pages::phone::PhonePage,
    ssh: SshPage,
    skyline: bool,
    /// The page drawn last frame, so opening the game library can look for new games.
    last_page: Option<Page>,
    lock: LockPage,
    settings_page: SettingsPage,
    settings: Settings,
    /// The data folder, and the encryption every saved file goes through.
    dir: PathBuf,
    custom_dir: Option<PathBuf>,
    game_root: PathBuf,
    profile: crate::pages::profile::Profile,
    resetting: Option<std::thread::JoinHandle<Vec<String>>>,
    protection: Protection,
    /// `--skin` and `--still`, which win over the saved look for this run.
    skin_override: Option<Skin>,
    still: bool,
    /// A `--demo-ripple` still to be sent.
    demo_ripple: bool,
    /// Where `--demo-pointer` holds the pointer.
    demo_pointer: Option<egui::Pos2>,
    shot: Option<Shot>,
}

/// Seconds to wait before a `--screenshot`, so the decoding titles have settled.
const SCREENSHOT_AFTER: f64 = 1.4;
/// When the `--demo-ripple` goes off, so it is part-way across the screen at the screenshot.
const DEMO_RIPPLE_AT: f64 = 1.15;

impl App {
    pub fn new(options: Options, ctx: &egui::Context) -> Self {
        let started = std::time::Instant::now();
        let custom_dir = options.data_dir;
        let dir = custom_dir.clone().unwrap_or_else(data_dir);
        let game_root = custom_dir
            .clone()
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("Zanes Utilities Native")))
            .unwrap_or_else(|| dir.clone());
        // Opens the data keys (or makes them on the first start). When they are locked with a password, the app starts
        // locked and the saved files are read again once the password is given.
        let protection = Protection::start(&dir);
        let history = History::load_with(dir.join("history.json"), protection.clone());
        let mut crash = CrashPage::default();
        crash.scroll_to = options.scroll;
        let mut page = options.page.unwrap_or(Page::Home);
        if !options.scan.is_empty() {
            crash.scan(options.scan, ctx);
            page = options.page.unwrap_or(Page::Crash);
        }
        let mut past = HistoryPage::default();
        if options.compare {
            past.compare_newest_two(&history);
        }
        let mut shred = ShredPage::with_stats(Stats::load_with(dir.join("shred-stats.json"), protection.clone()));
        shred.add(options.shred_add);
        if options.shred_ask {
            shred.ask();
        }
        let mut vault = VaultPage::new();
        // Locking the app wipes an open vault's keys at once, even before the lock screen is drawn.
        let lock = LockPage::new(&dir, protection.clone());
        lock.on_lock(vault.key_wiper());
        let games = GamesPage::default();
        lock.on_lock(games.lock_hook());
        let phone = crate::pages::phone::PhonePage::new(&dir, options.screenshot.is_some());
        lock.on_lock(phone.lock_hook());
        let ssh = SshPage::new(options.screenshot.is_some());
        lock.on_lock(ssh.lock_hook());
        let fmhy = crate::pages::fmhy::Fmhy::new(&dir);
        lock.on_lock(fmhy.hook());
        if let (Some(file), Ok(password)) = (options.vault, std::env::var("ZU_VAULT_PASSWORD")) {
            vault.open_with(ctx, file, password);
        }
        let mut chat = ChatPage::new(ctx, &dir, protection.clone());
        match options.chat.as_deref() {
            Some("settings") => chat.open_settings(),
            Some("join") => chat.open_join(),
            Some("live") => chat.start_for_test(),
            _ => {}
        }
        // The game library looks for new games in the folders it remembers. `--library-dir` searches a made-up folder instead.
        let roots = options.library_dir.as_deref().map(Roots::fake).unwrap_or_else(Roots::this_pc);
        let mut library = LibraryPage::new(&dir, protection.clone(), roots, options.art.unwrap_or_default());
        library.rescan(ctx);
        if options.library_dir.is_some() {
            library.search(ctx, Search::Store(Store::Steam));
            library.search(ctx, Search::Store(Store::Epic));
        }
        // The look: what was saved, unless this run asks for something else.
        let settings = Settings::load_with(dir.join("settings.json"), protection.clone());

        let mut settings_page = SettingsPage::new(started, options.screenshot.is_some());
        if let Some(section) = options.section {
            settings_page.go_to(section);
        }
        let shot = options.screenshot.map(|path| Shot { path, settled_frames: 0, requested: false, saved: Arc::default() });
        let system: Arc<dyn System> = if options.opt_specs.is_some() {
            Arc::new(ReadOnly(Arc::new(FakeSystem::default())))
        } else if shot.is_some() {
            Arc::new(ReadOnly(Arc::new(ThisPc)))
        } else {
            Arc::new(ThisPc)
        };
        let app = Self {
            page,
            history,
            crash,
            past,
            shred,
            vault,
            chat,
            library,
            optimizer: OptimizerPage::new(options.opt_specs, Optimizer::new(&dir, protection.clone(), system))
                .open_tab(options.opt_tab.as_deref()),
            last_page: None,
            games,
            fmhy,
            drivers: crate::pages::drivers::Drivers::new(options.driver_tab.as_deref(), shot.is_some()),
            phone,
            ssh,
            media: crate::pages::media::MediaPage::new(options.video),
            skyline: options.skyline,
            lock,
            settings_page,
            settings,
            dir,
            custom_dir,
            game_root,
            profile: Default::default(),
            resetting: None,
            protection,
            skin_override: options.skin,
            still: options.still,
            demo_ripple: options.demo_ripple,
            demo_pointer: options.demo_pointer,
            shot,
        };
        app.apply_look(ctx);
        app
    }

    fn manage_data(&mut self, ctx: &egui::Context) {
        if !self.profile.open {
            return;
        }
        let busy = self.shot.is_some()
            || self.crash.busy()
            || self.shred.busy()
            || self.vault.busy()
            || self.library.busy()
            || self.optimizer.busy()
            || self.drivers.busy()
            || self.chat.busy()
            || self.fmhy.busy()
            || self.phone.busy();
        if let Some(audio) = self.profile.show(ctx, &mut self.shred, busy) {
            dialog::cancel_all(ctx);
            self.phone.shutdown();
            self.ssh.lock();
            self.chat.shutdown();
            self.games.stop();
            self.fmhy.stop();
            self.media.leave(ctx);
            self.vault.lock_with_app();
            let dir = self.dir.clone();
            let games = self.game_root.clone();
            self.resetting = Some(std::thread::spawn(move || crate::pages::profile::reset(&dir, &games, audio)));
            ctx.request_repaint();
        }
    }

    /// Shows the saved look, unless this run asked for something else.
    fn apply_look(&self, ctx: &egui::Context) {
        let mut appearance = self.settings.appearance;
        appearance.skin = self.skin_override.unwrap_or(appearance.skin);
        appearance.animate &= !self.still;
        theme::apply(ctx, appearance);
    }

    /// Reads the saved files again. Used once the data password has opened the keys: before that, the encrypted files
    /// could not be read.
    fn reload_saved(&mut self, ctx: &egui::Context) {
        self.history = History::load_with(self.dir.join("history.json"), self.protection.clone());
        self.shred.set_stats(Stats::load_with(self.dir.join("shred-stats.json"), self.protection.clone()));
        self.settings = Settings::load_with(self.dir.join("settings.json"), self.protection.clone());
        self.library.reload(ctx);
        // Nothing of the chat can have run while the saved data was locked, so it simply starts over with its data.
        self.chat.shutdown();
        self.chat = ChatPage::new(ctx, &self.dir, self.protection.clone());
        self.apply_look(ctx);
    }

    /// Changes the skin or the animation setting, and remembers it for next time.
    fn set_appearance(&mut self, ctx: &egui::Context, skin: Skin, animate: bool) {
        self.settings.appearance.skin = skin;
        self.settings.appearance.animate = animate;
        theme::apply(ctx, self.settings.appearance);
        self.settings.save();
    }

    fn nav(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let deck = theme::skin() == Skin::Cyberdeck;
        ui.add_space(4.0);
        theme::logo(ui, "ZANE'S UTILITIES");
        let tagline = if deck { "SYSTEM ONLINE" } else { "native preview" };
        ui.horizontal(|ui| {
            if deck {
                let (dot, _) = ui.allocate_exact_size(vec2(12., 12.), Sense::hover());
                let c = theme::pal().accent;
                ui.painter().circle_filled(dot.center(), 5.5, c.gamma_multiply(0.12 + 0.18 * theme::fx::wave(ui, 3.)));
                ui.painter().circle_filled(dot.center(), 2.6, c);
            }
            ui.label(
                RichText::new(tagline)
                    .font(FontId::new(12.0, if deck { FontFamily::Monospace } else { FontFamily::Proportional }))
                    .color(theme::rim(0.9)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // The padlock locks the app, or leads to setting a password when none is set.
                let (rect, response) = ui.allocate_exact_size(vec2(22.0, 20.0), Sense::click());
                let hover = ui.ctx().animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
                if hover > 0.0 {
                    ui.painter().rect_filled(rect, CornerRadius::same(theme::pal().radius_widget), theme::rim(0.12 * hover));
                }
                let color =
                    if self.lock.enabled() { theme::fx::mix(theme::pal().accent, Color32::WHITE, hover) } else { theme::pal().muted };
                paint_padlock(ui.painter(), Rect::from_center_size(rect.center(), vec2(12.0, 15.0)), color);
                let tip = if self.lock.enabled() { "Lock app (Ctrl+L)" } else { "Set up app lock" };
                if response.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    if self.lock.enabled() {
                        self.lock.lock_now();
                    } else {
                        self.page = Page::Settings;
                        self.settings_page.go_to(Section::AppLock);
                    }
                }
            });
        });
        ui.add_space(2.0);

        // The foot of the rail stays put; the list of tools above it scrolls when the window is short.
        Panel::bottom("nav-foot").show_separator_line(false).frame(Frame::new()).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.add_space(4.0);
            // Quick switches for the look. They are saved, so the app starts the same way next time.
            let current = theme::appearance();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.spacing_mut().button_padding.x = 4.0;
                let size = [(ui.available_width() - 6.0) / 2.0, 26.0];
                let small = |text: String| Button::new(RichText::new(text).size(12.0));
                let skin = ui
                    .add_sized(size, small(format!("Skin: {}", current.skin.name())))
                    .on_hover_text("Switch between the Cyberdeck and Bridge looks");
                if skin.clicked() {
                    self.set_appearance(&ctx, current.skin.next(), current.animate);
                }
                let motion = ui
                    .add_sized(size, small(if current.animate { "Motion: on".to_owned() } else { "Motion: off".to_owned() }))
                    .on_hover_text("Turn the moving backdrop and effects on or off");
                if motion.clicked() {
                    self.set_appearance(&ctx, current.skin, !current.animate);
                }
            });
            if self.settings.save_failed {
                ui.label(RichText::new("Settings could not be saved.").size(11.5).color(theme::pal().bad));
            }
            if nav_item(ui, Page::Settings, self.page, 0) {
                self.page = Page::Settings;
            }
            ui.horizontal(|ui| {
                ui.label(theme::muted(format!("v{}", env!("CARGO_PKG_VERSION"))).size(11.5));
                if deck && ui.link(RichText::new("View skyline").size(12.)).clicked() {
                    self.skyline = true;
                }
            });
        });

        CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                for (group, pages) in NAV {
                    if let Some(group) = group {
                        ui.add_space(9.0);
                        theme::section(ui, group);
                        ui.add_space(2.0);
                    }
                    for page in *pages {
                        if nav_item(ui, *page, self.page, self.settings.drivers.last.as_ref().map_or(0, |s| s.count)) {
                            self.page = *page;
                        }
                    }
                }
            });
        });
    }

    /// Takes the `--screenshot` once nothing is loading, then closes the window.
    fn screenshot_step(&mut self, ctx: &egui::Context) {
        let Some(shot) = &mut self.shot else { return };
        if shot.saved.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if !shot.requested {
            let early = ctx.input(|i| i.time) < SCREENSHOT_AFTER;
            shot.settled_frames = if early
                || self.optimizer.busy()
                || (self.page == Page::Drivers && !self.lock.locked() && self.drivers.busy())
                || (self.page == Page::WebGames && self.games.busy())
                || (self.page == Page::Media && self.media.busy())
                || (self.page == Page::Fmhy && self.fmhy.navigating() && ctx.input(|i| i.time) < 25.)
                || (matches!(self.page, Page::Settings | Page::Fmhy) && !self.skyline && !self.lock.locked() && self.fmhy.busy())
                || self.crash.busy()
                || self.shred.busy()
                || self.vault.busy()
                || self.chat.busy()
                || self.library.busy()
            {
                0
            } else {
                shot.settled_frames + 1
            };
            if shot.settled_frames >= 5 {
                use std::io::Write;
                if !self.lock.locked() {
                    let _ = writeln!(
                        std::io::stdout(),
                        "preview {:?} games={} section={:?} library={} scans={}",
                        self.page,
                        self.games.count(),
                        self.settings_page.section(),
                        self.library.counts().0,
                        self.history.scans.len()
                    );
                }
                shot.requested = true;
                let (path, saved, repaint) = (shot.path.clone(), shot.saved.clone(), ctx.clone());
                ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |image| {
                    let [width, height] = image.size;
                    if let Err(err) =
                        image::save_buffer(&path, image.as_raw(), width as u32, height as u32, image::ExtendedColorType::Rgba8)
                    {
                        eprintln!("could not save {}: {err}", path.display());
                    }
                    saved.store(true, Ordering::Relaxed);
                    repaint.request_repaint();
                })));
            }
        }
        ctx.request_repaint();
    }
}

impl eframe::App for App {
    /// Stops the chat server, its internet link and the voice server with the app, as the original does.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.phone.shutdown();
        self.ssh.lock();
        self.chat.shutdown();
        self.games.stop();
        self.fmhy.stop();
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if let Some(at) = self.demo_pointer {
            raw_input.events.push(egui::Event::PointerMoved(at));
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        // File dialogs open on their own threads but still belong to this window.
        dialog::set_owner(frame);
        let ctx = ui.ctx().clone();
        // Don't poll old screens or write preferences while clearing the profile.
        if let Some(worker) = &self.resetting {
            if !worker.is_finished() {
                if ctx.input(|i| i.viewport().close_requested()) {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                }
                CentralPanel::default().show(ui, |ui| {
                    ui.spinner();
                    ui.label("Resetting app data…");
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            let failed = self.resetting.take().unwrap().join().unwrap_or_else(|_| vec!["reset interrupted".into()]);
            *self = Self::new(
                Options { data_dir: self.custom_dir.clone(), skin: self.skin_override, still: self.still, ..Default::default() },
                &ctx,
            );
            self.profile.result = Some(if failed.is_empty() {
                "App data reset.".into()
            } else {
                format!("Could not clear {}. Close any other open copies of the app before trying again.", failed.join(", "))
            });
            self.profile.open = true;
            ctx.request_repaint();
        }
        if self.lock.locked() || theme::skin() != Skin::Cyberdeck {
            self.skyline = false;
        }
        theme::paint_backdrop(ui, self.page == Page::Home, self.skyline);

        // Finished scans and shredding progress arrive from their background threads; they carry on while locked.
        self.crash.poll(&mut self.history);
        self.shred.poll();
        self.vault.poll(&ctx);
        self.library.poll(&ctx);
        self.optimizer.poll(&ctx);

        // The app lock comes first: while it is on, nothing else is drawn and dropped files are ignored.
        self.lock.poll(&ctx);
        if self.protection.take_unlocked() {
            self.reload_saved(&ctx);
        }
        if !self.lock.locked() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::L)) {
            self.lock.lock_now();
        }
        if self.lock.take_just_locked() {
            if self.profile.result.is_none() {
                self.profile = Default::default();
            }
            self.settings_page.lock();
            self.phone.lock();
            self.ssh.lock();
            self.drivers.lock();
            self.fmhy.stop();
            self.media.leave(&ctx);
            self.skyline = false;
            self.games.stop();
            self.vault.lock_with_app();
        }
        // Chat events keep arriving while locked; once unlocked, the chat loads everything again.
        self.chat.poll(self.lock.locked());
        if self.lock.locked() {
            CentralPanel::default().frame(Frame::new()).show(ui, |ui| self.lock.show_lock_screen(ui));
            theme::fx::frame(ui);
            self.screenshot_step(&ctx);
            return;
        }
        self.drivers.poll(&ctx, &mut self.settings);
        self.phone.poll(&ctx, &mut self.settings);
        self.ssh.poll(&ctx, &mut self.settings);
        if self.skyline {
            self.fmhy.hide();
            self.media.pause(&ctx);
            CentralPanel::default().frame(Frame::new().inner_margin(20.)).show(ui, |ui| {
                if ui.button("Back to tools   ·   Esc").clicked() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.skyline = false;
                }
            });
            theme::fx::frame(ui);
            self.screenshot_step(&ctx);
            return;
        }
        // Dropped files go to the page that is open: the shredder's list (nothing is shredded yet), the unlocked
        // vault, or else the crash analyzer.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() && !self.profile.open {
            if self.page == Page::Shredder {
                self.shred.add(dropped);
            } else if self.page == Page::Vault {
                // On the lock screen there is nowhere for them to go, so they are ignored rather than sent elsewhere.
                self.vault.add_paths(&ctx, dropped, false);
            } else {
                self.page = Page::Crash;
                self.crash.scan(dropped, &ctx);
            }
        }

        if self.page == Page::Media && self.media.full {
            CentralPanel::default()
                .frame(Frame::new().inner_margin(4.))
                .show(ui, |ui| self.media.show(ui, frame, &mut self.settings, &self.dir));
            theme::fx::frame(ui);
            self.screenshot_step(&ctx);
            return;
        }
        let rail = Frame::new().fill(theme::pal().rail).inner_margin(Margin::symmetric(14, 16));
        let shown =
            Panel::left("nav").exact_size(238.0).resizable(false).show_separator_line(false).frame(rail).show(ui, |ui| self.nav(ui));
        if theme::skin() == Skin::Cyberdeck {
            // A neon edge down the rail, brighter where the pointer is.
            let edge = shown.response.rect.right();
            let rect = shown.response.rect;
            ui.painter().line_segment([rect.right_top(), rect.right_bottom()], Stroke::new(1.0, theme::rim(0.25)));
            if let Some(pointer) = ctx.input(|i| i.pointer.hover_pos()).filter(|_| theme::fx::live()) {
                let spot = Rect::from_center_size(egui::pos2(edge, pointer.y), vec2(2.0, 120.0));
                ui.painter().add(theme::fx::spot(spot, theme::pal().accent));
            }
        }

        if self.page != Page::Media || self.skyline {
            self.media.pause(&ctx);
        }
        self.fmhy.poll();
        if self.page != Page::Fmhy || self.skyline {
            self.fmhy.hide();
        }
        // Opening the game library looks again for new and updated games.
        if self.last_page != Some(self.page) {
            if self.page == Page::Library {
                self.library.rescan(&ctx);
            }
            self.last_page = Some(self.page);
        }

        CentralPanel::default().frame(Frame::new().inner_margin(Margin::symmetric(24, 20))).show(ui, |ui| match self.page {
            Page::Home => {
                if let Some(page) = home::show(
                    ui,
                    &self.history,
                    &self.shred.totals(),
                    &mut self.library,
                    self.settings.drivers.last.as_ref(),
                    &mut self.profile.open,
                ) {
                    self.page = page;
                }
                // Home's quick-launch tiles start games, so the library's messages show here too. (Its own page draws them itself.)
                self.library.show_toasts(&ctx);
            }
            Page::Chat => self.chat.show(ui),
            Page::Library => self.library.show(ui),
            Page::Optimizer => self.optimizer.show(ui, &mut self.settings),
            Page::WebGames => self.games.show(ui, &mut self.settings, &self.game_root),
            Page::Drivers => self.drivers.show(ui, &mut self.settings),
            Page::Phone => self.phone.show(ui, &mut self.settings),
            Page::Media if self.skyline => {}
            Page::Media => self.media.show(ui, frame, &mut self.settings, &self.dir),
            Page::Crash => self.crash.show(ui),
            Page::History => self.past.show(ui, &mut self.history),
            Page::Shredder => self.shred.show(ui),
            Page::Vault => self.vault.show(ui),
            Page::Fmhy => {
                if !self.skyline && self.fmhy.show(ui, frame, &self.settings.fmhy) {
                    self.settings_page.go_to(Section::Fmhy);
                    self.page = Page::Settings;
                    ctx.request_repaint();
                }
            }
            Page::Settings => match self.settings_page.show(ui, &mut self.lock, &mut self.fmhy, &mut self.settings) {
                Some(Action::Appearance(look)) => self.set_appearance(&ctx, look.skin, look.animate),
                Some(Action::LockNow) => self.lock.lock_now(),
                None => {}
            },
            Page::Ssh => self.ssh.show(ui, &mut self.settings),
        });

        if self.page == Page::Home {
            self.manage_data(&ctx);
        }
        if self.demo_ripple && ctx.input(|i| i.time) >= DEMO_RIPPLE_AT {
            self.demo_ripple = false;
            theme::fx::pulse(&ctx, ctx.content_rect().center(), true);
        }
        theme::fx::frame(ui);
        self.screenshot_step(&ctx);
    }
}

/// One row of the navigation rail. Returns true when clicked.
fn nav_item(ui: &mut Ui, page: Page, current: Page, updates: usize) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    let selected = page == current;
    let p = theme::pal();
    let deck = theme::skin() == Skin::Cyberdeck;
    // Eases in and out over a moment, so the row slides rather than jumps.
    let hot = (response.hovered() || response.has_focus()) && !selected;
    let hover = if deck && !theme::animated() {
        if hot { 1. } else { 0. }
    } else {
        ui.ctx().animate_bool_with_time(response.id.with("hover"), hot, 0.16)
    };
    let radius = CornerRadius::same(p.radius_widget);
    let painter = ui.painter();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, page.title()));
    if selected {
        let glow = if deck { 0.105 + 0.035 * theme::fx::wave(ui, 3.6) } else { 0.13 };
        painter.rect(
            rect,
            radius,
            p.accent.gamma_multiply(glow),
            Stroke::new(1.0, theme::rim(if deck { 0.24 } else { 0.45 })),
            StrokeKind::Inside,
        );
        theme::accent_bar(ui, rect, p.accent);
    } else if hover > 0.0 {
        let fill = if deck { p.accent.gamma_multiply(0.09 * hover) } else { Color32::from_white_alpha((10.0 * hover) as u8) };
        painter.rect_filled(rect, radius, fill);
    }
    let color = match selected {
        true if deck => p.accent,
        true => Color32::WHITE,
        false => theme::fx::mix(p.fg, Color32::WHITE, hover),
    };
    let family = if selected { theme::bold() } else { FontFamily::Proportional };
    let left = if deck {
        let c = if selected { p.accent } else { theme::fx::mix(p.muted, p.accent, hover) };
        theme::icons::icon(painter, page, rect.left_center() + vec2(20. + hover * 2., 0.), 17. + hover * 1.2, c);
        39. + hover * 2.
    } else {
        14.
    };
    theme::paint_text(painter, rect.left_center() + vec2(left, 0.0), page.title(), FontId::new(14.5, family), color);
    if page == Page::Drivers && updates > 0 {
        painter.text(
            rect.right_center() - vec2(12., 0.),
            egui::Align2::RIGHT_CENTER,
            updates.to_string(),
            FontId::monospace(13.),
            p.accent,
        );
    }
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}
