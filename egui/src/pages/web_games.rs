//! Web games catalog. Only visible thumbnails are fetched, at most four at once.
use crate::{player::Players, theme};
use eframe::egui::{self, Align2, ColorImage, FontId, Rect, TextureHandle, TextureOptions, Ui, vec2};
use std::{
    collections::HashMap,
    sync::mpsc::{self, Receiver, TryRecvError},
};
use zanes_utilities::{
    library::art,
    settings::Settings,
    web_games::{self, CATEGORIES, Catalog, Game, Preferences},
};

struct Loaded {
    catalog: Catalog,
    games: Vec<Game>,
    warning: Option<String>,
}
enum Picture {
    Pending(Receiver<Option<art::Picture>>),
    Ready(TextureHandle),
    Missing,
}
#[derive(Default)]
struct Pictures {
    slots: HashMap<String, Picture>,
    agent: Option<ureq::Agent>,
    active: usize,
}
impl Pictures {
    fn poll(&mut self, ctx: &egui::Context) {
        for (url, slot) in &mut self.slots {
            let Picture::Pending(rx) = slot else { continue };
            *slot = match rx.try_recv() {
                Err(TryRecvError::Empty) => continue,
                Ok(Some(pic)) => Picture::Ready(ctx.load_texture(
                    url,
                    ColorImage::from_rgba_unmultiplied([pic.width, pic.height], &pic.rgba),
                    TextureOptions::LINEAR,
                )),
                _ => Picture::Missing,
            };
            self.active -= 1;
        }
    }
    fn get(&mut self, ctx: &egui::Context, url: &str) -> Option<&TextureHandle> {
        if self.active < 4 && !self.slots.contains_key(url) {
            let agent = self.agent.get_or_insert_with(web_games::agent).clone();
            let (tx, rx) = mpsc::channel();
            self.slots.insert(url.into(), Picture::Pending(rx));
            self.active += 1;
            let url = url.to_owned();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let picture = agent
                    .get(&url)
                    .call()
                    .ok()
                    .filter(|r| r.status().is_success())
                    .and_then(|mut res| res.body_mut().with_config().limit(4_000_000).read_to_vec().ok())
                    .and_then(|bytes| art::decode(&bytes, [360, 270]));
                let _ = tx.send(picture);
                ctx.request_repaint();
            });
        }
        match self.slots.get(url) {
            Some(Picture::Ready(tex)) => Some(tex),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct GamesPage {
    games: Vec<Game>,
    catalog: Catalog,
    pending: Option<Receiver<Loaded>>,
    loaded: bool,
    pictures: Pictures,
    query: String,
    confirm: bool,
    warning: Option<String>,
    players: Players,
    reset_scroll: bool,
}
impl GamesPage {
    pub fn count(&self) -> usize {
        self.games.len()
    }
    pub fn lock_hook(&self) -> std::sync::Arc<dyn Fn() + Send + Sync> {
        self.players.lock_hook()
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.pictures.active > 0
    }
    pub fn stop(&mut self) {
        self.players.close();
        self.confirm = false;
    }
    fn load(&mut self, ctx: &egui::Context, prefs: &Preferences, refresh: bool) {
        let mut catalog = std::mem::take(&mut self.catalog);
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.warning = None;
        self.games.clear();
        self.reset_scroll = true;
        self.pictures.slots.retain(|_, slot| matches!(slot, Picture::Pending(_)));
        let ctx = ctx.clone();
        let prefs = prefs.clone();
        std::thread::spawn(move || {
            let (games, warning) = catalog.list(&prefs, refresh);
            let _ = tx.send(Loaded { catalog, games, warning });
            ctx.request_repaint();
        });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        if self.players.poll() {
            self.warning = Some("A game player stopped unexpectedly.".into());
        }
        self.pictures.poll(ctx);
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(list) => {
                    self.catalog = list.catalog;
                    self.games = list.games;
                    self.warning = list.warning;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.warning = Some("Could not load games. Try Refresh.".into()),
            }
            self.loaded = true;
            self.pending = None;
        }
    }
    pub fn show(&mut self, ui: &mut Ui, settings: &mut Settings, profile: &std::path::Path, filters: &std::path::Path) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        let before = settings.web_games.clone();
        let prefs = &mut settings.web_games;
        if !CATEGORIES.contains(&prefs.category.as_str()) {
            prefs.category = "All".into();
        }
        let mut refresh = false;
        ui.horizontal_wrapped(|ui| {
            theme::title(ui, "Web games");
            if ui.add(theme::primary_button("Coolmath Games")).clicked()
                && let Err(e) = self.players.play(None, prefs.block_ads, profile, filters)
            {
                self.warning = Some(e);
            }
        });
        ui.add_space(6.);
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    egui::ComboBox::from_id_salt("web-games-category").width(142.).selected_text(&prefs.category).show_ui(ui, |ui| {
                        for &cat in CATEGORIES {
                            ui.selectable_value(&mut prefs.category, cat.to_owned(), cat);
                        }
                    });
                });
                if ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Filter games").desired_width(225.)).changed() {
                    self.reset_scroll = true;
                }
                if !self.query.is_empty() && ui.button("Clear").clicked() {
                    self.query.clear();
                    self.reset_scroll = true;
                }
                refresh = ui.add_enabled(self.pending.is_none(), egui::Button::new("Refresh")).clicked();
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut prefs.block_ads, "Block ads").on_hover_text("New players use the same filter lists as FMHY.");
                let mut adult = prefs.adult;
                if ui.add_enabled(self.pending.is_none(), egui::Checkbox::new(&mut adult, "Show 18+ games")).changed() {
                    if adult {
                        self.confirm = true;
                    } else {
                        prefs.adult = false;
                    }
                }
            });
        });
        if self.confirm {
            let modal = egui::Modal::new(egui::Id::unique("web-adult")).frame(theme::card().fill(theme::pal().window)).show(&ctx, |ui| {
                theme::heading(ui, "Show games marked for adults?");
                ui.label("Only turn this on if you are 18 or older.");
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.confirm = false;
                    }
                    if ui.button("I am 18 or older").clicked() {
                        prefs.adult = true;
                        self.confirm = false;
                    }
                });
            });
            if modal.should_close() {
                self.confirm = false;
            }
        }
        if self.pending.is_none() && (!self.loaded || refresh || prefs.category != before.category || prefs.adult != before.adult) {
            self.load(&ctx, prefs, refresh);
        }
        let changed = before != *prefs;
        let adult = prefs.adult;
        let ads = prefs.block_ads;
        if changed {
            settings.save();
        }
        ui.add_space(8.);
        if let Some(msg) = &self.warning {
            ui.colored_label(theme::pal().warn, msg);
        }
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading games…");
            });
            return;
        }
        let shown: Vec<_> = self.games.iter().filter(|g| g.matches(&self.query, adult)).collect();
        if shown.is_empty() {
            ui.label(theme::muted("No games match that filter."));
            return;
        }
        ui.label(theme::muted(format!(
            "{} {}   ·   Select a game to open a separate player window.",
            shown.len(),
            if shown.len() == 1 { "game" } else { "games" }
        )));
        let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
        if std::mem::take(&mut self.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show(ui, |ui| {
            let gap = 12.;
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            let n = ((ui.available_width() + gap) / 192.).floor().max(1.) as usize;
            let width = ((ui.available_width() + gap) / n as f32 - gap).floor();
            for row in shown.chunks(n) {
                ui.horizontal(|ui| {
                    for &game in row {
                        let (rect, response) = ui.allocate_exact_size(vec2(width, width * 0.75 + 60.), egui::Sense::click());
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &game.title));
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }
                        tile(ui, rect, game, self.pictures.get(&ctx, &game.thumb), response.hovered() || response.has_focus());
                        if response
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!("{}\n{}", game.title, game.desc))
                            .clicked()
                            && let Err(e) = self.players.play(Some(game), ads, profile, filters)
                        {
                            self.warning = Some(e);
                        }
                    }
                });
            }
        });
    }
}

fn tile(ui: &Ui, rect: Rect, g: &Game, texture: Option<&TextureHandle>, hover: bool) {
    let p = theme::pal();
    let painter = ui.painter();
    let img = Rect::from_min_size(rect.min, vec2(rect.width(), rect.width() * 0.75));
    painter.rect_filled(rect, 6, p.window);
    if let Some(tex) = texture {
        egui::Image::new(tex).corner_radius(5).paint_at(ui, img);
    } else {
        painter.rect_filled(img, 5, p.inset);
        painter.text(
            img.center(),
            Align2::CENTER_CENTER,
            g.title.chars().next().unwrap_or('?'),
            FontId::new(38., theme::display()),
            p.accent,
        );
    }
    if hover {
        painter.rect_filled(img, 5, egui::Color32::from_black_alpha(130));
        painter.text(img.center(), Align2::CENTER_CENTER, "PLAY", FontId::new(20., theme::display()), p.accent);
    }
    let caption = painter.with_clip_rect(rect.shrink(9.));
    let mut job = egui::text::LayoutJob::simple(g.title.clone(), FontId::new(15., theme::bold()), p.fg, rect.width() - 20.);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    caption.galley(img.left_bottom() + vec2(10., 9.), caption.layout_job(job), p.fg);
    caption.text(img.left_bottom() + vec2(10., 32.), Align2::LEFT_TOP, &g.category, FontId::proportional(13.), p.accent);
    painter.rect_stroke(rect, 6, egui::Stroke::new(1., if hover { p.accent } else { p.border }), egui::StrokeKind::Inside);
}
#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::{Harness, kittest::Queryable};
    #[test]
    fn catalog_filters_and_requires_confirmation() {
        let path = std::env::temp_dir().join(format!("zu-games-settings-{}.json", std::process::id()));
        let settings = Settings::load(&path);
        let mut page = GamesPage {
            loaded: true,
            games: web_games::parse(include_bytes!("../../src/web_games/featured.json"), false).unwrap(),
            ..Default::default()
        };
        for g in &page.games {
            page.pictures.slots.insert(g.thumb.clone(), Picture::Missing);
        }
        let mut h =
            Harness::builder().with_size([980., 740.]).with_accessibility_check(false).with_context_setup(theme::install).build_ui_state(
                |ui, (page, settings): &mut (GamesPage, Settings)| {
                    page.show(ui, settings, std::path::Path::new("test"), std::path::Path::new("test/FMHy"))
                },
                (page, settings),
            );
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Fireboy and Watergirl 6");
        h.get_by_role(Role::TextInput).focus();
        h.run_steps(2);
        h.get_by_role(Role::TextInput).type_text("forest");
        h.run_steps(3);
        assert!(h.query_by_label("Fireboy and Watergirl 6").is_none());
        h.get_by_label("Forest Fireboy and Watergirl");
        h.get_by_label("Clear").click();
        h.run_steps(3);
        h.get_by_label("Fireboy and Watergirl 6");
        h.get_by_label("Show 18+ games").click();
        h.run_steps(4);
        h.get_by_label("Cancel").click();
        h.run_steps(4);
        assert!(!h.state().1.web_games.adult);
        assert!(!h.state().0.confirm);
        h.get_by_label("Block ads").click();
        h.run_steps(3);
        assert!(!Settings::load(&path).web_games.block_ads);
        std::fs::remove_file(path).unwrap();
    }
}
