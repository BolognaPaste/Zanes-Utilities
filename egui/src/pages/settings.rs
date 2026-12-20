//! Local preferences, protected data and support reports.
mod diagnostics;
#[cfg(test)]
mod tests;
use super::lock::LockPage;
use crate::theme;
use diagnostics::Diagnostics;
use eframe::egui::{
    self, Button, CentralPanel, Color32, FontId, Frame, Margin, Panel, Rect, RichText, ScrollArea, Sense, Stroke, Ui, pos2, vec2,
};
use std::time::{Duration, Instant};
use zanes_utilities::settings::{Appearance, Settings, Skin};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Appearance,
    AppLock,
    DataProtection,
    Fmhy,
    Blocker,
    Diagnostics,
}
impl Section {
    const ALL: [Self; 6] = [Self::Appearance, Self::AppLock, Self::DataProtection, Self::Fmhy, Self::Blocker, Self::Diagnostics];
    pub fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "appearance" => Self::Appearance,
            "lock" => Self::AppLock,
            "data" => Self::DataProtection,
            "fmhy" => Self::Fmhy,
            "blocker" | "ad-blocker" => Self::Blocker,
            "diagnostics" => Self::Diagnostics,
            _ => return None,
        })
    }
    fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::AppLock => "App lock",
            Self::DataProtection => "Data protection",
            Self::Fmhy => "FMHY shortcuts",
            Self::Blocker => "Ad blocker",
            Self::Diagnostics => "Diagnostics",
        }
    }
}

pub enum Action {
    Appearance(Appearance),
    LockNow,
}

pub struct SettingsPage {
    current: Section,
    diagnostics: Diagnostics,
    started: Instant,
    init: Duration,
    preview: bool,
}
impl SettingsPage {
    pub fn new(started: Instant, preview: bool) -> Self {
        Self { current: Section::Appearance, diagnostics: Diagnostics::default(), started, init: started.elapsed(), preview }
    }
    pub fn go_to(&mut self, section: Section) {
        self.current = section
    }
    pub fn section(&self) -> Section {
        self.current
    }
    pub fn lock(&mut self) {
        self.diagnostics = Diagnostics::default()
    }

    pub fn show(&mut self, ui: &mut Ui, lock: &mut LockPage, fmhy: &mut super::fmhy::Fmhy, settings: &mut Settings) -> Option<Action> {
        let mut action = None;
        ui.horizontal(|ui| {
            theme::title(ui, "Settings");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(theme::muted(format!("v{}", env!("CARGO_PKG_VERSION"))));
            });
        });
        ui.add_space(10.);
        Panel::bottom("settings-status").show_separator_line(false).frame(Frame::new().inner_margin(Margin::symmetric(4, 6))).show(
            ui,
            |ui| {
                if settings.save_failed {
                    ui.colored_label(theme::pal().bad, "Could not save settings. Check the app data folder and available disk space.");
                } else if fmhy.unsaved_links(settings) {
                    if ui.link("Unsaved FMHY shortcuts").clicked() {
                        self.go_to(Section::Fmhy)
                    }
                } else {
                    theme::status_line(ui, "Settings are saved on this PC", true);
                }
            },
        );
        let width = (ui.available_width() * 0.235).clamp(170., 215.);
        Panel::left("settings-side")
            .exact_size(width)
            .resizable(false)
            .show_separator_line(false)
            .frame(theme::card().inner_margin(12.))
            .show(ui, |ui| {
                ScrollArea::vertical().id_salt("settings-menu").show(ui, |ui| {
                    for section in Section::ALL {
                        let group = match section {
                            Section::Appearance => Some("General"),
                            Section::AppLock => Some("Privacy"),
                            Section::Fmhy => Some("Browsing"),
                            Section::Diagnostics => Some("Support"),
                            _ => None,
                        };
                        if let Some(group) = group {
                            ui.add_space(if section == Section::Appearance { 4. } else { 11. });
                            theme::section(ui, group);
                        }
                        let on = self.current == section;
                        let text = if on { theme::strong(section.title()).size(14.) } else { RichText::new(section.title()).size(14.) };
                        let response = ui.add(Button::new(text).selected(on).min_size(vec2(ui.available_width(), 34.)));
                        if response.clicked() {
                            self.go_to(section)
                        }
                    }
                });
            });
        CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 14, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
            ScrollArea::vertical().id_salt(self.current).auto_shrink(false).show(ui, |ui| {
                ui.set_width(ui.available_width() - 10.);
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(self.current.title()).font(FontId::new(21., theme::display())));
                    ui.add_space(6.);
                    match self.current {
                        Section::Appearance => action = appearance(ui),
                        Section::AppLock => {
                            if lock.settings_card(ui) {
                                action = Some(Action::LockNow)
                            }
                        }
                        Section::DataProtection => lock.data_protection_card(ui),
                        Section::Fmhy => fmhy.shortcuts(ui, settings),
                        Section::Blocker => fmhy.blocker(ui, settings, self.preview),
                        Section::Diagnostics => self.diagnostics.show(ui, self.started, self.init, self.preview),
                    }
                });
            });
        });
        lock.show_toasts(ui.ctx());
        action
    }
}

fn appearance(ui: &mut Ui) -> Option<Action> {
    let before = theme::appearance();
    let mut chosen = before;
    ui.label(theme::muted("Choose a theme for all tools. Changes apply immediately."));
    ui.add_space(8.);
    ui.columns(2, |cols| {
        for (ui, skin) in cols.iter_mut().zip(Skin::ALL) {
            let selected = chosen.skin == skin;
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 112.), Sense::click());
            let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, skin.name()));
            preview(ui, rect, skin, selected, r.hovered() || r.has_focus());
            if r.clicked() {
                chosen.skin = skin
            }
            ui.radio_value(&mut chosen.skin, skin, theme::strong(skin.name()));
            let detail = match skin {
                Skin::Cyberdeck => "Neon waterfront and interactive skyline",
                Skin::Bridge => "Ice blue controls and a quiet starfield",
            };
            ui.label(theme::muted(detail).size(13.));
        }
    });
    ui.add_space(14.);
    ui.separator();
    ui.add_space(8.);
    theme::section(ui, "Motion");
    ui.checkbox(&mut chosen.animate, "Moving backdrop and effects");
    ui.label(theme::muted("Turn off motion for a still background, steady titles and no click ripples."));
    (chosen != before).then_some(Action::Appearance(chosen))
}

/// Small interactive swatches, drawn at the display scale of the current screen.
fn preview(ui: &Ui, r: Rect, skin: Skin, selected: bool, hot: bool) {
    let paint = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    let deck = skin == Skin::Cyberdeck;
    let accent = if deck { Color32::from_rgb(65, 239, 220) } else { Color32::from_rgb(132, 209, 255) };
    let tint = if deck { Color32::from_rgb(111, 43, 110) } else { Color32::from_rgb(21, 55, 95) };
    let dark = Color32::from_rgb(5, 12, 33);
    let offset = if hot && theme::animated() { theme::fx::wave(ui, 3.) * 5. } else { 0. };
    for i in 0..56 {
        let t = i as f32 / 56.;
        let k = if t < 0.7 { t / 0.7 } else { (1. - t) / 0.3 };
        paint.rect_filled(
            Rect::from_min_size(pos2(r.left(), r.top() + 2. * i as f32), vec2(r.width(), 2.1)),
            0.,
            theme::fx::mix(dark, tint, k * k),
        );
    }
    for i in 0..72 {
        let x = (i * 47 % 89) as f32 / 89.;
        let y = (i * i * 37 % 113) as f32 / 113.;
        paint.circle_filled(
            pos2(r.left() + x * r.width() + offset, r.top() + y * 80.),
            if i % 8 == 0 { 1. } else { 0.6 },
            accent.gamma_multiply(0.35 + x * 0.6),
        );
    }
    let center = pos2(r.left() + r.width() * 0.7 - offset, r.top() + 45.);
    if deck {
        let sun = Color32::from_rgb(255, 124, 137);
        paint.circle_filled(center, 27., sun.gamma_multiply(0.14));
        paint.circle_filled(center, 23., sun);
        for i in 0..6 {
            let y = i as f32 * 3.;
            let half = (529. - y * y).sqrt();
            paint.hline(center.x - half..=center.x + half, center.y + y, Stroke::new(1. + i as f32 * 0.22, tint));
        }
        let horizon = r.bottom() - 22.;
        for i in 0..31 {
            let x = r.left() + r.width() * i as f32 / 31.;
            let h = 12. + ((i * 37 + i * i * 17) % 49) as f32;
            let w = r.width() / 31.;
            paint.rect_filled(Rect::from_min_size(pos2(x, horizon - h), vec2(w + 0.5, h)), 0., dark);
            let light = if i % 3 == 0 { sun } else { accent };
            for j in 0..(h / 5.) as i32 {
                if (i + j) % 3 != 0 {
                    paint.hline(x + 1.5..=x + w * 0.58, horizon - h + 3. + j as f32 * 5., Stroke::new(1., light.gamma_multiply(0.7)));
                }
            }
            for j in 0..4 {
                paint.hline(x..=x + w * 0.67, horizon + 2. + ((i * 11 + j * 7) % 19) as f32, Stroke::new(1., light.gamma_multiply(0.35)));
            }
        }
    } else {
        let c = pos2(center.x, r.bottom() + r.width() * 0.75);
        let radius = r.width() * 0.75 + 42.;
        for i in (1..=6).rev() {
            paint.circle_stroke(c, radius + i as f32, Stroke::new(3., accent.gamma_multiply(0.045)));
        }
        paint.circle_filled(c, radius, dark);
        paint.circle_stroke(c, radius, Stroke::new(1.8, accent));
        paint.circle_filled(center - vec2(0., 8.), 11., accent);
        paint.circle_filled(center + vec2(3., -10.), 10.5, tint);
    }
    paint.rect_stroke(
        r,
        0.,
        Stroke::new(if selected { 2.5 } else { 1. }, if selected || hot { accent } else { theme::pal().border }),
        egui::StrokeKind::Inside,
    );
}
