//! Home: the console header (with a status ticker on the Cyberdeck) and one card per tool. The Game library card shows
//! your favorites, one click from launching.

use std::time::Duration;

use eframe::egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Layout, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, vec2,
};
use zanes_utilities::history::{self, History, MAX_SCANS};
use zanes_utilities::settings::Skin;
use zanes_utilities::shred::{Totals, count_text, size_text};

use crate::app::{Page, TOOL_COUNT, native_tools};
use crate::pages::library::LibraryPage;
use crate::theme;

const CARDS: [Page; 12] = [
    Page::Library,
    Page::Crash,
    Page::History,
    Page::Phone,
    Page::Optimizer,
    Page::Media,
    Page::WebGames,
    Page::Fmhy,
    Page::Drivers,
    Page::Shredder,
    Page::Vault,
    Page::Ssh,
];
const CARD_HEIGHT: f32 = 198.0;
const GAP: f32 = 14.0;

/// Returns the page to open when a card is clicked.
pub fn show(
    ui: &mut Ui,
    history: &History,
    shredded: &Totals,
    library: &mut LibraryPage,
    drivers: Option<&zanes_utilities::drivers::Summary>,
    manage: &mut bool,
) -> Option<Page> {
    let mut go = None;
    let deck = theme::skin() == Skin::Cyberdeck;
    let stats = history::stats(&history.scans);
    let counts = library.counts();
    let available = native_tools().count();
    if deck {
        theme::harbor(ui);
        theme::ticker(ui, &status_feed(&stats, shredded, counts));
    } else {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::split_row(
                ui,
                |ui| {
                    ui.vertical(|ui| {
                        let name = theme::fx::decode(ui, "home-name", "Zane's Utilities");
                        ui.label(RichText::new(name).font(FontId::new(30.0, theme::display())));
                        let console = "Bridge console";
                        ui.label(theme::muted(format!("{console}  \u{b7}  {available} of {TOOL_COUNT} tools available")));
                    });
                },
                |ui| {
                    let now = chrono::Local::now();
                    ui.vertical(|ui| {
                        ui.with_layout(Layout::top_down(Align::Max), |ui| {
                            ui.label(
                                RichText::new(now.format("%H:%M:%S").to_string())
                                    .font(FontId::new(26.0, theme::display()))
                                    .color(theme::pal().accent),
                            );
                            ui.label(theme::muted(now.format("%a, %b %-d").to_string()).size(12.5));
                        });
                    });
                },
            );
        });
    }
    // The clock ticks once a second.
    ui.ctx().request_repaint_after(Duration::from_millis(1000 - u64::from(chrono::Local::now().timestamp_subsec_millis()).min(999)));
    ui.add_space(6.0);

    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Quick access").font(FontId::new(21., theme::display())));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Manage data").clicked() {
                    *manage = true;
                }
                if deck {
                    ui.label(theme::muted(format!("{available} of {TOOL_COUNT} tools available")).size(13.));
                }
            });
        });
        ui.add_space(4.);
        let width = ui.available_width() - 10.0;
        let columns = (((width + GAP) / (280.0 + GAP)).floor() as usize).clamp(1, 4);
        let card = vec2((width - GAP * (columns as f32 - 1.0)) / columns as f32, if deck { 184. } else { CARD_HEIGHT });
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        for (row_index, row) in CARDS.chunks(columns).enumerate() {
            ui.horizontal(|ui| {
                for (column, page) in row.iter().enumerate() {
                    let description = drivers.filter(|_| *page == Page::Drivers).map(|s| {
                        format!(
                            "{}\n{}",
                            s.label(),
                            s.names.first().map(String::as_str).unwrap_or("No updates were offered.").chars().take(56).collect::<String>()
                        )
                    });
                    if tool_card(
                        ui,
                        *page,
                        row_index * columns + column,
                        card,
                        (&stats, shredded),
                        library,
                        description.as_deref().unwrap_or(page.blurb()),
                    ) {
                        go = Some(*page);
                    }
                }
            });
        }
    });
    go
}

/// Label and value lines shown at the top of a card, or the sentence shown while there are no numbers yet.
fn preview(page: Page, stats: &history::Stats, shredded: &Totals) -> Result<Vec<(&'static str, String)>, &'static str> {
    if page == Page::Shredder {
        if shredded.is_empty() {
            return Err("Nothing shredded yet. The totals show up here after the first shred.");
        }
        return Ok(vec![
            ("Data shredded", size_text(shredded.bytes)),
            ("Files", count_text(shredded.files)),
            ("Folders", count_text(shredded.folders)),
        ]);
    }
    // Only the crash analyzer, past scans and the shredder have numbers to show.
    if !matches!(page, Page::Crash | Page::History) {
        return Ok(Vec::new());
    }
    if stats.scans == 0 {
        return Err("No scans yet. Analyze a crash file and the numbers show up here.");
    }
    Ok(match page {
        Page::Crash => vec![
            ("Files analyzed", stats.scans.to_string()),
            ("Known crash pattern", format!("{} of {}", stats.recognized, stats.scans)),
            (
                "Most common cause",
                match &stats.most_common {
                    Some((cause, n)) if *n > 1 => format!("{cause} (\u{d7}{n})"),
                    Some((cause, _)) => cause.clone(),
                    None => "None recognized".to_owned(),
                },
            ),
        ],
        Page::History => vec![
            ("Saved scans", format!("{} of {MAX_SCANS}", stats.scans)),
            ("Last scan", stats.last_at.map(|at| history::ago(at, history::now_ms())).unwrap_or_default()),
            ("Repeat crashes", if stats.repeats > 0 { format!("{} scans", stats.repeats) } else { "None".to_owned() }),
        ],
        _ => Vec::new(),
    })
}

/// The line scrolling along the bottom of the Cyberdeck header: what the rebuilt tools have been doing.
fn status_feed(stats: &history::Stats, shredded: &Totals, (games, favorites): (usize, usize)) -> String {
    let mut feed = vec!["SYSTEM ONLINE".to_owned()];
    feed.push(format!("GAME LIBRARY: {games} GAME{}, {favorites} FAVORITE{}", plural(games), plural(favorites)));
    feed.push(format!("CRASH ANALYZER: {} SCANS, {} RECOGNIZED", stats.scans, stats.recognized));
    if let Some((cause, n)) = &stats.most_common {
        feed.push(format!("TOP CAUSE: {} (x{n})", cause.to_uppercase()));
    }
    feed.push(format!("SHREDDER: {} DESTROYED IN {} FILES", size_text(shredded.bytes), count_text(shredded.files)));

    feed.join("   ///   ")
}

/// "S" unless there is exactly one.
fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "S" }
}

/// One clickable tool card. Returns true when clicked.
fn tool_card(
    ui: &mut Ui,
    page: Page,
    index: usize,
    size: eframe::egui::Vec2,
    (stats, shredded): (&history::Stats, &Totals),
    library: &mut LibraryPage,
    description: &str,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let p = theme::pal();
    let deck = theme::skin() == Skin::Cyberdeck;
    response.widget_info(|| eframe::egui::WidgetInfo::labeled(eframe::egui::Role::Button, true, page.title()));
    let hot = response.hovered() || response.has_focus();
    let lift = if deck && !theme::animated() {
        if hot { 1. } else { 0. }
    } else {
        ui.ctx().animate_bool_with_time(response.id.with("lift"), hot, 0.17)
    };
    let fill = theme::fx::mix(p.glass, p.glass_hi, lift);
    let rect = if deck && theme::animated() { rect.translate(vec2(0., -2. * lift)) } else { rect };
    let tint = theme::icons::tint(page);
    let edge = if deck { theme::fx::mix(p.border, tint, 0.12 + lift * 0.75) } else { theme::rim(0.22 + 0.28 * lift) };
    ui.painter().rect(rect, CornerRadius::same(p.radius_card), fill, Stroke::new(1., edge), StrokeKind::Inside);
    let inner = rect.shrink(16.);
    if deck {
        deck_heading(ui, rect, page, tint, lift, index);
        if !matches!(page, Page::Library | Page::History | Page::Crash | Page::Shredder) {
            let text = ui.painter().layout(description.to_owned(), FontId::proportional(13.5), p.muted, inner.width());
            ui.painter().galley(inner.left_top() + vec2(0., 47.), text, p.muted);
        }
    }
    let mut body = inner;
    if deck {
        body.min.y += 47.;
    }
    let mut content = ui.new_child(UiBuilder::new().max_rect(body).layout(Layout::top_down(Align::Min)));
    content.set_clip_rect(rect.intersect(ui.clip_rect()));
    content.spacing_mut().item_spacing.y = 4.0;

    // The top of the card shows live numbers, favorite games or a short description.
    if deck && !matches!(page, Page::Library | Page::Crash | Page::Shredder | Page::History) {
        // The description above replaces the old status badges.
    } else if page == Page::Optimizer {
        theme::tag(&mut content, "Games + Windows", theme::pal().accent);
    } else if page == Page::WebGames {
        theme::tag(&mut content, "17 categories", theme::pal().accent);
    } else if page == Page::Library {
        library.home_preview(&mut content);
    } else {
        match preview(page, stats, shredded) {
            Err(nothing_yet) => {
                let text = if deck { page.blurb() } else { nothing_yet };
                content.label(theme::muted(text).size(if deck { 13.5 } else { 12.5 }));
            }
            Ok(rows) => {
                for (label, value) in rows {
                    let line = content.available_rect_before_wrap();
                    let (row, _) = content.allocate_exact_size(vec2(line.width(), 17.0), Sense::hover());
                    let painter = content.painter();
                    let label_font = FontId::new(12.5, eframe::egui::FontFamily::Proportional);
                    let label_width = painter.text(row.left_center(), Align2::LEFT_CENTER, label, label_font, theme::pal().muted).width();
                    // A long value is cut short so it never runs into its label.
                    let font = FontId::new(12.5, theme::bold());
                    let room = row.width() - label_width - 10.0;
                    let fits = |text: &str| painter.layout_no_wrap(text.to_owned(), font.clone(), theme::pal().fg).size().x <= room;
                    let mut value = value;
                    if !fits(&value) {
                        let mut kept: Vec<char> = value.chars().collect();
                        while kept.pop().is_some() && !fits(&kept.iter().chain(&['\u{2026}']).collect::<String>()) {}
                        value = kept.into_iter().chain(['\u{2026}']).collect();
                    }
                    painter.text(row.right_center(), Align2::RIGHT_CENTER, value, font.clone(), theme::pal().fg);
                }
            }
        }
    }

    if deck {
        let caption = match page {
            Page::Library => "Open library",
            Page::Crash => "Analyze a file",
            Page::History => "View scans",
            Page::Optimizer => "Tune settings",
            Page::Media => "Open player",
            Page::WebGames => "Browse games",
            Page::Fmhy => "Browse directory",
            Page::Drivers => "Check drivers",
            Page::Phone => "Open Phone Link",
            Page::Ssh => "Open terminal",
            Page::Shredder => "Open shredder",
            Page::Vault => "Open vault",
            _ => "Open",
        };
        ui.painter().text(inner.left_bottom(), Align2::LEFT_BOTTOM, caption, FontId::new(13., theme::bold()), tint);
        return response.on_hover_cursor(CursorIcon::PointingHand).clicked();
    }
    // The title sits at a fixed height so the cards line up; "Open" stays at the bottom.
    let painter = ui.painter().with_clip_rect(rect);
    let title_color = Color32::WHITE;
    let title_top = inner.top() + 70.0;
    painter.text(
        eframe::egui::pos2(inner.left(), title_top),
        Align2::LEFT_TOP,
        page.title(),
        FontId::new(16.0, theme::bold()),
        title_color,
    );
    let blurb = painter.layout(
        description.to_owned(),
        FontId::new(13.0, eframe::egui::FontFamily::Proportional),
        theme::pal().muted,
        inner.width(),
    );
    painter.galley(eframe::egui::pos2(inner.left(), title_top + 24.0), blurb, theme::pal().muted);
    let open_color = p.accent;
    let open = format!("Open {}", page.title());
    painter.text(inner.left_bottom(), Align2::LEFT_BOTTOM, open, FontId::new(12.5, theme::bold()), open_color);

    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// Lit tool symbol, directional arrow and signal graph. The graph is decorative.
fn deck_heading(ui: &Ui, rect: eframe::egui::Rect, page: Page, tint: Color32, lift: f32, index: usize) {
    use eframe::egui::{Rect, Shape, Vec2};
    let p = ui.painter().with_clip_rect(rect.shrink(1.));
    let inner = rect.shrink(16.);
    let center = inner.left_top() + vec2(16., 16.);
    p.rect_filled(Rect::from_center_size(center, Vec2::splat(34.)), 9., tint.gamma_multiply(0.115 + 0.07 * lift));
    theme::icons::icon(&p, page, center, 20. + lift * 1.5, tint);
    p.text(center + vec2(28., 0.), Align2::LEFT_CENTER, page.title(), FontId::new(17., theme::bold()), theme::pal().fg);
    let live = theme::fx::live();
    let t = if live { theme::fx::now(ui.ctx()) as f32 } else { 0. };
    let arrow = inner.right_top() + vec2(-7., 14.) + if live { vec2(2., -2.) * lift } else { Vec2::ZERO };
    let stroke = Stroke::new(1.6, theme::fx::mix(theme::pal().muted, tint, lift));
    p.line_segment([arrow + vec2(-5., 5.), arrow + vec2(5., -5.)], stroke);
    p.add(Shape::line(vec![arrow + vec2(-4., -5.), arrow + vec2(5., -5.), arrow + vec2(5., 4.)], stroke));
    let right = inner.right_bottom() - vec2(0., 8.);
    let phase = t * 1.9 + index as f32 * 2.3;
    let amp = 4.5 + lift * 5.;
    let pointer = if live { ui.ctx().pointer_hover_pos().filter(|pos| rect.contains(*pos)) } else { None };
    if let Some(at) = pointer {
        let spot = Rect::from_center_size(at, Vec2::splat(224.));
        p.add(theme::fx::spot(spot, tint.gamma_multiply(0.13 * lift)));
    }
    for k in 0..21 {
        let u = k as f32 / 20.;
        let a = right - vec2((1. - u) * 80., 0.);
        let wave = (u * 8. + phase).sin() * (u * 13. - phase * 0.6).cos();
        let height = 1.5 + amp * wave.abs();
        p.line_segment([a - vec2(0., height), a + vec2(0., height)], Stroke::new(2., tint.gamma_multiply(0.28 + 0.5 * u + lift * 0.2)));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use eframe::egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use zanes_utilities::library::scan::Roots;
    use zanes_utilities::protect::Protection;

    use super::*;
    use crate::pages::library::ArtMode;

    /// A throwaway folder under the temp folder, removed when the test ends.
    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("zu-home-ui-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// What the Home page needs to draw itself.
    struct Home {
        history: History,
        library: LibraryPage,
        went: Option<Page>,
        manage: bool,
    }

    /// Home in a window-less test harness. Nothing is searched, no pictures are loaded and nothing can start.
    fn harness(sandbox: &Sandbox, library_json: Option<&str>) -> Harness<'static, Home> {
        if let Some(json) = library_json {
            fs::write(sandbox.0.join("library.json"), json).unwrap();
        }
        let library = LibraryPage::new(&sandbox.0, Protection::none(), Roots::default(), ArtMode::Off);
        let history = History::load(sandbox.0.join("history.json"));
        let mut harness = Harness::builder()
            .with_size([1100.0, 800.0])
            .with_accessibility_check(false)
            .with_context_setup(theme::install)
            .build_ui_state(
                |ui, home: &mut Home| {
                    if let Some(page) = show(ui, &home.history, &Totals::default(), &mut home.library, None, &mut home.manage) {
                        home.went = Some(page);
                    }
                },
                Home { history, library, went: None, manage: false },
            );
        harness.run_steps(3);
        harness
    }

    fn game(id: &str, app: &str, name: &str, fav: bool) -> String {
        let fav = if fav { r#","fav":true"# } else { "" };
        format!(r#"{{"store":"Steam","id":"{id}","app":"{app}","name":"{name}","dir":"{name}","size":0{fav}}}"#)
    }

    #[test]
    fn favorites_show_on_the_library_card_and_a_click_plays_without_leaving_home() {
        let sandbox = Sandbox::new("favorites");
        let names = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf"];
        let mut games: Vec<String> =
            names.iter().enumerate().map(|(n, name)| game(&format!("s{}", n + 1), &(n + 1).to_string(), name, true)).collect();
        games.push(game("s400", "400", "Portal", false));
        let json = format!("[{}]", games.join(","));
        let mut harness = harness(&sandbox, Some(&json));
        for name in &names[..6] {
            harness.get_by_role_and_label(Role::Button, &format!("Play {name}"));
        }
        assert!(harness.query_by_role_and_label(Role::Button, "Play Golf").is_none());
        assert!(harness.query_by_role_and_label(Role::Button, "Play Portal").is_none());
        harness.get_by_role_and_label(Role::Button, "Play Alpha").click();
        harness.run_steps(3);
        assert_eq!(harness.state().went, None);
    }

    #[test]
    fn the_library_card_says_what_to_do_without_favorites() {
        let empty = Sandbox::new("empty");
        let harness_empty = harness(&empty, None);
        harness_empty.get_by_label("No games yet. Add your games in the Game library.");

        let plain = Sandbox::new("plain");
        let json = format!("[{}]", game("s400", "400", "Portal", false));
        let harness_plain = harness(&plain, Some(&json));
        harness_plain.get_by_label("No favorites yet. Right-click a game in the library and choose Add to Favorites.");
    }

    #[test]
    fn manage_data_stays_on_home() {
        let sandbox = Sandbox::new("manage");
        let mut h = harness(&sandbox, None);
        h.get_by_role_and_label(Role::Button, "Manage data").click();
        h.run_steps(3);
        assert!(h.state().manage);
        assert_eq!(h.state().went, None);
    }

    #[test]
    fn clicking_a_card_opens_its_tool() {
        let sandbox = Sandbox::new("navigate");
        let mut h = harness(&sandbox, None);
        h.get_by_role_and_label(Role::Button, "Crash analyzer").click();
        h.run_steps(3);
        assert_eq!(h.state().went, Some(Page::Crash));
    }

    #[test]
    fn the_ticker_counts_games_and_favorites() {
        let feed = status_feed(&history::Stats::default(), &Totals::default(), (3, 1));
        let parts: Vec<&str> = feed.split("   ///   ").collect();
        assert_eq!(parts[1], "GAME LIBRARY: 3 GAMES, 1 FAVORITE");
        assert!(status_feed(&history::Stats::default(), &Totals::default(), (1, 0)).contains("GAME LIBRARY: 1 GAME, 0 FAVORITES"));
        assert_eq!(preview(Page::Vault, &history::Stats::default(), &Totals::default()), Ok(Vec::new()));
    }
}
