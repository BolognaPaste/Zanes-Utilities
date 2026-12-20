//! The Game library's card on Home: up to six favorites as small tiles that start the game with one click (the `.gq`
//! quick-launch buttons of `homeRender` in app.js).

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontId, Id, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, load::SizedTexture,
    text::LayoutJob, vec2,
};
use zanes_utilities::library::{art::Kind, hue};

use super::{LibraryPage, hsl, paint_art};
use crate::theme;

/// The Electron app shows at most six favorites on Home.
const MOST: usize = 6;
/// One quick-launch tile, the gap between tiles, and the row they sit in (2 px taller, room for the hover lift).
const TILE: Vec2 = Vec2::new(40.0, 60.0);
const GAP: f32 = 8.0;
const ROW: f32 = 62.0;

impl LibraryPage {
    /// The top of the Game library card on Home: the favorites, sorted by name, as small tiles. A click starts the game.
    pub fn home_preview(&mut self, ui: &mut Ui) {
        if self.library.games.is_empty() {
            ui.label(theme::muted("No games yet. Add your games in the Game library.").size(12.5));
            return;
        }
        // Owned copies, so the library is not borrowed while the tiles are drawn and played.
        let favorites: Vec<(String, String, String)> =
            self.library.favorites().into_iter().take(MOST).map(|game| (game.id.clone(), game.name.clone(), game.app.clone())).collect();
        if favorites.is_empty() {
            ui.label(theme::muted("No favorites yet. Right-click a game in the library and choose Add to Favorites.").size(12.5));
            return;
        }
        let ctx = ui.ctx().clone();
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        // As many as fit on the card, at least one.
        let fit = (((row.width() + GAP) / (TILE.x + GAP)).floor() as usize).max(1);
        let shade = self.shade(&ctx);
        let p = theme::pal();
        let radius = CornerRadius::same(p.radius_inset);
        let mut play = None;
        for (index, (id, name, app)) in favorites.iter().take(fit).enumerate() {
            let rect = Rect::from_min_size(row.left_top() + vec2(index as f32 * (TILE.x + GAP), ROW - TILE.y), TILE);
            let label = format!("Play {name}");
            let response = ui.interact(rect, Id::unique(("home-fav", id.as_str())), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.as_str()));
            let response = response.on_hover_text(label.as_str()).on_hover_cursor(CursorIcon::PointingHand);
            if ui.is_rect_visible(rect) {
                // As in the Electron app, a hovered or keyboard-focused tile rises 2 px and gets a bright accent rim.
                let lift = ctx.animate_bool_with_time(response.id.with("lift"), response.hovered() || response.has_focus(), 0.15);
                let rect = rect.translate(vec2(0.0, -2.0 * lift));
                let picture = self.covers.get(&ctx, app, Kind::Cover);
                paint_tile(ui, rect, radius, name, picture, shade);
                let rim = Stroke::new(1.0 + lift, theme::fx::mix(theme::rim(0.2), p.accent, lift));
                ui.painter().rect_stroke(rect, radius, rim, StrokeKind::Inside);
            }
            if response.clicked() {
                play = Some(id.clone());
            }
        }
        if let Some(id) = play {
            self.play(&ctx, &id);
        }
    }

    /// Draws the library's corner messages while Home is showing ("Starting …", or why a game could not start), and
    /// finishes a file picker opened from Home: a favorite added by hand without a .exe asks for one first.
    pub fn show_toasts(&mut self, ctx: &egui::Context) {
        self.show_dialogs(ctx);
        self.toasts.show(ctx);
    }

    /// How many games the library holds, and how many of them are favorites.
    pub fn counts(&self) -> (usize, usize) {
        (self.library.games.len(), self.library.games.iter().filter(|game| game.fav).count())
    }
}

/// One quick-launch tile: the cover picture, or a coloured tile with the name. (`paint_art` wraps the name 20 px inside
/// the tile, which leaves no room on a 40 px tile, so the coloured tile is drawn here with a smaller margin.)
fn paint_tile(ui: &Ui, rect: Rect, radius: CornerRadius, name: &str, picture: Option<SizedTexture>, shade: SizedTexture) {
    if picture.is_some() {
        paint_art(ui, rect, radius, name, picture, shade, 10.0);
        return;
    }
    egui::Image::new(shade).tint(hsl(f32::from(hue(name)), 0.55, 0.24)).corner_radius(radius).paint_at(ui, rect);
    let mut job = LayoutJob::simple(name.to_owned(), FontId::new(9.5, theme::display()), Color32::WHITE, (rect.width() - 6.0).max(1.0));
    job.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(job);
    // A galley's rect is relative to where it is drawn, whatever its alignment, so this centres it in the tile.
    let at = rect.center() - galley.rect.center().to_vec2();
    ui.painter().with_clip_rect(rect).galley(at, galley, Color32::WHITE);
}
