//! Embedded FMHY directory and its Settings section.
mod browser;
pub(crate) use browser::Filter;
pub mod popup;
use crate::theme;
use browser::Browser;
use eframe::egui::{self, Ui};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, channel},
    },
    time::{Duration, Instant},
};
use zanes_utilities::{
    fmhy::{self, HOME, Preferences, Report},
    settings::Settings,
};

#[derive(Default)]
pub struct Fmhy {
    dir: PathBuf,
    browser: Option<Browser>,
    hidden: bool,
    failed: bool,
    windows: popup::Windows,
    draft: Option<Preferences>,
    feedback: String,
    filter_error: String,
    error: String,
    loading: Option<Receiver<Report>>,
    checked: Option<Instant>,
    report: Option<Report>,
}
impl Fmhy {
    pub fn new(dir: &Path) -> Self {
        Self { dir: dir.join("FMHY"), ..Default::default() }
    }
    pub fn hook(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.windows.hook()
    }
    pub fn busy(&self) -> bool {
        self.loading.is_some()
    }
    pub fn navigating(&self) -> bool {
        self.browser.as_ref().is_some_and(|b| !b.loaded)
    }
    pub fn stop(&mut self) {
        self.browser = None;
        self.windows.stop();
        self.draft = None;
        self.feedback.clear();
        self.failed = false;
        self.error.clear();
    }
    pub fn hide(&mut self) {
        if !self.hidden
            && let Some(b) = &self.browser
        {
            let _ = b.view.evaluate_script("document.querySelectorAll('video,audio').forEach(v=>v.pause())");
            let _ = b.view.set_visible(false);
            self.hidden = true;
        }
    }
    pub(crate) fn game_filters(&mut self, ctx: &egui::Context, enabled: bool) -> &Path {
        if enabled {
            self.update(ctx, false);
        }
        &self.dir
    }
    fn update(&mut self, ctx: &egui::Context, force: bool) {
        if self.loading.is_some() || !force && self.checked.is_some_and(|t| t.elapsed() < Duration::from_secs(3600)) {
            return;
        }
        let dir = self.dir.clone();
        let ctx = ctx.clone();
        let (tx, rx) = channel();
        self.loading = Some(rx);
        self.checked = Some(Instant::now());
        std::thread::spawn(move || {
            let _ = tx.send(fmhy::update(&dir, force));
            ctx.request_repaint();
        });
    }
    pub fn poll(&mut self) {
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(r) => {
                    self.filter_error.clear();
                    self.report = Some(r);
                    self.windows.notify(None);
                    self.loading = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.loading = None;
                    self.filter_error = "Could not build the filter lists.".into()
                }
                _ => {}
            }
        }
    }
    fn open(&mut self, i: usize, url: String, block: bool) {
        self.error.clear();
        if let Err(e) = self.windows.open(i, url, &self.dir, block) {
            self.error = format!("Could not open the page. {e}")
        }
    }
    pub fn show(&mut self, ui: &mut Ui, frame: &eframe::Frame, prefs: &Preferences) -> bool {
        if prefs.block {
            self.update(ui.ctx(), false)
        }
        let mut settings = false;
        let mut outside = None;
        ui.horizontal_wrapped(|ui| {
            theme::title(ui, "FMHY");
            if let Some(b) = &mut self.browser {
                if self.hidden {
                    let _ = b.view.set_visible(true);
                    self.hidden = false;
                }
                outside = b.poll();
                b.controls(ui, HOME);
            } else if self.failed && ui.button("Retry").clicked() {
                self.failed = false;
                self.error.clear();
            }
        });
        ui.add_space(4.);
        ui.horizontal_wrapped(|ui| {
            for (i, l) in prefs.links.iter().enumerate() {
                let empty = l.url.is_empty();
                let name = if empty { format!("+  Link {}", i + 1) } else { l.name.clone() };
                let hint = if empty { "Set up this shortcut in Settings" } else { &l.url };
                if ui.add(egui::Button::new(name).min_size(egui::vec2(84., 29.))).on_hover_text(hint).clicked() {
                    if empty { settings = true } else { self.open(i, l.url.clone(), prefs.block) }
                }
            }
            if ui.button("Edit links").clicked() {
                settings = true;
            }
            let state = if !prefs.block {
                "Blocking off"
            } else if self.loading.is_some() {
                "Updating filters…"
            } else if self.report.as_ref().is_some_and(|r| r.saved) {
                "Filters ready"
            } else {
                "Basic filtering"
            };
            ui.label(theme::muted(state).size(12.));
        });
        if let Some(url) = outside {
            self.open(4, url, prefs.block)
        }
        if !self.error.is_empty() {
            ui.colored_label(theme::pal().warn, &self.error);
        }
        ui.add_space(6.);
        if settings {
            self.hide();
            return true;
        }
        if let Some(b) = &mut self.browser {
            b.layout(ui)
        } else if !self.failed {
            match Browser::open(frame, ui, &self.dir, HOME, None) {
                Ok(b) => self.browser = Some(b),
                Err(e) => {
                    self.failed = true;
                    self.error = format!("Could not open FMHY in WebView2. {e}")
                }
            }
            ui.ctx().request_repaint();
        }
        false
    }
    pub fn unsaved_links(&self, settings: &Settings) -> bool {
        self.draft.as_ref().is_some_and(|draft| draft.links != settings.fmhy.links)
    }
    pub fn shortcuts(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let prefs = &settings.fmhy;
        let draft = self.draft.get_or_insert_with(|| prefs.clone());
        ui.label(theme::muted("Leave the name blank to use the site name. Clear both fields to remove."));
        ui.add_space(8.);
        let mut save = false;
        for (i, l) in draft.links.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(theme::strong(format!("{}", i + 1)));
                let width = ui.available_width();
                let a = ui.add(egui::TextEdit::singleline(&mut l.name).hint_text("Name").char_limit(24).desired_width(width * 0.29));
                let b = ui.add(
                    egui::TextEdit::singleline(&mut l.url)
                        .hint_text("https://example.org")
                        .char_limit(8192)
                        .desired_width(ui.available_width() - 12.),
                );
                if a.changed() || b.changed() {
                    self.feedback.clear()
                }
                save |= (a.lost_focus() || b.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
            });
        }
        ui.horizontal(|ui| {
            save |= ui.add(theme::primary_button("Save links")).clicked();
            if ui.button("Reset edits").clicked() {
                *draft = prefs.clone();
                self.feedback.clear();
            }
        });
        if save {
            draft.block = prefs.block;
            match draft.normalized() {
                Ok(next) => {
                    let previous = std::mem::replace(&mut settings.fmhy, next.clone());
                    settings.save();
                    if settings.save_failed {
                        settings.fmhy = previous;
                        self.feedback = "Could not save your shortcuts.".into()
                    } else {
                        *draft = next;
                        self.feedback = "Saved. Open FMHY to use your shortcuts.".into()
                    }
                }
                Err(e) => self.feedback = e,
            }
        }
        if !self.feedback.is_empty() {
            ui.label(&self.feedback);
        }
    }
    pub fn blocker(&mut self, ui: &mut Ui, settings: &mut Settings, preview: bool) {
        let mut block = settings.fmhy.block;
        if ui.checkbox(&mut block, theme::strong("Block ads and trackers")).changed() {
            self.filter_error.clear();
            settings.fmhy.block = block;
            settings.save();
            if settings.save_failed {
                settings.fmhy.block = !block;
                block = !block;
                self.filter_error = "Could not save the blocker setting.".into()
            }
            self.windows.notify(Some(block));
        }
        if ui.checkbox(&mut settings.web_games.block_ads, "Block ads in Web games").changed() {
            settings.save();
            if settings.save_failed {
                settings.web_games.block_ads = !settings.web_games.block_ads;
                self.filter_error = "Could not save the game blocker setting.".into();
            } else {
                self.filter_error.clear();
            }
        }
        ui.label(theme::muted("FMHY and Web games share weekly lists. Reopen games after changing blocking."));
        if !self.filter_error.is_empty() {
            ui.colored_label(theme::pal().warn, &self.filter_error);
        }
        ui.add_space(8.);
        if (block || settings.web_games.block_ads) && !preview && ui.is_rect_visible(ui.min_rect()) {
            self.update(ui.ctx(), false)
        }
        if ui.add_enabled(self.loading.is_none() && !preview, egui::Button::new("Update filter lists now")).clicked() {
            self.update(ui.ctx(), true)
        }
        if self.loading.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking saved lists and downloading updates…");
            });
        }
        if let Some(r) = &self.report {
            ui.label(format!(
                "{} of {} lists  ·  {} filter lines  ·  {}",
                r.available.len(),
                fmhy::LISTS.len(),
                r.lines,
                zanes_utilities::shred::size_text(r.bytes)
            ));
            if !r.saved {
                ui.colored_label(theme::pal().warn, "No complete cache saved. Built-in blocking is available offline.");
            }
            if !r.stale.is_empty() {
                ui.label(format!("Update failed for {}. Keeping any saved copies.", r.stale.join(", ")));
            }
            ui.collapsing("Filter sources", |ui| {
                for (name, url) in fmhy::LISTS {
                    ui.horizontal(|ui| {
                        ui.hyperlink_to(name, url);
                        ui.label(theme::muted(if r.available.contains(&name) { "Available" } else { "Unavailable" }));
                    });
                }
            });
        }
    }
}
