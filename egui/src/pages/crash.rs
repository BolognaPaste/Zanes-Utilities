//! Crash analyzer: choose or drop crash files, and read the ranked findings for each.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{
    self, Align2, CentralPanel, CollapsingHeader, CornerRadius, CursorIcon, FontId, Frame, Grid, Margin, Panel, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, vec2,
};
use zanes_utilities::crash::{Report, XmlNode, scan_file};
use zanes_utilities::history::History;

use super::{dialog, finding_box};
use crate::theme;

/// A finished report as shown on the page.
struct Shown {
    report: Report,
    /// The text "Copy summary" puts on the clipboard.
    summary: String,
    copied: bool,
}

pub struct CrashPage {
    shown: Vec<Shown>,
    /// Files of the current batch still being scanned.
    pending: usize,
    /// Counts batches, so results from a batch that was replaced are ignored.
    batch: u64,
    results_in: Sender<(u64, Report)>,
    results_out: Receiver<(u64, Report)>,
    /// Holds the results scrolled to this offset (the `--scroll` testing option).
    pub scroll_to: Option<f32>,
    /// The file picker, while it is open.
    picking: Option<dialog::Paths>,
}

impl Default for CrashPage {
    fn default() -> Self {
        let (results_in, results_out) = channel();
        Self { shown: Vec::new(), pending: 0, batch: 0, results_in, results_out, scroll_to: None, picking: None }
    }
}

impl CrashPage {
    /// Starts scanning these files on a background thread, replacing whatever was shown.
    pub fn scan(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        self.batch += 1;
        self.shown.clear();
        self.pending = paths.len();
        let (batch, results, ctx) = (self.batch, self.results_in.clone(), ctx.clone());
        std::thread::spawn(move || {
            for path in paths {
                if results.send((batch, scan_file(&path))).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
    }

    /// True while files are still being scanned.
    pub fn busy(&self) -> bool {
        self.pending > 0
    }

    /// Collects finished scans. Each one that could be read is saved to Past scans.
    pub fn poll(&mut self, history: &mut History) {
        while let Ok((batch, mut report)) = self.results_out.try_recv() {
            if batch != self.batch {
                continue;
            }
            self.pending = self.pending.saturating_sub(1);
            report.sort_findings();
            if report.error.is_none() {
                history.add(&report);
            }
            self.shown.push(Shown { summary: report.summary(), report, copied: false });
        }
    }

    /// Opens the file picker. Its answer is handled in `show` once it closes.
    fn choose_files(&mut self, ctx: &egui::Context) {
        if self.picking.is_some() {
            return;
        }
        self.picking = Some(dialog::Pending::open(ctx, |dialog| {
            dialog
                .set_title("Choose crash files")
                .add_filter("Crash files", &["txt", "log", "xml", "dmp"])
                .add_filter("All files", &["*"])
                .pick_files()
        }));
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if let Some(answer) = self.picking.as_ref().and_then(dialog::Pending::poll) {
            self.picking = None;
            if let Some(paths) = answer.filter(|paths| !paths.is_empty()) {
                self.scan(paths, &ctx);
            }
        }
        theme::title(ui, "Game crash analyzer");
        ui.add_space(8.0);

        Panel::bottom("crash-status").show_separator_line(false).frame(Frame::new().inner_margin(Margin::symmetric(4, 6))).show(ui, |ui| {
            theme::status_line(ui, "Files are read on this PC and never uploaded", true);
        });

        Panel::left("crash-side").exact_size(250.0).resizable(false).show_separator_line(false).frame(theme::card()).show(ui, |ui| {
            ui.label(theme::strong("Crash analyzer").size(16.0));
            ui.label(theme::muted("Files never leave this PC").size(12.5));
            ui.add_space(10.0);
            theme::section(ui, "Files it reads");
            for (kind, detail) in
                [("Crash logs", ".txt, .log"), ("XML reports", "Event Log, Unreal CrashContext, WER, DxDiag"), ("Minidumps", ".dmp")]
            {
                ui.label(theme::strong(kind));
                ui.label(theme::muted(detail).size(12.5));
            }
            ui.add_space(10.0);
            theme::section(ui, "Good to know");
            ui.label(theme::muted("Several files can be scanned at once. Each scan is saved under Past scans.").size(12.5));
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                if ui.add_sized([ui.available_width(), 34.0], egui::Button::new("Choose crash files\u{2026}")).clicked() {
                    self.choose_files(&ctx);
                }
            });
        });

        CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 16, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
            let mut scroll = ScrollArea::vertical().auto_shrink(false);
            if let Some(offset) = self.scroll_to {
                scroll = scroll.vertical_scroll_offset(offset);
            }
            scroll.show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                super::hero(
                    ui,
                    "Analyze a crash",
                    "Drop in crash logs (.txt, .log, .xml) or Windows minidumps (.dmp). You get a ranked list of likely causes and what to try.",
                    |ui| {
                        if drop_zone(ui) {
                            self.choose_files(&ctx);
                        }
                        CollapsingHeader::new("Tips and limits").id_salt("crash-tips").show(ui, |ui| {
                            ui.label(theme::muted(
                                "This is pattern matching, not a full debugger. For deep analysis of a dump, open it in WinDbg or Visual \
                                 Studio with the game's symbols.",
                            ));
                        });
                    },
                );

                if self.busy() {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        let files = if self.pending == 1 { "1 file".to_owned() } else { format!("{} files", self.pending) };
                        ui.label(theme::muted(format!("Scanning {files}\u{2026}")));
                    });
                }
                for (index, shown) in self.shown.iter_mut().enumerate() {
                    ui.add_space(8.0);
                    ui.push_id(index, |ui| report_view(ui, shown));
                }
                ui.add_space(8.0);
            });
        });
    }
}

/// The big "choose or drop" target. Returns true when clicked.
fn drop_zone(ui: &mut Ui) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width().min(560.0), 92.0), Sense::click());
    let dragging = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
    let lit = dragging || response.hovered();
    let fill = if lit { theme::pal().accent.gamma_multiply(0.10) } else { theme::pal().inset.gamma_multiply(0.75) };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::pal().radius_inset),
        fill,
        Stroke::new(1.5, theme::rim(if lit { 0.8 } else { 0.4 })),
        StrokeKind::Inside,
    );
    let headline = if dragging { "Drop to analyze" } else { "Choose crash files or drop them here" };
    ui.painter().text(rect.center() - vec2(0.0, 10.0), Align2::CENTER_CENTER, headline, FontId::new(15.5, theme::bold()), theme::pal().fg);
    ui.painter().text(
        rect.center() + vec2(0.0, 13.0),
        Align2::CENTER_CENTER,
        "Works with several files at once",
        FontId::new(12.5, egui::FontFamily::Proportional),
        theme::pal().muted,
    );
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn header_cell(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(FontId::new(12.5, theme::bold())).color(theme::pal().muted));
}

fn report_view(ui: &mut Ui, shown: &mut Shown) {
    let report = &shown.report;
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(&report.name).font(FontId::new(20.0, theme::display())));
        if let Some(error) = &report.error {
            ui.label(RichText::new(error).color(theme::pal().bad));
        }

        for finding in &report.findings {
            finding_box(ui, finding.severity, &finding.title, |ui| {
                ui.label(&finding.why);
                ui.label(theme::muted(format!("Try: {}", finding.try_this)));
                if let Some(evidence) = &finding.evidence {
                    theme::code_block(ui, evidence);
                }
            });
        }
        if report.findings.is_empty() && report.error.is_none() {
            theme::inset().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(theme::strong("No known crash pattern found"));
                ui.label("Nothing in this file matched the built-in rules. The key lines below are the best place to start.");
            });
        }

        if !report.facts.is_empty() {
            theme::heading(ui, "Details");
            let value_width = (ui.available_width() - 210.0).max(160.0);
            Grid::new("facts").num_columns(2).striped(true).min_col_width(180.0).max_col_width(value_width).spacing([16.0, 6.0]).show(
                ui,
                |ui| {
                    for (label, value) in &report.facts {
                        ui.label(theme::muted(label));
                        ui.add(egui::Label::new(value).selectable(true).wrap());
                        ui.end_row();
                    }
                },
            );
        }
        if !report.key_lines.is_empty() {
            theme::heading(ui, "Key lines");
            theme::code_block(ui, &report.key_lines.join("\n"));
        }

        if !report.stack.is_empty() {
            theme::heading(ui, "Call stack");
            // The two text columns share whatever the number and kind columns leave.
            let text_width = ((ui.available_width() - 30.0 - 140.0 - 3.0 * 16.0) / 2.0).max(120.0);
            Grid::new("stack").num_columns(4).striped(true).spacing([16.0, 5.0]).max_col_width(text_width).show(ui, |ui| {
                for title in ["#", "Module", "Function or offset", "Kind"] {
                    header_cell(ui, title);
                }
                ui.end_row();
                for (i, frame) in report.stack.iter().enumerate() {
                    ui.label(theme::muted(i.to_string()));
                    ui.add(egui::Label::new(RichText::new(&frame.module).monospace()).wrap());
                    ui.add(egui::Label::new(RichText::new(&frame.function).monospace()).wrap());
                    ui.add(egui::Label::new(theme::muted(&frame.kind)).extend());
                    ui.end_row();
                }
            });
        }

        if !report.timeline.is_empty() {
            theme::heading(ui, "Event timeline");
            ui.label(theme::muted("Crashes, errors and warnings, plus anything in the 2 minutes before a crash (marked).").size(12.5));
            for row in &report.timeline {
                let color = match row.level.as_str() {
                    "Critical" | "Error" => theme::pal().bad,
                    "Warning" => theme::pal().warn,
                    _ => theme::pal().muted,
                };
                let shown = theme::inset().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&row.time).monospace());
                        ui.label(RichText::new(&row.level).font(FontId::new(13.0, theme::bold())).color(color));
                        ui.label(&row.source);
                        ui.label(theme::muted(format!("event {}", row.id)));
                    });
                    if !row.details.is_empty() {
                        ui.add(egui::Label::new(theme::muted(&row.details)).selectable(true).wrap());
                    }
                });
                theme::accent_bar(ui, shown.response.rect, color);
            }
        }

        if let Some(tree) = &report.xml_tree {
            ui.add_space(4.0);
            CollapsingHeader::new("XML structure").id_salt("xml").show(ui, |ui| {
                xml_node(ui, &tree.root, 0);
                if tree.truncated {
                    ui.label(theme::muted("Showing the first 450 elements.").size(12.5));
                }
            });
        }
        if !report.modules.is_empty() {
            CollapsingHeader::new(format!("{} loaded modules", report.modules.len())).id_salt("modules").show(ui, |ui| {
                ScrollArea::vertical().id_salt("module-list").max_height(280.0).show(ui, |ui| {
                    theme::code_block(ui, &report.modules.join("\n"));
                });
            });
        }

        if !report.findings.is_empty() {
            ui.add_space(6.0);
            if ui.button(if shown.copied { "Copied" } else { "Copy summary" }).clicked() {
                ui.ctx().copy_text(shown.summary.clone());
                shown.copied = true;
            }
        }
    });
}

/// One element of the XML structure: parents fold, the top two levels start open.
fn xml_node(ui: &mut Ui, node: &XmlNode, depth: usize) {
    let mono = |text: String| RichText::new(text).monospace().size(12.5);
    if node.child_count == 0 {
        let line = match &node.text {
            Some(text) => format!("{} {text}", node.label),
            None => node.label.clone(),
        };
        ui.add(egui::Label::new(mono(line)).wrap());
        return;
    }
    let id = ui.next_auto_id();
    CollapsingHeader::new(mono(format!("{} ({})", node.label, node.child_count))).id_salt(id).default_open(depth < 2).show(ui, |ui| {
        for child in &node.children {
            xml_node(ui, child, depth + 1);
        }
    });
}
