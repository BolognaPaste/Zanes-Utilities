//! Past scans: the saved scans on the left, and the comparison of two ticked scans on the right.

use std::time::{Duration, Instant};

use eframe::egui::{self, CentralPanel, FontId, Frame, Grid, Margin, Panel, RichText, ScrollArea, Ui};
use zanes_utilities::history::{self, Comparison, History, SavedFinding, SavedScan};

use super::saved_finding;
use crate::theme;

/// What the right-hand side shows after "Compare selected".
// Only one of these exists at a time, so the size gap between the variants costs nothing.
#[allow(clippy::large_enum_variant)]
enum Outcome {
    NeedTwo,
    Compared { a: SavedScan, b: SavedScan, result: Comparison },
}

#[derive(Default)]
pub struct HistoryPage {
    /// Ids of the ticked scans.
    ticked: Vec<String>,
    outcome: Option<Outcome>,
    /// "Clear all" was clicked once; a second click before this moment clears.
    clear_armed_until: Option<Instant>,
}

impl HistoryPage {
    /// Ticks the two newest scans and compares them (used by `--compare`).
    pub fn compare_newest_two(&mut self, history: &History) {
        self.ticked = history.scans.iter().take(2).map(|s| s.id.clone()).collect();
        self.compare(history);
    }

    fn compare(&mut self, history: &History) {
        // A and B follow the order of the list, newest first, as in the original.
        let picked: Vec<&SavedScan> = history.scans.iter().filter(|s| self.ticked.contains(&s.id)).collect();
        self.outcome = Some(match picked.as_slice() {
            [a, b] => Outcome::Compared { a: (*a).clone(), b: (*b).clone(), result: history::compare(a, b) },
            _ => Outcome::NeedTwo,
        });
    }

    pub fn show(&mut self, ui: &mut Ui, history: &mut History) {
        theme::title(ui, "Past scans");
        ui.add_space(8.0);
        // Scans can disappear (cleared here, or pushed out by newer ones); drop ticks for scans that are gone.
        self.ticked.retain(|id| history.get(id).is_some());

        Panel::bottom("past-status").show_separator_line(false).frame(Frame::new().inner_margin(Margin::symmetric(4, 6))).show(ui, |ui| {
            theme::status_line(ui, "Tick two scans to compare them", self.ticked.len() == 2);
        });

        Panel::left("past-side").exact_size(300.0).resizable(false).show_separator_line(false).frame(theme::card()).show(ui, |ui| {
            ui.label(theme::strong("Past scans").size(16.0));
            ui.label(theme::muted("Saved on this PC only").size(12.5));
            ui.add_space(10.0);
            theme::section(ui, "Saved scans");
            if history.save_failed {
                ui.label(RichText::new("The history file could not be saved, so new scans are not being kept.").color(theme::pal().bad));
            }

            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                if !history.scans.is_empty() {
                    self.buttons(ui, history);
                    ui.add_space(4.0);
                }
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    if history.scans.is_empty() {
                        ui.add_space(8.0);
                        ui.label(theme::strong("No scans yet"));
                        ui.label(theme::muted("Scan a crash file and it will be listed here.").size(12.5));
                        return;
                    }
                    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        for scan in &history.scans {
                            self.scan_row(ui, scan);
                        }
                    });
                });
            });
        });

        CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 16, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                match &self.outcome {
                    Some(Outcome::Compared { a, b, result }) => comparison(ui, a, b, result),
                    other => {
                        if matches!(other, Some(Outcome::NeedTwo)) {
                            ui.label(RichText::new("Tick exactly two scans to compare.").color(theme::pal().bad));
                            ui.add_space(4.0);
                        }
                        super::hero(
                            ui,
                            "Compare two scans",
                            "Every file you scan is saved here, on this PC only. Tick two scans on the left, then press Compare selected.",
                            |_| {},
                        );
                    }
                }
            });
        });
    }

    /// The three actions under the list. "Clear all" needs a second click within four seconds.
    fn buttons(&mut self, ui: &mut Ui, history: &mut History) {
        let width = ui.available_width();
        let armed = self.clear_armed_until.is_some_and(|until| Instant::now() < until);
        if !armed {
            self.clear_armed_until = None;
        }
        // Laid out bottom-up, so the last button comes first.
        if ui.add_sized([width, 30.0], egui::Button::new(if armed { "Click again to confirm" } else { "Clear all" })).clicked() {
            if armed {
                history.clear();
                self.ticked.clear();
                self.outcome = None;
                self.clear_armed_until = None;
            } else {
                self.clear_armed_until = Some(Instant::now() + Duration::from_secs(4));
                ui.ctx().request_repaint_after(Duration::from_secs(4));
            }
        }
        if ui.add_sized([width, 30.0], egui::Button::new("Delete selected")).clicked() {
            history.remove(&self.ticked);
            self.ticked.clear();
        }
        if ui.add_sized([width, 30.0], theme::primary_button("Compare selected")).clicked() {
            self.compare(history);
        }
    }

    fn scan_row(&mut self, ui: &mut Ui, scan: &SavedScan) {
        let mut ticked = self.ticked.contains(&scan.id);
        ui.horizontal_top(|ui| {
            if ui.checkbox(&mut ticked, "").changed() {
                if ticked {
                    self.ticked.push(scan.id.clone());
                } else {
                    self.ticked.retain(|id| id != &scan.id);
                }
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add(egui::Label::new(theme::strong(&scan.name)).truncate());
                ui.label(theme::muted(history::local_time(scan.at)).size(12.0));
                let top = scan.f.first().map_or("No known crash pattern", |f| f.t.as_str());
                ui.add(egui::Label::new(theme::muted(top).size(12.0)).truncate());
            });
        });
        ui.add_space(4.0);
    }
}

fn finding_list(ui: &mut Ui, title: &str, findings: &[SavedFinding]) {
    theme::heading(ui, title);
    if findings.is_empty() {
        ui.label(theme::muted("None"));
    }
    for finding in findings {
        saved_finding(ui, finding);
    }
}

fn comparison(ui: &mut Ui, a: &SavedScan, b: &SavedScan, result: &Comparison) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Comparison").font(FontId::new(20.0, theme::display())));
        ui.label(theme::strong(result.verdict));
        ui.add_space(4.0);

        let column = ((ui.available_width() - 150.0 - 2.0 * 16.0) / 2.0).max(140.0);
        Grid::new("comparison").num_columns(3).striped(true).min_col_width(130.0).max_col_width(column).spacing([16.0, 6.0]).show(
            ui,
            |ui| {
                ui.label("");
                for (letter, scan) in [("A", a), ("B", b)] {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add(egui::Label::new(theme::strong(format!("{letter}: {}", scan.name))).wrap());
                        ui.label(theme::muted(history::local_time(scan.at)).size(12.0));
                    });
                }
                ui.end_row();
                for (label, in_a, in_b) in &result.rows {
                    // Rows where the two scans differ stand out.
                    let color = if in_a == in_b { theme::pal().fg } else { theme::pal().warn };
                    ui.label(theme::muted(label));
                    ui.add(egui::Label::new(RichText::new(in_a).color(color)).wrap());
                    ui.add(egui::Label::new(RichText::new(in_b).color(color)).wrap());
                    ui.end_row();
                }
            },
        );

        finding_list(ui, "Causes in both", &result.both);
        finding_list(ui, "Only in A", &result.only_a);
        finding_list(ui, "Only in B", &result.only_b);
    });
}
