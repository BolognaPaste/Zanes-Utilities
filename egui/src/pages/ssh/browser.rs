use crate::{pages::dialog::Pending, theme};
use eframe::egui::{self, Ui};
use std::{collections::BTreeSet, path::PathBuf};
use tokio::sync::{mpsc::Sender, oneshot};
use zanes_utilities::{
    shred::size_text,
    ssh::files::{Listing, Op, Request, join, valid_name},
};
enum Dialog {
    Upload(Pending<Vec<PathBuf>>),
    Download(Pending<PathBuf>),
}
enum Confirm {
    Upload(Vec<PathBuf>, bool),
    Delete,
    Name(Option<String>, String),
}
#[derive(Default)]
pub(super) struct Browser {
    listing: Option<Listing>,
    path: String,
    selected: BTreeSet<String>,
    pub message: String,
    tried: bool,
    dialog: Option<Dialog>,
    confirm: Option<Confirm>,
    cancel: Option<oneshot::Sender<()>>,
    cancelling: bool,
}
impl Browser {
    pub fn finish(&mut self, result: Result<Listing, String>) {
        self.cancel = None;
        self.cancelling = false;
        match result {
            Ok(list) => {
                self.path = list.path.clone();
                self.selected.clear();
                self.message = list.message.clone();
                self.listing = Some(list);
            }
            Err(e) => self.message = e,
        }
    }
    fn names(&self) -> Vec<String> {
        self.selected.iter().cloned().collect()
    }
    fn send(&mut self, tx: &Sender<Request>, op: Op) {
        if self.cancel.is_some() || self.cancelling {
            return;
        }
        let dir = if matches!(op, Op::List) {
            self.path.clone()
        } else if let Some(list) = &self.listing {
            list.path.clone()
        } else {
            return;
        };
        let (stop, cancel) = oneshot::channel();
        if tx.try_send(Request { dir, op, cancel }).is_ok() {
            self.cancel = Some(stop);
            self.message = "Working…".into();
        } else {
            self.message = "The file channel is busy or closed.".into()
        }
    }
    pub fn show(&mut self, ui: &mut Ui, tx: &Sender<Request>) {
        if !self.tried {
            self.tried = true;
            self.send(tx, Op::List)
        }
        match &self.dialog {
            Some(Dialog::Upload(d)) => {
                if let Some(files) = d.poll() {
                    self.dialog = None;
                    self.confirm = files.map(|v| Confirm::Upload(v, false))
                }
            }
            Some(Dialog::Download(d)) => {
                if let Some(folder) = d.poll() {
                    self.dialog = None;
                    if let Some(dest) = folder {
                        self.send(tx, Op::Download(self.names(), dest))
                    }
                }
            }
            None => {}
        }
        let mut op = None;
        let busy = self.cancel.is_some() || self.cancelling;
        ui.add_enabled_ui(!busy && self.dialog.is_none() && self.confirm.is_none(), |ui| {
            ui.horizontal(|ui| {
                if ui.button("Home").clicked() {
                    self.path.clear();
                    op = Some(Op::List)
                }
                if ui.button("Up").clicked()
                    && let Some(list) = &self.listing
                {
                    self.path = join(&list.path, "..");
                    op = Some(Op::List)
                }
                let path = ui.add(
                    egui::TextEdit::singleline(&mut self.path)
                        .desired_width((ui.available_width() - 98.).max(100.))
                        .hint_text("Remote folder"),
                );
                if ui.button("Go").clicked() || (path.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    op = Some(Op::List)
                }
                if ui.button("Refresh").clicked() {
                    self.path = self.listing.as_ref().map(|l| l.path.clone()).unwrap_or_default();
                    op = Some(Op::List)
                }
            });
            ui.add_enabled_ui(self.listing.is_some(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Upload files…").clicked() {
                        self.dialog = Some(Dialog::Upload(Pending::open(ui.ctx(), |d| d.pick_files())))
                    }
                    if ui.button("Upload folder…").clicked() {
                        self.dialog = Some(Dialog::Upload(Pending::open(ui.ctx(), |d| d.pick_folder().map(|p| vec![p]))))
                    }
                    if ui.button("New folder…").clicked() {
                        self.confirm = Some(Confirm::Name(None, String::new()))
                    }
                    let any = !self.selected.is_empty();
                    if ui.add_enabled(any, egui::Button::new("Download…")).clicked() {
                        self.dialog = Some(Dialog::Download(Pending::open(ui.ctx(), |d| d.set_title("Download into folder").pick_folder())))
                    }
                    if ui.add_enabled(self.selected.len() == 1, egui::Button::new("Rename…")).clicked() {
                        let name = self.selected.first().unwrap().clone();
                        self.confirm = Some(Confirm::Name(Some(name.clone()), name))
                    }
                    if ui.add_enabled(any, egui::Button::new("Delete…")).clicked() {
                        self.confirm = Some(Confirm::Delete)
                    }
                });
            });
        });
        ui.horizontal_wrapped(|ui| {
            if busy {
                ui.spinner();
                if !self.cancelling
                    && ui.button("Cancel").clicked()
                    && let Some(stop) = self.cancel.take()
                {
                    let _ = stop.send(());
                    self.cancelling = true;
                    self.message = "Cancelling…".into();
                }
            }
            ui.label(theme::muted(&self.message));
        });
        if let Some(list) = &self.listing {
            ui.add_enabled_ui(!busy && self.confirm.is_none() && self.dialog.is_none(), |ui| {
                ui.horizontal(|ui| {
                    theme::section(ui, &format!("{} items  ·  {} selected", list.entries.len(), self.selected.len()));
                    if ui.small_button("Select all").clicked() {
                        self.selected = list.entries.iter().map(|e| e.name.clone()).collect()
                    }
                    if ui.small_button("Clear").clicked() {
                        self.selected.clear()
                    }
                });
                let height = ui.available_height();
                egui::ScrollArea::vertical().max_height(height).show_rows(ui, 32., list.entries.len(), |ui, rows| {
                    for i in rows {
                        let e = &list.entries[i];
                        ui.horizontal(|ui| {
                            let mut on = self.selected.contains(&e.name);
                            let changed = ui.checkbox(&mut on, "").changed();
                            let kind = if e.link {
                                "Link"
                            } else if e.directory {
                                "Folder"
                            } else {
                                "File"
                            };
                            ui.add_sized([55., 28.], egui::Label::new(theme::muted(kind)));
                            let name = ui
                                .add_sized(
                                    [(ui.available_width() - 245.).max(100.), 30.],
                                    egui::Button::new(&e.name).truncate().selected(on),
                                )
                                .on_hover_text(&e.name);
                            if name.clicked() && e.directory {
                                self.path = join(&list.path, &e.name);
                                op = Some(Op::List)
                            } else if name.clicked() {
                                on = !on
                            }
                            if changed || name.clicked() {
                                if on {
                                    self.selected.insert(e.name.clone());
                                } else {
                                    self.selected.remove(&e.name);
                                }
                            }
                            if !e.directory {
                                ui.label(theme::muted(size_text(e.size)));
                            }
                            if let Some(date) = e.modified.and_then(|n| chrono::DateTime::from_timestamp(n.into(), 0)) {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(theme::muted(date.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()));
                                });
                            }
                        });
                    }
                });
            });
        }
        if let Some(question) = &mut self.confirm {
            let mut accept = false;
            let modal = egui::Modal::new(egui::Id::unique("ssh-files-confirm")).frame(theme::card().fill(theme::pal().window)).show(
                ui.ctx(),
                |ui| {
                    ui.set_width(430.);
                    if let Some(list) = &self.listing {
                        ui.label(theme::muted(&list.path));
                    }
                    let mut enabled = true;
                    let button = match question {
                        Confirm::Name(old, name) => {
                            theme::heading(ui, if old.is_some() { "Rename item" } else { "Create folder" });
                            ui.text_edit_singleline(name);
                            enabled = valid_name(name) && old.as_ref() != Some(name);
                            theme::primary_button(if old.is_some() { "Rename" } else { "Create" })
                        }
                        Confirm::Delete => {
                            theme::heading(ui, "Permanently delete remote items?");
                            ui.label(format!("{} selected. Only empty folders can be removed.", self.selected.len()));
                            for item in self.selected.iter().take(6) {
                                ui.monospace(item);
                            }
                            theme::danger_button("Delete")
                        }
                        Confirm::Upload(paths, replace) => {
                            theme::heading(ui, "Upload to this folder?");
                            ui.label(format!("{} selected. Existing names are skipped by default.", paths.len()));
                            for p in paths.iter().take(6) {
                                ui.label(p.display().to_string());
                            }
                            ui.checkbox(replace, "Replace matching files and merge folders");
                            if *replace { theme::danger_button("Upload and replace") } else { theme::primary_button("Upload") }
                        }
                    };
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            ui.close()
                        }
                        accept = ui.add_enabled(enabled, button).clicked();
                    });
                },
            );
            if accept {
                op = Some(match self.confirm.take().unwrap() {
                    Confirm::Name(Some(old), new) => Op::Rename(old, new),
                    Confirm::Name(None, new) => Op::Create(new),
                    Confirm::Upload(paths, replace) => Op::Upload(paths, replace),
                    Confirm::Delete => Op::Remove(self.names()),
                });
            } else if modal.should_close() {
                self.confirm = None
            }
        }
        if let Some(op) = op {
            self.send(tx, op)
        }
    }
}
