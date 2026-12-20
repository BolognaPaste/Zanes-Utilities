//! Game library: a grid of the installed Steam and Epic games and the games added by hand, with filters, sorting,
//! search, favorites and collections. Ported from app.js (lines 105-400) and index.html `#p-next`.

use std::collections::VecDeque;
use std::f32::consts::{FRAC_PI_2, PI};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui::load::SizedTexture;
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, ColorImage, ComboBox, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Key, Layout,
    Margin, Mesh, Painter, Panel, Pos2, Rect, RichText, Role, ScrollArea, Sense, Shadow, Shape, Stroke, StrokeKind, TextEdit, TextWrapMode,
    TextureHandle, TextureOptions, Ui, WidgetInfo, pos2, vec2,
};
use zanes_utilities::library::art;
use zanes_utilities::library::launch::{self, Launch};
use zanes_utilities::library::scan::{self, Outcome, Roots};
use zanes_utilities::library::{self, Filter, Library, Search, Sort, Store};
use zanes_utilities::protect::Protection;
use zanes_utilities::settings::Skin;

use crate::theme::{self, Toasts};

pub use covers::ArtMode;
use covers::Covers;

mod covers;
mod menus;
mod quick;
#[cfg(test)]
mod tests;

/// The line at the bottom of the page (index.html).
const HINT: &str = "Double-click a game to play it. Right-click for more options. Steam games show their official artwork automatically.";
/// Smallest tile width and the gap between tiles (index.html `.tiles`: minmax(150px, 1fr), gap 16px).
const TILE: f32 = 150.0;
const GAP: f32 = 16.0;
/// How far a hovered or focused tile rises, and the room kept above and below the grid for it.
const LIFT: f32 = 4.0;
const ROOM: f32 = 6.0;

/// What Play, the store page and Uninstall go through. Tests swap in a recorder.
type Launcher = Arc<dyn Fn(&Launch) -> Result<(), String> + Send + Sync>;

/// The launcher a new page gets: the real one, except in tests, which never start anything.
fn default_launcher() -> Launcher {
    if cfg!(test) {
        Arc::new(|_: &Launch| -> Result<(), String> { Err("Tests never start anything.".to_owned()) })
    } else {
        Arc::new(launch::start)
    }
}

/// One tile's data, copied out of the library so the grid never holds a borrow of it.
struct Tile {
    id: String,
    name: String,
    /// The Steam app id; empty for Epic and added games.
    app: String,
    store: Store,
    size: u64,
    fav: bool,
}

/// The Game library page.
pub struct LibraryPage {
    /// The saved games, collections and remembered folders.
    library: Library,
    /// The data folder, for reading the saved library again.
    dir: PathBuf,
    /// The encryption the saved files go through.
    protection: Protection,
    /// Where Steam and Epic keep their game lists on this PC (or in a made-up folder when testing).
    roots: Roots,
    /// What starts a game. Runs on its own thread.
    launcher: Launcher,
    /// Messages in the corner.
    toasts: Toasts,
    /// Which games are listed.
    filter: Filter,
    /// How the listed games are ordered.
    sort: Sort,
    /// What is typed in the search box.
    query: String,
    /// The Add games panel is open.
    adding: bool,
    /// The line under the Add games buttons.
    note: String,
    /// Searches waiting for the running one to finish.
    queue: VecDeque<Search>,
    /// The search that is running, and where its result arrives.
    running: Option<(Search, Receiver<Outcome>)>,
    /// Where a launch thread reports that a game did not start.
    launch_failed: Sender<String>,
    /// The failures that arrived, to be shown as messages.
    launch_errors: Receiver<String>,
    /// "Clear library" was clicked once; a second click before this moment clears.
    clear_armed_until: Option<Instant>,
    /// The 1x64 gradient under coloured tiles, made on first use.
    shade: Option<TextureHandle>,
    /// Cover pictures for the tiles.
    covers: Covers,
    /// The right-click menu's dialogs and the file picker that is open.
    menus: menus::Menus,
}

impl LibraryPage {
    /// Opens the saved library. Nothing is searched yet; `rescan` does that. `art_mode` says where cover pictures may come from.
    pub fn new(dir: &Path, protection: Protection, roots: Roots, art_mode: ArtMode) -> Self {
        let library = Library::load_with(dir, protection.clone());
        let (launch_failed, launch_errors) = channel();
        let covers = Covers::new(art_mode, roots.steam.clone(), dir.join(art::CACHE_DIR), protection.clone());
        Self {
            adding: library.games.is_empty(),
            library,
            dir: dir.to_path_buf(),
            protection,
            roots,
            launcher: default_launcher(),
            toasts: Toasts::default(),
            filter: Filter::default(),
            sort: Sort::default(),
            query: String::new(),
            note: String::new(),
            queue: VecDeque::new(),
            running: None,
            launch_failed,
            launch_errors,
            clear_armed_until: None,
            shade: None,
            covers,
            menus: menus::Menus::default(),
        }
    }

    /// Reads the saved library again (after the data password opened the saved data), then searches the remembered folders.
    pub fn reload(&mut self, ctx: &egui::Context) {
        self.library = Library::load_with(self.dir.clone(), self.protection.clone());
        self.adding = self.library.games.is_empty();
        self.note.clear();
        self.rescan(ctx);
    }

    /// Looks again in the stores and folders the library remembers. Runs at start and whenever the page is opened.
    pub fn rescan(&mut self, ctx: &egui::Context) {
        if self.library.folders.any() {
            self.search(ctx, Search::Remembered);
        }
    }

    /// Looks for games on a background thread. One search runs at a time, and the same search is never queued twice.
    pub fn search(&mut self, ctx: &egui::Context, search: Search) {
        if self.running.as_ref().is_some_and(|(current, _)| *current == search) || self.queue.contains(&search) {
            return;
        }
        self.queue.push_back(search);
        self.start_next(ctx);
    }

    /// Starts the next waiting search, unless one is running.
    fn start_next(&mut self, ctx: &egui::Context) {
        if self.running.is_some() {
            return;
        }
        let Some(search) = self.queue.pop_front() else { return };
        let (send, receive) = channel();
        // The folders are read now, so a search queued behind another one sees what that one remembered.
        let (job, roots, folders, ctx) = (search.clone(), self.roots.clone(), self.library.folders.clone(), ctx.clone());
        std::thread::spawn(move || {
            let outcome = scan::run(&job, &roots, &folders);
            let _ = send.send(outcome);
            ctx.request_repaint();
        });
        self.running = Some((search, receive));
    }

    /// Takes in a finished search and the failures of launches. Called every frame, whatever page is open.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.covers.poll(ctx);
        let received = self.running.as_ref().map(|(_, results)| results.try_recv());
        match received {
            Some(Ok(outcome)) => {
                self.running = None;
                let note = outcome.note();
                let toast = outcome.toast();
                self.library.take_found(&outcome.search, outcome.games);
                if let Some(note) = note {
                    self.note = note;
                }
                if let Some(toast) = toast {
                    self.toasts.add(toast, true);
                }
                self.start_next(ctx);
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.running = None;
                self.note = "The search did not finish.".to_owned();
                self.start_next(ctx);
            }
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        while let Ok(error) = self.launch_errors.try_recv() {
            self.toasts.add(error, false);
        }
    }

    /// True while a search is running or waiting, or pictures are loading (the screenshot waits for them).
    pub fn busy(&self) -> bool {
        self.running.is_some() || !self.queue.is_empty() || self.covers.busy()
    }

    /// True while a search is running or waiting, for the spinner.
    fn searching(&self) -> bool {
        self.running.is_some() || !self.queue.is_empty()
    }

    /// Plays a game. A game added by hand that has no program yet asks for one first.
    fn play(&mut self, ctx: &egui::Context, id: &str) {
        let Some(game) = self.library.get(id) else { return };
        let name = game.name.clone();
        let store = game.store;
        let target = launch::play_target(game);
        match target {
            Some(target) => {
                self.toasts.add(format!("Starting {name}"), true);
                self.launch(ctx, target, format!("Could not start {name}."));
            }
            None if store == Store::Custom => self.pick_executable(ctx, id, true),
            None => {}
        }
    }

    /// Starts something on a short-lived thread. A failure comes back as a red message.
    fn launch(&self, ctx: &egui::Context, target: Launch, failed: String) {
        let (launcher, send, ctx) = (self.launcher.clone(), self.launch_failed.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Err(err) = launcher(&target) {
                let _ = send.send(format!("{failed} {err}"));
                ctx.request_repaint();
            }
        });
    }

    /// The gradient that gives coloured tiles their depth: white at the top, grey at the bottom.
    fn shade(&mut self, ctx: &egui::Context) -> SizedTexture {
        let handle = self.shade.get_or_insert_with(|| {
            let pixels = (0..64).map(|y| Color32::from_gray((255.0 - 175.0 * y as f32 / 63.0).round() as u8)).collect();
            ctx.load_texture("library-shade", ColorImage::new([1, 64], pixels), TextureOptions::LINEAR)
        });
        SizedTexture::from_handle(handle)
    }

    /// Draws the whole page.
    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        theme::split_row(
            ui,
            |ui| theme::title(ui, "Game library"),
            |ui| {
                if ui.add(Button::new("Add games").selected(self.adding)).clicked() {
                    self.adding = !self.adding;
                }
            },
        );
        ui.add_space(8.0);

        if self.adding {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.add_games_panel(ui);
                if !self.note.is_empty() {
                    ui.add_space(4.0);
                    ui.label(theme::muted(&self.note).size(13.0));
                }
            });
            ui.add_space(8.0);
        }
        if self.library.save_failed {
            ui.label(RichText::new("The library could not be saved.").color(theme::pal().bad));
        }

        Panel::bottom("library-foot").show_separator_line(false).frame(Frame::new().inner_margin(Margin::symmetric(4, 6))).show(ui, |ui| {
            ui.horizontal(|ui| {
                // The button comes first, so the hint never pushes it out of the window.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !self.library.games.is_empty() {
                        let armed = self.clear_armed_until.is_some_and(|until| Instant::now() < until);
                        let text = if armed { "Click again to confirm" } else { "Clear library" };
                        if ui.add(Button::new(text)).clicked() {
                            if armed {
                                self.library.clear();
                                self.clear_armed_until = None;
                            } else {
                                self.clear_armed_until = Some(Instant::now() + Duration::from_secs(4));
                                ui.ctx().request_repaint_after(Duration::from_secs(4));
                            }
                        }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        // A narrow window cuts the hint with an ellipsis.
                        ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                        theme::status_line(ui, HINT, true);
                    });
                });
            });
        });

        CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(ui.available_height());
                self.browser(ui);
            });
        });

        self.show_dialogs(&ctx);
        self.toasts.show(&ctx);
    }

    /// The games the filter, the sort and the search box let through.
    fn tiles(&self) -> Vec<Tile> {
        library::visible(&self.library.games, &self.filter, self.sort, &self.query)
            .into_iter()
            .map(|game| Tile {
                id: game.id.clone(),
                name: game.name.clone(),
                app: game.app.clone(),
                store: game.store,
                size: game.size,
                fav: game.fav,
            })
            .collect()
    }

    /// The toolbar and the grid of games.
    fn browser(&mut self, ui: &mut Ui) {
        let filters = library::filters(&self.library.games);
        if !filters.contains(&self.filter) {
            self.filter = Filter::All;
        }
        let before = (self.filter.clone(), self.sort, self.query.clone());
        let mut tiles = self.tiles();
        let searching = self.searching();
        self.toolbar(ui, &filters, tiles.len(), searching);
        if (self.filter.clone(), self.sort, self.query.clone()) != before {
            // The count in the toolbar catches up next frame.
            tiles = self.tiles();
            ui.ctx().request_repaint();
        }
        ui.add_space(2.0);
        ui.separator();
        if self.library.games.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(50.0);
                ui.label(theme::strong("No games loaded").size(16.0));
                ui.label(theme::muted(
                    "Use the \"Add games\" menu above to find your installed Steam and Epic games, or to add game .exe files yourself.",
                ));
            });
        } else if tiles.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(50.0);
                ui.label(theme::muted("No games match."));
            });
        } else {
            self.grid(ui, &tiles);
        }
    }

    /// The filter list and the count on the left; the search box and the sort list on the right.
    fn toolbar(&mut self, ui: &mut Ui, filters: &[Filter], count: usize, searching: bool) {
        theme::split_row(
            ui,
            |ui| {
                ComboBox::from_id_salt("library-filter").width(160.0).selected_text(self.filter.title()).show_ui(ui, |ui| {
                    for filter in filters {
                        ui.selectable_value(&mut self.filter, filter.clone(), filter.title());
                    }
                });
                ui.label(RichText::new(format!("({count})")).font(FontId::new(13.0, FontFamily::Monospace)).color(theme::pal().accent));
                if searching {
                    ui.spinner();
                    ui.label(theme::muted("Looking for games\u{2026}").size(12.5));
                }
            },
            |ui| {
                // This side is laid out right to left, so the sort list comes first.
                ComboBox::from_id_salt("library-sort").width(150.0).selected_text(self.sort.title()).show_ui(ui, |ui| {
                    for sort in Sort::ALL {
                        ui.selectable_value(&mut self.sort, sort, sort.title());
                    }
                });
                ui.label(theme::muted("Sort by"));
                let width = (ui.available_width() - 8.0).clamp(80.0, 220.0);
                ui.add(TextEdit::singleline(&mut self.query).hint_text("Search your games").desired_width(width));
            },
        );
    }

    /// The tiles, as many to a row as fit, stretched to fill the width.
    fn grid(&mut self, ui: &mut Ui, tiles: &[Tile]) {
        let ctx = ui.ctx().clone();
        ScrollArea::vertical().id_salt("library-grid").auto_shrink(false).show(ui, |ui| {
            // The 10 points on the right leave room for the scroll bar.
            let width = (ui.available_width() - 10.0).max(TILE);
            let cols = (((width + GAP) / (TILE + GAP)).floor() as usize).max(1);
            let tile_w = (width - GAP * (cols as f32 - 1.0)) / cols as f32;
            let tile_h = tile_w * 1.5;
            let rows = tiles.len().div_ceil(cols);
            let height = 2.0 * ROOM + rows as f32 * tile_h + rows.saturating_sub(1) as f32 * GAP;
            let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
            for (index, tile) in tiles.iter().enumerate() {
                let (row, col) = (index / cols, index % cols);
                let at = area.min + vec2(col as f32 * (tile_w + GAP), ROOM + row as f32 * (tile_h + GAP));
                self.tile(ui, &ctx, Rect::from_min_size(at, vec2(tile_w, tile_h)), tile);
            }
        });
    }

    /// One tile: drawn when it is on screen, and always ready for clicks, the menu and the keyboard.
    fn tile(&mut self, ui: &mut Ui, ctx: &egui::Context, rect: Rect, tile: &Tile) {
        let response = ui
            .interact(rect, ui.scope_id().with(("library-tile", tile.id.as_str())), Sense::click())
            .on_hover_text(tile.name.as_str())
            .on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &tile.name));
        if ui.is_rect_visible(rect) {
            self.paint_tile(ui, ctx, rect, &response, tile);
        }
        self.tile_menu(ctx, &response, &tile.id);
        let enter = response.has_focus() && !self.dialog_open() && ui.input(|i| i.key_pressed(Key::Enter));
        if response.double_clicked() || enter {
            self.play(ctx, &tile.id);
        }
    }

    /// Draws a tile: its colour and name, a rim that brightens under the pointer, the favorite star and the store pill.
    fn paint_tile(&mut self, ui: &Ui, ctx: &egui::Context, rect: Rect, response: &egui::Response, tile: &Tile) {
        let p = theme::pal();
        let deck = theme::skin() == Skin::Cyberdeck;
        let focused = response.has_focus();
        let lift = ctx.animate_bool_with_time(response.id.with("lift"), response.hovered() || focused, 0.14);
        let rect = rect.translate(vec2(0.0, -LIFT * lift));
        let radius = CornerRadius::same(p.radius_card.min(12));
        let shade = self.shade(ctx);
        if lift > 0.01 {
            ui.painter()
                .add(Shadow { offset: [0, 6], blur: 24, spread: 0, color: p.accent.gamma_multiply(0.35 * lift) }.as_shape(rect, radius));
        }
        let picture = self.covers.get(ctx, &tile.app, art::Kind::Cover);
        paint_art(ui, rect, radius, &tile.name, picture, shade, 15.0);
        let painter = ui.painter();
        painter.rect_stroke(rect, radius, Stroke::new(1.0 + lift, theme::rim(0.18 + 0.6 * lift)), StrokeKind::Inside);
        if deck && lift > 0.01 {
            theme::brackets(painter, rect.shrink(5.0), 10.0 + 4.0 * lift, Stroke::new(1.0 + lift, p.accent.gamma_multiply(0.9 * lift)));
        }
        if focused {
            painter.rect_stroke(rect.expand(3.0), radius, Stroke::new(2.0, p.accent), StrokeKind::Outside);
        }
        if tile.fav {
            paint_star(painter, rect.right_top() + vec2(-16.0, 16.0), 8.0, p.warn);
        }
        // The store and the size, in a pill at the bottom.
        let mut text = tile.store.key().to_owned();
        if tile.size > 0 {
            text.push(' ');
            text.push_str(&library::size_text(tile.size));
        }
        let galley = painter.layout_no_wrap(text.to_uppercase(), FontId::new(10.5, FontFamily::Monospace), p.accent);
        let size = galley.size() + vec2(14.0, 6.0);
        let pill = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 8.0 - size.y / 2.0), size);
        painter.rect(
            pill,
            CornerRadius::same(p.radius_tag),
            Color32::from_rgba_unmultiplied(3, 7, 16, 225),
            Stroke::new(1.0, theme::rim(0.3)),
            StrokeKind::Inside,
        );
        painter.galley(pill.min + vec2(7.0, 3.0), galley, p.accent);
    }
}

/// A colour from hue, saturation and lightness, as CSS hsl() gives it.
fn hsl(h: f32, s: f32, l: f32) -> Color32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let channel = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(channel(r), channel(g), channel(b))
}

/// A game's picture filling `rect`, or a tile coloured from its name with the name on it (app.js `.fb`).
fn paint_art(ui: &Ui, rect: Rect, radius: CornerRadius, name: &str, picture: Option<SizedTexture>, shade: SizedTexture, font: f32) {
    if let Some(picture) = picture {
        // The picture is cropped to fill the tile, like CSS object-fit: cover.
        let uv = if picture.size.x <= 0.0 || picture.size.y <= 0.0 {
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
        } else {
            let tex = picture.size.x / picture.size.y;
            let want = rect.width() / rect.height();
            if tex > want {
                let w = want / tex;
                Rect::from_min_max(pos2(0.5 - w / 2.0, 0.0), pos2(0.5 + w / 2.0, 1.0))
            } else {
                let h = tex / want;
                Rect::from_min_max(pos2(0.0, 0.5 - h / 2.0), pos2(1.0, 0.5 + h / 2.0))
            }
        };
        egui::Image::new(picture).uv(uv).corner_radius(radius).paint_at(ui, rect);
    } else {
        egui::Image::new(shade).tint(hsl(f32::from(library::hue(name)), 0.55, 0.24)).corner_radius(radius).paint_at(ui, rect);
        let mut job =
            LayoutJob::simple(name.to_owned(), FontId::new(font, theme::display()), Color32::WHITE, (rect.width() - 20.0).max(10.0));
        job.halign = Align::Center;
        let galley = ui.painter().layout_job(job);
        let at = rect.center() - galley.rect.center().to_vec2();
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        painter.galley_with_override_text_color(at + vec2(0.0, 1.0), galley.clone(), Color32::from_black_alpha(150));
        painter.galley(at, galley, Color32::WHITE);
    }
}

/// The favorite star, as a filled 10-point outline rather than a font glyph.
fn paint_star(painter: &Painter, center: Pos2, outer: f32, color: Color32) {
    painter.circle_filled(center, outer + 4.0, Color32::from_black_alpha(140));
    let points: Vec<Pos2> = (0..10)
        .map(|k| {
            let angle = -FRAC_PI_2 + k as f32 * PI / 5.0;
            let r = if k % 2 == 0 { outer } else { outer * 0.45 };
            center + r * vec2(angle.cos(), angle.sin())
        })
        .collect();
    // A fan of triangles from the middle: each one is convex, so there are no seams.
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, color);
    for p in &points {
        mesh.colored_vertex(*p, color);
    }
    for k in 0..10u32 {
        mesh.add_triangle(0, 1 + k, 1 + (k + 1) % 10);
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::closed_line(points, Stroke::new(1.0, color)));
}
