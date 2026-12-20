//! File shredder: the list of chosen items on the left, the shred button, progress and result on the right.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, CentralPanel, CollapsingHeader, FontId, Frame, Grid, Id, Label, Layout, Margin, Modal, Panel, ProgressBar,
    RichText, ScrollArea, Ui,
};
use zanes_utilities::history::{local_time, now_ms};
use zanes_utilities::shred::{self, Event, Outcome, PASSES, Protected, Stats, Totals, count_text, size_text};

use super::dialog::{Paths, Pending};
use crate::theme;

const WARNING: &str = "Each file is overwritten 5 times. Its name and timestamps are scrambled on every pass, then it is deleted. It skips \
                       the Recycle Bin and cannot be recovered.";

/// Something chosen for shredding.
struct Item {
    path: PathBuf,
    folder: bool,
}

impl Item {
    fn name(&self) -> String {
        self.path.file_name().unwrap_or(self.path.as_os_str()).to_string_lossy().into_owned()
    }
}

/// What the shredding thread sends back.
enum Update {
    Progress(Event),
    Done(Outcome),
}

/// A shred in progress.
struct Job {
    stop: Arc<AtomicBool>,
    updates: Receiver<Update>,
    text: String,
    fraction: f32,
}

/// The message under the shred button.
enum Note {
    None,
    Info(String),
    Error(String),
    Done(Outcome),
}

pub struct ShredPage {
    items: Vec<Item>,
    stats: Stats,
    note: Note,
    /// The "Shred permanently?" question is open.
    asking: bool,
    /// The question just opened, so Cancel takes the keyboard focus.
    focus_cancel: bool,
    job: Option<Job>,
    /// "Delete stats" was clicked once; a second click before this moment deletes them.
    reset_armed_until: Option<Instant>,
    /// The file or folder picker, while it is open.
    picking: Option<Paths>,
}

fn items_text(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

impl ShredPage {
    /// `stats_file` is where the shredding totals are kept, unencrypted (the tests use this).
    #[cfg(test)]
    pub fn new(stats_file: PathBuf) -> Self {
        Self::with_stats(Stats::load(stats_file))
    }

    /// As `new`, with the totals already loaded (through data protection).
    pub fn with_stats(stats: Stats) -> Self {
        Self {
            items: Vec::new(),
            stats,
            note: Note::None,
            asking: false,
            focus_cancel: false,
            job: None,
            reset_armed_until: None,
            picking: None,
        }
    }

    /// Swaps in freshly loaded totals (after the data password opened the saved data).
    pub fn set_stats(&mut self, stats: Stats) {
        self.stats = stats;
    }

    /// How much has been shredded so far, for the Home page.
    pub fn totals(&self) -> Totals {
        self.stats.totals
    }

    /// True while a shred is running.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Adds files or folders to the list. Protected locations are refused and named in a message.
    pub fn add(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        if self.busy() {
            return;
        }
        let protected = Protected::from_system();
        let mut refused = Vec::new();
        for path in paths {
            if protected.covers(&path) {
                refused.push(path.display().to_string());
            } else if !self.items.iter().any(|item| item.path == path) {
                self.items.push(Item { folder: path.is_dir(), path });
            }
        }
        self.note = if refused.is_empty() {
            Note::None
        } else {
            Note::Error(format!("Protected system locations cannot be shredded: {}", refused.join(", ")))
        };
    }

    /// Opens the "Shred permanently?" question for the items in the list.
    pub fn ask(&mut self) {
        if !self.busy() && !self.items.is_empty() {
            self.asking = true;
            self.focus_cancel = true;
        }
    }

    /// Starts shredding everything in the list on a background thread.
    fn start(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = self.items.iter().map(|item| item.path.clone()).collect();
        let stop = Arc::new(AtomicBool::new(false));
        let (send, updates) = channel();
        let (flag, ctx) = (stop.clone(), ctx.clone());
        std::thread::spawn(move || {
            let outcome = shred::shred(&paths, &flag, |event| {
                let _ = send.send(Update::Progress(event));
                ctx.request_repaint();
            });
            let _ = send.send(Update::Done(outcome));
            ctx.request_repaint();
        });
        self.note = Note::None;
        self.job = Some(Job { stop, updates, text: "Starting\u{2026}".to_owned(), fraction: 0.0 });
    }

    /// Collects progress from the shredding thread. Called every frame, whichever page is open.
    pub fn poll(&mut self) {
        let Some(job) = &mut self.job else { return };
        let mut finished = None;
        loop {
            match job.updates.try_recv() {
                Ok(Update::Progress(Event::File { name, index, count, pass, done, total })) => {
                    job.text = format!("File {index} of {count}: {name} (pass {pass} of {})", PASSES.len());
                    if total > 0 {
                        job.fraction = (done as f64 / total as f64) as f32;
                    }
                }
                Ok(Update::Progress(Event::Folders)) => job.text = "Removing empty folders\u{2026}".to_owned(),
                Ok(Update::Done(outcome)) => finished = Some(outcome),
                // The thread ended without a result, which only happens if it crashed.
                Err(std::sync::mpsc::TryRecvError::Disconnected) if finished.is_none() => {
                    self.job = None;
                    self.note = Note::Error("The shred did not finish.".to_owned());
                    return;
                }
                Err(_) => break,
            }
        }
        if let Some(outcome) = finished {
            self.stats.record(&outcome, now_ms());
            self.items.clear();
            self.job = None;
            self.note = Note::Done(outcome);
        }
    }

    /// Opens the file or folder picker. Its answer is added to the list in `show` once it closes.
    fn pick(&mut self, ctx: &egui::Context, folders: bool) {
        if self.picking.is_some() {
            return;
        }
        self.picking = Some(Pending::open(ctx, move |dialog| {
            if folders {
                dialog.set_title("Choose folders to shred").pick_folders()
            } else {
                dialog.set_title("Choose files to shred").pick_files()
            }
        }));
    }

    pub fn show(&mut self, ui: &mut Ui) {
        if let Some(answer) = self.picking.as_ref().and_then(Pending::poll) {
            self.picking = None;
            if let Some(paths) = answer {
                self.add(paths);
            }
        }
        theme::title(ui, "File shredder");
        ui.add_space(8.0);

        Panel::bottom("shred-status").show_separator_line(false).frame(Frame::new().inner_margin(Margin::symmetric(4, 6))).show(ui, |ui| {
            theme::status_line(ui, "Nothing is deleted until you confirm", true);
        });
        Panel::left("shred-side").exact_size(270.0).resizable(false).show_separator_line(false).frame(theme::card()).show(ui, |ui| {
            self.side(ui);
        });
        CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 16, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                self.body(ui);
            });
        });
        if self.asking {
            self.question(ui);
        }
    }

    /// The left card: what is chosen, the totals, and the buttons that add to the list.
    fn side(&mut self, ui: &mut Ui) {
        let busy = self.busy();
        ui.label(theme::strong("File shredder").size(16.0));
        ui.label(theme::muted("5 passes, skips the Recycle Bin").size(12.5));
        ui.add_space(10.0);

        Panel::bottom("shred-side-foot").show_separator_line(false).frame(Frame::new()).show(ui, |ui| {
            ui.add_space(8.0);
            self.totals_view(ui);
            ui.add_space(10.0);
            let width = ui.available_width();
            if ui.add_enabled(!busy, Button::new("Add files\u{2026}").min_size([width, 32.0].into())).clicked() {
                self.pick(&ui.ctx().clone(), false);
            }
            if ui.add_enabled(!busy, Button::new("Add folders\u{2026}").min_size([width, 32.0].into())).clicked() {
                self.pick(&ui.ctx().clone(), true);
            }
            if ui.add_enabled(!busy && !self.items.is_empty(), Button::new("Clear list").min_size([width, 32.0].into())).clicked() {
                self.items.clear();
                self.note = Note::None;
            }
        });

        CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
            theme::section(ui, "Items to shred");
            ui.add_space(2.0);
            if self.items.is_empty() {
                ui.label(theme::muted("Nothing selected").size(12.5));
                return;
            }
            let mut remove = None;
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for (index, item) in self.items.iter().enumerate() {
                    let path = item.path.display().to_string();
                    let row = ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let cross = Button::new(RichText::new("\u{d7}").size(16.0).color(theme::pal().muted)).frame(false);
                            if ui.add_enabled(!busy, cross).on_hover_text("Remove from list").clicked() {
                                remove = Some(index);
                            }
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.add(Label::new(theme::strong(item.name()).size(13.5)).truncate());
                                let kind = if item.folder { "Folder" } else { "File" };
                                ui.add(Label::new(theme::muted(format!("{kind} \u{b7} {path}")).size(11.5)).truncate());
                            });
                        });
                    });
                    row.response.on_hover_text(path);
                    ui.add_space(4.0);
                }
            });
            if let Some(index) = remove {
                self.items.remove(index);
            }
        });
    }

    /// The shredding totals with their "Delete stats" button, which needs a second click.
    pub(super) fn totals_view(&mut self, ui: &mut Ui) {
        let totals = self.stats.totals;
        theme::section(ui, "Shredding stats");
        ui.add_space(2.0);
        for (label, value) in
            [("Data shredded", size_text(totals.bytes)), ("Files", count_text(totals.files)), ("Folders", count_text(totals.folders))]
        {
            theme::split_row(
                ui,
                |ui| {
                    ui.label(theme::muted(label).size(12.5));
                },
                |ui| {
                    ui.label(theme::strong(value).size(13.0));
                },
            );
        }
        let last = if totals.last > 0 { format!("Last shred: {}", local_time(totals.last)) } else { "Nothing shredded yet.".to_owned() };
        ui.label(theme::muted(last).size(12.0));
        if self.stats.save_failed {
            ui.label(RichText::new("The stats could not be saved.").size(12.0).color(theme::pal().bad));
        }

        let armed = self.reset_armed_until.is_some_and(|until| Instant::now() < until);
        let text = if armed { "Click again to delete stats" } else { "Delete stats" };
        if ui.add_enabled(!totals.is_empty(), Button::new(RichText::new(text).size(12.0))).clicked() {
            if armed {
                self.stats.reset();
                self.reset_armed_until = None;
            } else {
                self.reset_armed_until = Some(Instant::now() + Duration::from_secs(4));
                ui.ctx().request_repaint_after(Duration::from_secs(4));
            }
        }
    }

    /// The main card: what the tool does, the shred button, progress and the result.
    fn body(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        super::hero(
            ui,
            "Shred files for good",
            "Permanently destroys files and folders by overwriting them 5 times before deleting them. Shredded items skip the Recycle \
             Bin and cannot be recovered.",
            |ui| {
                let hint = if self.items.is_empty() {
                    "Use Add files or Add folders in the sidebar to choose what to shred, or drop them onto this window.".to_owned()
                } else {
                    format!(
                        "{} ready. Folders are shredded with everything inside them. You confirm once more before anything is destroyed.",
                        items_text(self.items.len())
                    )
                };
                ui.label(theme::muted(hint));
                ui.add_space(8.0);

                if let Some(job) = &self.job {
                    let stopping = job.stop.load(Ordering::Relaxed);
                    let stop = Button::new(if stopping { "Stopping\u{2026}" } else { "Stop" }).min_size([120.0, 36.0].into());
                    if ui.add_enabled(!stopping, stop).clicked() {
                        job.stop.store(true, Ordering::Relaxed);
                    }
                    ui.add_space(8.0);
                    ui.label(theme::muted(&job.text));
                    ui.add(ProgressBar::new(job.fraction).desired_width(ui.available_width().min(460.0)));
                } else {
                    let shred = theme::danger_button(&format!("Shred {}", items_text(self.items.len()))).min_size([200.0, 38.0].into());
                    if ui.add_enabled(!self.items.is_empty(), shred).clicked() {
                        self.ask();
                    }
                }
                self.note_view(ui);

                ui.add_space(6.0);
                CollapsingHeader::new("How it works and its limits").id_salt("shred-how").show(ui, |ui| {
                    ui.label(theme::muted(
                        "Each file is overwritten with zeros, then ones, then random data, then an alternating bit pattern, then random \
                         data again. On every pass its name is also changed to a random one and its dates (modified, accessed and \
                         created) are replaced with random ones, and Windows file attributes and hidden data streams are cleared. Then \
                         it is deleted. Folders are shredded file by file and then removed. Windows folders, drive roots and your user \
                         profile folder cannot be shredded.",
                    ));
                    ui.add_space(4.0);
                    ui.label(theme::muted(
                        "Overwriting cannot reach every copy. On SSDs, wear leveling can leave old data in cells the app cannot address, \
                         and cloud-synced folders, backups, File History and shadow copies keep their own copies. For SSDs, full-disk \
                         encryption (BitLocker) is the reliable protection.",
                    ));
                });
            },
        );
        // Kept alive while shredding so the progress bar moves even without new messages.
        if self.busy() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// The message under the button: an error, a note, or the result of the last shred.
    fn note_view(&self, ui: &mut Ui) {
        match &self.note {
            Note::None => {}
            Note::Info(text) => {
                ui.add_space(8.0);
                ui.label(theme::muted(text));
            }
            Note::Error(text) => {
                ui.add_space(8.0);
                ui.label(RichText::new(text).color(theme::pal().bad));
            }
            Note::Done(outcome) => {
                ui.add_space(8.0);
                let clean = outcome.failed.is_empty() && !outcome.cancelled;
                ui.label(RichText::new(outcome.summary()).font(FontId::new(14.5, theme::bold())).color(if clean {
                    theme::pal().ok
                } else {
                    theme::pal().bad
                }));
                if outcome.cancelled {
                    ui.label(theme::muted(
                        "The file being shredded when you stopped may be partly overwritten and is still on disk. Add it again to finish.",
                    ));
                }
                if !outcome.failed.is_empty() {
                    ui.label(theme::muted(
                        "These could not be shredded (often because another program is using them, or you lack permission):",
                    ));
                    ui.add_space(4.0);
                    theme::inset().show(ui, |ui| {
                        ScrollArea::vertical().id_salt("shred-failed").max_height(220.0).show(ui, |ui| {
                            let half = (ui.available_width() - 16.0) / 2.0;
                            Grid::new("shred-failed-grid")
                                .num_columns(2)
                                .spacing([16.0, 6.0])
                                .min_col_width(half)
                                .max_col_width(half)
                                .show(ui, |ui| {
                                    for failure in &outcome.failed {
                                        ui.add(Label::new(theme::strong(failure.path.display().to_string()).size(13.0)).wrap());
                                        ui.add(Label::new(theme::muted(&failure.error).size(13.0)).wrap());
                                        ui.end_row();
                                    }
                                });
                        });
                    });
                }
            }
        }
    }

    /// The last question before anything is destroyed. Cancel has the focus; Escape or a click outside also cancels.
    fn question(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let count = self.items.len();
        let (mut confirmed, mut cancelled) = (false, false);
        let modal = Modal::new(Id::unique("shred-confirm")).frame(theme::card().fill(theme::pal().window)).show(&ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new(format!("Permanently shred {}?", items_text(count))).font(FontId::new(20.0, theme::display())));
            ui.add_space(6.0);
            let mut names: Vec<String> = self.items.iter().take(5).map(Item::name).collect();
            if count > 5 {
                names.push(format!("...and {} more", count - 5));
            }
            theme::code_block(ui, &names.join("\n"));
            ui.add_space(6.0);
            ui.label(theme::muted(WARNING));
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                confirmed = ui.add(theme::danger_button("Shred permanently").min_size([160.0, 34.0].into())).clicked();
                let cancel = ui.add(Button::new("Cancel").min_size([100.0, 34.0].into()));
                if std::mem::take(&mut self.focus_cancel) {
                    cancel.request_focus();
                }
                cancelled = cancel.clicked();
            });
        });
        if confirmed {
            self.asking = false;
            self.start(&ctx);
        } else if cancelled || modal.should_close() {
            self.asking = false;
            self.note = Note::Info("Shredding was cancelled. Nothing was changed.".to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    /// A throwaway folder under the temp folder, removed when the test ends.
    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("zu-shred-ui-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn file(&self, parts: &[&str], content: &[u8]) -> PathBuf {
            let path = parts.iter().fold(self.0.clone(), |path, part| path.join(part));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }

        fn page(&self) -> ShredPage {
            ShredPage::new(self.0.join("data").join("shred-stats.json"))
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The page in a window-less test harness, drawn the way the app draws it.
    fn harness(page: ShredPage) -> Harness<'static, ShredPage> {
        let mut harness = Harness::builder()
            .with_size([1000.0, 760.0])
            .with_accessibility_check(false)
            .with_context_setup(theme::install)
            .build_ui_state(
                |ui, page: &mut ShredPage| {
                    page.poll();
                    page.show(ui);
                },
                page,
            );
        harness.run_steps(3);
        harness
    }

    /// Draws frames until the running shred has finished.
    fn wait_until_done(harness: &mut Harness<'_, ShredPage>) {
        let started = Instant::now();
        while harness.state().busy() {
            assert!(started.elapsed() < Duration::from_secs(30), "the shred did not finish");
            std::thread::sleep(Duration::from_millis(10));
            harness.step();
        }
        harness.run_steps(3);
    }

    #[test]
    fn confirming_shreds_the_listed_items_and_adds_to_the_totals() {
        let sandbox = Sandbox::new("confirm");
        let loose = sandbox.file(&["secret.txt"], b"abc");
        sandbox.file(&["top", "a.txt"], b"12345");
        sandbox.file(&["top", "inner", "b.bin"], &[7u8; 2000]);
        let top = sandbox.0.join("top");
        let mut page = sandbox.page();
        page.add([loose.clone(), top.clone()]);

        let mut harness = harness(page);
        harness.get_by_label("Shred 2 items").click();
        harness.run_steps(3);
        // The question is open and nothing has been touched yet.
        harness.get_by_label("Permanently shred 2 items?");
        assert!(loose.exists() && top.exists());
        assert!(!harness.state().busy());

        harness.get_by_label("Shred permanently").click();
        harness.run_steps(2);
        wait_until_done(&mut harness);

        assert!(!loose.exists() && !top.exists());
        harness.get_by_label("Shredded 3 files and 2 folders (1.96 KB, 5 passes each).");
        harness.get_by_label("Nothing selected");
        harness.get_by_label("Shred 0 items");
        let totals = harness.state().totals();
        assert_eq!((totals.files, totals.folders, totals.bytes), (3, 2, 2008));
        // The totals were saved, so the next start shows them.
        assert_eq!(sandbox.page().totals(), totals);
    }

    #[test]
    fn cancel_and_escape_leave_everything_as_it_was() {
        let sandbox = Sandbox::new("cancel");
        let file = sandbox.file(&["keep.txt"], b"keep me");
        let mut page = sandbox.page();
        page.add([file.clone()]);
        let mut harness = harness(page);

        harness.get_by_label("Shred 1 item").click();
        harness.run_steps(3);
        harness.get_by_label("Cancel").click();
        harness.run_steps(3);
        harness.get_by_label("Shredding was cancelled. Nothing was changed.");
        assert!(harness.query_by_label("Permanently shred 1 item?").is_none());

        harness.get_by_label("Shred 1 item").click();
        harness.run_steps(3);
        harness.get_by_label("Permanently shred 1 item?");
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);
        assert!(harness.query_by_label("Permanently shred 1 item?").is_none());

        assert!(!harness.state().busy());
        assert_eq!(fs::read(&file).unwrap(), b"keep me");
        assert!(harness.state().totals().is_empty());
        // The item is still in the list, ready for another try.
        harness.get_by_label("Shred 1 item");
    }

    #[test]
    fn a_protected_folder_is_refused_when_it_is_added() {
        let sandbox = Sandbox::new("refuse");
        let windows = PathBuf::from(std::env::var("SystemRoot").unwrap());
        let mut page = sandbox.page();
        page.add([windows.clone()]);
        let harness = harness(page);
        harness.get_by_label(&format!("Protected system locations cannot be shredded: {}", windows.display()));
        harness.get_by_label("Nothing selected");
        harness.get_by_label("Shred 0 items");
    }

    #[test]
    fn the_same_item_is_only_listed_once_and_can_be_removed() {
        let sandbox = Sandbox::new("list");
        let file = sandbox.file(&["a.txt"], b"a");
        let mut page = sandbox.page();
        page.add([file.clone(), file.clone()]);
        page.add([file.clone()]);
        let mut harness = harness(page);
        harness.get_by_label("Shred 1 item");
        harness.get_by_label("Clear list").click();
        harness.run_steps(3);
        harness.get_by_label("Nothing selected");
        assert!(file.exists());
    }
}
