//! Native media browser and transport controls. WebView2 is confined to the playback rectangle.
mod surface;
mod tools;

use super::dialog::Pending;
use crate::theme;
use eframe::egui::{self, Align2, FontId, Rect, Ui, vec2};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
};
use surface::Surface;
use tools::{Covers, Repair};
use zanes_utilities::{
    media::{self, Catalog, Video},
    settings::Settings,
    shred::size_text,
};

#[derive(Default)]
pub struct MediaPage {
    initialized: bool,
    hidden: bool,
    requested: Option<PathBuf>,
    folder: Option<PathBuf>,
    picker: Option<Pending<PathBuf>>,
    scan: Option<Receiver<std::io::Result<Catalog>>>,
    catalog: Catalog,
    covers: Covers,
    query: String,
    filtered: Vec<usize>,
    server: String,
    address: String,
    current: Option<usize>,
    surface: Option<Surface>,
    loading: Option<std::time::Instant>,
    repair: Option<Repair>,
    fixed: bool,
    position: f64,
    duration: f64,
    message: String,
    failed: bool,
    pub full: bool,
}
impl MediaPage {
    pub fn new(requested: Option<PathBuf>) -> Self {
        Self { requested, ..Self::default() }
    }
    pub fn busy(&self) -> bool {
        self.scan.is_some()
            || self.covers.busy() && self.current.is_none() && self.server.is_empty()
            || self.loading.is_some_and(|t| t.elapsed().as_secs() < 12)
    }
    fn fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        if self.full != on {
            self.full = on;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on))
        }
    }
    /// Keep a local movie paused at its current position while another tool is open.
    pub fn pause(&mut self, ctx: &egui::Context) {
        if self.hidden || !self.initialized {
            return;
        }
        self.fullscreen(ctx, false);
        if self.current.is_some()
            && let Some(s) = &self.surface
            && s.view.evaluate_script("document.querySelector('video')?.pause()").is_ok()
            && s.view.set_visible(false).is_ok()
        {
            self.hidden = true;
        } else {
            self.leave(ctx)
        }
    }
    /// A lock closes even a hidden player and clears the in-memory library.
    pub fn leave(&mut self, ctx: &egui::Context) {
        if self.initialized {
            self.fullscreen(ctx, false);
            self.surface = None;
            *self = Self::default();
        }
    }
    fn reset(&mut self) {
        self.surface = None;
        self.loading = None;
        self.repair = None;
        self.fixed = false;
        self.position = 0.;
        self.duration = 0.;
        self.failed = false;
        self.message.clear();
    }
    fn select(&mut self, index: usize) {
        self.reset();
        self.current = Some(index)
    }
    fn refresh(&mut self, ctx: &egui::Context) {
        let Some(root) = self.folder.clone() else { return };
        self.message.clear();
        self.catalog = Catalog::default();
        self.filtered.clear();
        self.covers = Covers::default();
        let (tx, rx) = channel();
        self.scan = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(media::scan(&root));
            ctx.request_repaint();
        });
    }
    fn filter(&mut self) {
        let term = self.query.trim().to_lowercase();
        self.filtered = self.catalog.files.iter().enumerate().filter_map(|(i, v)| v.matches(&term).then_some(i)).collect();
    }
    fn poll(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        if !self.initialized {
            self.initialized = true;
            self.folder = settings.media.folder.clone();
            self.server = surface::server(&settings.media.server).unwrap_or_default();
            self.address = self.server.clone();
            if let Some(path) = self.requested.take() {
                self.server.clear();
                match std::path::absolute(path) {
                    Ok(p) if p.is_file() => {
                        self.folder = p.parent().map(Path::to_owned);
                        self.requested = Some(p)
                    }
                    _ => {
                        self.folder = None;
                        self.message = "Video file not found.".into()
                    }
                }
            }
            if self.server.is_empty() {
                self.refresh(ctx)
            }
        }
        if let Some(result) = self.picker.as_ref().and_then(Pending::poll) {
            self.picker = None;
            if let Some(folder) = result {
                settings.media.folder = Some(folder.clone());
                settings.save();
                self.folder = Some(folder);
                self.query.clear();
                self.refresh(ctx)
            }
        }
        if let Some(rx) = &self.scan {
            match rx.try_recv() {
                Ok(Ok(c)) => {
                    self.scan = None;
                    self.catalog = c;
                    self.filter();
                    if let Some(path) = self.requested.take() {
                        if let Some(i) = self.catalog.files.iter().position(|v| v.path() == path) {
                            self.select(i)
                        } else {
                            self.message = "That file is not in the supported video list.".into()
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                _ => {
                    self.requested = None;
                    self.scan = None;
                    self.message = "Could not read that folder. Check its location and permissions.".into()
                }
            }
        }
        self.covers.poll(ctx);
    }
    pub fn show(&mut self, ui: &mut Ui, frame: &eframe::Frame, settings: &mut Settings, dir: &Path) {
        let ctx = ui.ctx().clone();
        if std::mem::take(&mut self.hidden)
            && let Some(s) = &self.surface
        {
            let _ = s.view.set_visible(true);
        }
        self.poll(&ctx, settings);
        if self.current.is_some() || !self.server.is_empty() {
            self.player(ui, frame, settings, dir);
            return;
        }
        theme::title(ui, "Media player");
        ui.add_space(8.);
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(theme::strong("Jellyfin").size(19.));
                theme::tag(ui, "SERVER", theme::pal().alt);
            });
            ui.label(theme::muted("Enter your server address, then sign in through Jellyfin."));
            ui.horizontal(|ui| {
                let input = ui.add(
                    egui::TextEdit::singleline(&mut self.address)
                        .hint_text("http://192.168.1.10:8096")
                        .desired_width((ui.available_width() - 110.).min(500.)),
                );
                if ui.add(theme::primary_button("Connect")).clicked() || input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    if let Some(base) = surface::server(&self.address) {
                        self.reset();
                        self.server = base.clone();
                        self.address = base.clone();
                        settings.media.server = base;
                        settings.save();
                        self.scan = None;
                        self.picker = None;
                        ctx.request_repaint();
                    } else {
                        self.message = "Enter an HTTP or HTTPS address without a username or password.".into()
                    }
                }
            });
        });
        ui.add_space(12.);
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(theme::strong("Local videos").size(19.));
                if self.folder.is_some() {
                    let n = self.catalog.files.len();
                    theme::tag(ui, &format!("{n} VIDEO{}", if n == 1 { "" } else { "S" }), theme::pal().accent);
                }
            });
            ui.horizontal_wrapped(|ui| {
                let ready = self.scan.is_none() && self.picker.is_none();
                if ui.add_enabled(ready, theme::primary_button("Choose folder…")).clicked() {
                    self.picker = Some(Pending::open(&ctx, |d| d.set_title("Choose a folder of videos").pick_folder()));
                }
                if ui.add_enabled(ready && self.folder.is_some(), egui::Button::new("Refresh")).clicked() {
                    self.refresh(&ctx)
                }
                if !self.catalog.files.is_empty() {
                    if ui.button(if settings.media.rows { "Card view" } else { "List view" }).clicked() {
                        settings.media.rows = !settings.media.rows;
                        settings.save()
                    }
                    if ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Filter videos").desired_width(204.)).changed() {
                        self.filter()
                    }
                    if !self.query.is_empty() && ui.button("Clear").clicked() {
                        self.query.clear();
                        self.filter()
                    }
                }
            });
            if let Some(folder) = &self.folder {
                ui.add(egui::Label::new(theme::muted(folder.display().to_string())).truncate()).on_hover_text(folder.display().to_string());
            } else {
                ui.label(theme::muted("Choose a folder to browse videos on this PC, including its subfolders."));
            }
        });
        if !self.message.is_empty() {
            ui.colored_label(theme::pal().warn, &self.message);
        }
        if self.catalog.truncated {
            ui.label("Showing the first 5,000 videos. Choose a smaller folder for the rest.");
        }
        if self.catalog.skipped > 0 {
            ui.label(format!("{} entries could not be read.", self.catalog.skipped));
        }
        if self.scan.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Looking for videos…");
            });
        } else if self.filtered.is_empty() {
            if self.folder.is_some() && self.message.is_empty() {
                ui.label(if self.catalog.files.is_empty() { "No videos found." } else { "No videos match that filter." });
            }
        } else {
            self.grid(ui, settings.media.rows)
        }
    }
    fn grid(&mut self, ui: &mut Ui, rows: bool) {
        let gap = 12.;
        ui.add_space(gap);
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        let available = ui.available_width() - 12.;
        let cols = if rows { 1 } else { ((available + gap) / 222.).floor().max(1.) as usize };
        let w = ((available + gap) / cols as f32 - gap).floor();
        let h = if rows { 60. } else { w * 0.5625 + 59. };
        let mut chosen = None;
        egui::ScrollArea::vertical().id_salt(("videos", rows, &self.query)).show_rows(
            ui,
            h,
            self.filtered.len().div_ceil(cols),
            |ui, range| {
                for row in range {
                    ui.horizontal(|ui| {
                        for &id in self.filtered.iter().skip(row * cols).take(cols) {
                            let v = &self.catalog.files[id];
                            let (r, resp) = ui.allocate_exact_size(vec2(w, h), egui::Sense::click());
                            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &v.title));
                            let art = if rows { None } else { self.covers.get(ui.ctx(), id, v) };
                            tile(ui, r, v, rows, art, resp.hovered() || resp.has_focus());
                            if resp.on_hover_text(&v.relative).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                chosen = Some(id)
                            }
                        }
                    });
                }
            },
        );
        if let Some(i) = chosen {
            self.select(i);
            ui.ctx().request_repaint()
        }
    }
    fn events(&mut self, ctx: &egui::Context) -> bool {
        let Some(surface) = &self.surface else { return false };
        let mut ended = false;
        let messages: Vec<_> = surface.events.try_iter().collect();
        for m in messages {
            if matches!(m.as_str(), "playing" | "error" | "connected" | "unreachable") {
                use std::io::Write;
                self.loading = None;
                let _ = writeln!(std::io::stdout(), "media {m}");
            }
            match m.as_str() {
                "end" if self.repair.is_none() || self.fixed => {
                    ended = true;
                    self.position = 0.;
                    self.message = "Playback finished".into();
                }
                "escape" => self.fullscreen(ctx, false),
                "error" => self.message = "Unsupported format or codec. Try Open in default player.".into(),
                "silent" if !self.fixed => self.message = "No audio detected. Try Fix audio to convert the soundtrack to AAC.".into(),
                "unreachable" => self.message = "Jellyfin could not load. Check the address or try opening it in your browser.".into(),
                "connected" | "playing" => {
                    self.message.clear();
                }
                _ => {
                    if let Some((key, val)) = m.split_once(' ')
                        && let Ok(n) = val.parse::<f64>()
                        && n.is_finite()
                        && n >= 0.
                    {
                        match key {
                            "time" => self.position = n,
                            "duration" => {
                                self.duration = n;
                                if self.position > 0.
                                    && let Some(s) = &self.surface
                                {
                                    let _ = s.view.evaluate_script(&format!("v.currentTime={}", self.position));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        ended
    }
    fn player(&mut self, ui: &mut Ui, frame: &eframe::Frame, settings: &mut Settings, dir: &Path) {
        let ctx = ui.ctx().clone();
        let ended = self.events(&ctx);
        let local = self.current.is_some();
        let index = self.filtered.iter().position(|&i| Some(i) == self.current);
        let next = index.and_then(|i| self.filtered.get(i + 1)).copied();
        let prev = index.and_then(|i| i.checked_sub(1)).map(|i| self.filtered[i]);
        if !settings.media.stop_after
            && ended
            && let Some(i) = next
        {
            self.select(i);
            ctx.request_repaint();
            return;
        }
        if !self.full {
            let title = self.current.map_or(self.server.as_str(), |i| &self.catalog.files[i].title);
            ui.add(egui::Label::new(theme::strong(title).size(21.)).truncate())
                .on_hover_text(self.current.map_or_else(|| self.server.clone(), |i| self.catalog.files[i].path().display().to_string()));
        }
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            close = ui.button(if local { "Close" } else { "Change server" }).clicked();
            if ui.button(if self.full { "Exit fullscreen" } else { "Fullscreen" }).clicked()
                || self.full && ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                self.fullscreen(&ctx, !self.full)
            }
            if let Some(id) = self.current {
                if ui.add_enabled(prev.is_some(), egui::Button::new("Previous")).clicked() {
                    self.select(prev.unwrap())
                }
                if ui.add_enabled(next.is_some(), egui::Button::new("Next")).clicked() {
                    self.select(next.unwrap())
                }
                let mut auto = !settings.media.stop_after;
                if ui.checkbox(&mut auto, "Play next").changed() {
                    settings.media.stop_after = !auto;
                    settings.save()
                }
                if ui.button("Open in default player").clicked() {
                    match self.catalog.files[id].open_external() {
                        Ok(()) => {
                            if let Some(view) = &self.surface {
                                let _ = view.view.evaluate_script("v.pause()");
                            }
                        }
                        Err(e) => self.message = e,
                    }
                }
                if self.repair.is_none()
                    && ui
                        .button("Fix audio")
                        .on_hover_text("Copy the video and convert the first audio track to stereo AAC. The original stays unchanged.")
                        .clicked()
                {
                    match Repair::start(self.catalog.files[id].path(), dir) {
                        Ok(job) => {
                            self.repair = Some(job);
                            self.message.clear();
                            if let Some(s) = &self.surface {
                                let _ = s.view.evaluate_script("v.pause()");
                            }
                        }
                        Err(e) => self.message = e,
                    }
                }
            } else {
                if ui.button("Reload").clicked() {
                    self.reset()
                }
                ui.hyperlink_to("Open in browser", format!("{}/web/index.html", self.server));
            }
        });
        if close {
            self.fullscreen(&ctx, false);
            self.reset();
            self.current = None;
            if !local {
                self.server.clear();
                settings.media.server.clear();
                settings.save();
                self.refresh(&ctx)
            }
            ctx.request_repaint();
            return;
        }
        if !self.fixed
            && let Some(job) = &mut self.repair
        {
            match job.poll(&ctx) {
                Some(true) => {
                    self.surface = None;
                    self.fixed = true;
                    self.failed = false;
                    self.message.clear()
                }
                Some(false) => {
                    self.message = "Audio conversion failed. Try Open in default player.".into();
                    self.repair = None
                }
                None => {
                    let seconds = job.seconds;
                    ui.horizontal(|ui| {
                        ui.label("Converting audio");
                        if self.duration > 0. {
                            ui.add(egui::ProgressBar::new((seconds / self.duration) as f32).desired_width(180.).show_percentage());
                        } else {
                            ui.spinner();
                        }
                        if ui.button("Cancel").clicked() {
                            self.repair = None;
                        }
                    });
                }
            }
        }
        if !self.message.is_empty() {
            ui.colored_label(theme::pal().warn, &self.message);
        }
        let r = ui.available_rect_before_wrap();
        ui.painter().rect_filled(r, 6, egui::Color32::BLACK);
        let rect = [r.left(), r.top(), r.width(), r.height()].map(|n| (n * ctx.pixels_per_point()).round() as i32);
        if let Some(s) = &mut self.surface {
            s.resize(rect)
        } else if !self.failed {
            let path = self
                .current
                .map(|i| if self.fixed { self.repair.as_ref().unwrap().path.clone() } else { self.catalog.files[i].path().to_owned() });
            match Surface::open(frame, &ctx, dir, rect, path, &self.server) {
                Ok(s) => {
                    self.surface = Some(s);
                    self.loading = Some(std::time::Instant::now());
                }
                Err(e) => {
                    self.failed = true;
                    self.message = format!("Could not open WebView2. {e}");
                    ctx.request_repaint()
                }
            }
        }
    }
}

fn tile(ui: &Ui, r: Rect, v: &Video, rows: bool, art: Option<&(Option<egui::TextureHandle>, Option<egui::TextureHandle>)>, hot: bool) {
    let p = theme::pal();
    let paint = ui.painter().with_clip_rect(r);
    paint.rect_filled(r, 8, if hot { p.glass_hi } else { p.window });
    let header =
        if rows { Rect::from_min_size(r.min, vec2(60., 60.)) } else { Rect::from_min_size(r.min, vec2(r.width(), r.height() - 59.)) };
    paint.rect_filled(header, 7, p.inset);
    let draw = |tex: &egui::TextureHandle, area: Rect| {
        let ratio = area.size() / tex.size_vec2();
        egui::Image::new(tex).corner_radius(6).paint_at(ui, Rect::from_center_size(area.center(), tex.size_vec2() * ratio.x.min(ratio.y)));
    };
    if let Some((Some(pic), _)) = art {
        draw(pic, header)
    } else {
        theme::icons::icon(&paint, crate::app::Page::Media, header.center(), if rows { 23. } else { 42. }, p.alt)
    }
    if let Some((_, Some(logo))) = art {
        draw(logo, Rect::from_center_size(header.center(), header.size() * 0.68))
    }
    if hot {
        paint.rect_stroke(r, 8, egui::Stroke::new(1., p.accent), egui::StrokeKind::Inside);
        paint.circle_filled(header.center(), 17., p.window);
        let c = header.center();
        paint.add(egui::Shape::convex_polygon(vec![c + vec2(-4., -7.), c + vec2(7., 0.), c + vec2(-4., 7.)], p.accent, egui::Stroke::NONE));
    }
    let a = if rows { header.right_top() } else { header.left_bottom() };
    let folder = Path::new(&v.relative).parent().unwrap_or(Path::new("")).display().to_string();
    let details = if folder.is_empty() { size_text(v.size) } else { format!("{}  ·  {folder}", size_text(v.size)) };
    paint.text(a + vec2(12., 9.), Align2::LEFT_TOP, &v.title, FontId::new(15., theme::bold()), p.fg);
    paint.text(a + vec2(12., 32.), Align2::LEFT_TOP, details, FontId::proportional(13.), p.muted);
}
