//! Encrypted vault: a lock screen (open or create), then a file browser for the unlocked vault.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, CentralPanel, Checkbox, Color32, CornerRadius, FontId, Frame, Id, Label, Layout, Margin, Modal, Panel,
    ProgressBar, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, UiBuilder, vec2,
};
use zanes_utilities::vault::{self, Added, Entry, Error, Extracted, Progress, Vault};
use zeroize::Zeroizing;

use super::Secret;
use super::dialog::{Paths, Pending};
use crate::theme::{self, Toasts};

/// The vault locks itself after this long without a vault task.
const IDLE: Duration = Duration::from_secs(10 * 60);
const IDLE_MESSAGE: &str = "Vault locked after 10 minutes of inactivity.";
const ROW: f32 = 38.0;

/// What the page shows of an unlocked vault. The vault itself (with its keys) lives in `Shared`.
#[derive(Clone)]
struct View {
    name: String,
    bytes: u64,
    files: Vec<Entry>,
}

impl View {
    fn of(vault: &Vault) -> Self {
        Self { name: vault.name(), bytes: vault.bytes(), files: vault.files().to_vec() }
    }
}

/// The unlocked vault, shared with the task thread and the idle watchdog.
struct Shared {
    /// `None` while locked, and while a task has taken the vault to work on it.
    vault: Option<Vault>,
    last_used: Instant,
    /// The watchdog locked the vault and the page has not shown that yet.
    idle_locked: bool,
    ctx: Option<egui::Context>,
}

/// What a finished task hands back.
enum Outcome {
    Unlocked(Result<(), Error>),
    Added(Result<Added, Error>),
    Extracted(Result<Extracted, Error>),
    Removed(Result<usize, Error>),
    Password(Result<(), Error>),
}

enum Update {
    Progress(Progress),
    Done(Outcome, Option<View>),
}

/// A vault task in progress.
struct Job {
    title: &'static str,
    stop: Arc<AtomicBool>,
    updates: Receiver<Update>,
    file: String,
    fraction: f32,
}

/// What a file dialog is open for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogFor {
    OpenVault,
    Create,
    Add { folders: bool },
    Extract,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Open,
    Create,
}

/// The "Change password" dialog.
#[derive(Default)]
struct ChangeForm {
    old: Secret,
    new: Secret,
    again: Secret,
    error: Option<String>,
    focus: bool,
}

pub struct VaultPage {
    shared: Arc<Mutex<Shared>>,
    view: Option<View>,
    job: Option<Job>,
    toasts: Toasts,
    /// The scrypt cost for new vaults and new passwords. Only tests lower it.
    cost: u8,

    // The lock screen.
    tab: Tab,
    picked: Option<PathBuf>,
    password: Secret,
    new_password: Secret,
    new_again: Secret,
    lock_error: Option<String>,

    // The browser.
    selected: HashSet<String>,
    folder: Option<String>,
    search: String,
    change: Option<ChangeForm>,
    /// The "Remove from vault?" question is open.
    removing: bool,
    /// Lock as soon as the running task finishes (the app was locked while it ran).
    lock_when_done: bool,
    /// A file dialog that is open, and what its answer is for.
    dialog: Option<(DialogFor, Paths)>,
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// A size as the vault shows it: "512 B", "1.5 KB", "20 MB", "1.25 GB".
fn size_text(bytes: u64) -> String {
    let one = |n: f64, unit: &str| {
        let text = format!("{:.1}", (n * 10.0).round() / 10.0);
        format!("{} {unit}", text.strip_suffix(".0").unwrap_or(&text))
    };
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => one(bytes as f64 / 1024.0, "KB"),
        1_048_576..1_073_741_824 => one(bytes as f64 / 1_048_576.0, "MB"),
        _ => format!("{:.2} GB", (bytes as f64 / 1_073_741_824.0 * 100.0).round() / 100.0),
    }
}

/// A date like "Nov 10, 2026", or a dash when unknown.
fn date_text(mtime_ms: i64) -> String {
    match chrono::DateTime::from_timestamp_millis(mtime_ms).filter(|_| mtime_ms != 0) {
        Some(at) => at.with_timezone(&chrono::Local).format("%b %-d, %Y").to_string(),
        None => "\u{2014}".to_owned(),
    }
}

fn file_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// The folder a file is in, or "" at the top level.
fn folder_of(name: &str) -> &str {
    name.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn in_folder(name: &str, folder: &str) -> bool {
    let own = folder_of(name);
    own == folder || own.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

/// The label and colour of a file's type badge.
fn kind_of(name: &str) -> (String, Color32) {
    let ext = name.rsplit('.').next().unwrap_or_default().to_lowercase();
    let (label, rgb): (&str, u32) = match ext.as_str() {
        "pdf" => ("PDF", 0xef4444),
        "doc" => ("DOC", 0x2563eb),
        "docx" => ("DOCX", 0x2563eb),
        "xls" => ("XLS", 0x16a34a),
        "xlsx" => ("XLSX", 0x16a34a),
        "ppt" => ("PPT", 0xea580c),
        "pptx" => ("PPTX", 0xea580c),
        "jpg" | "jpeg" | "png" | "webp" => ("IMG", 0x7c3aed),
        "gif" => ("GIF", 0x7c3aed),
        "svg" => ("SVG", 0x7c3aed),
        "mp4" => ("MP4", 0x0e7490),
        "mov" => ("VID", 0x0e7490),
        "mkv" => ("MKV", 0x0e7490),
        "mp3" => ("MP3", 0xdb2777),
        "wav" => ("WAV", 0xdb2777),
        "flac" => ("FLAC", 0xdb2777),
        "zip" => ("ZIP", 0xb45309),
        "rar" => ("RAR", 0xb45309),
        "7z" => ("7Z", 0xb45309),
        "txt" => ("TXT", 0x475569),
        "md" => ("MD", 0x475569),
        "json" => ("JSON", 0x059669),
        "js" => ("JS", 0xd97706),
        "ts" => ("TS", 0x2563eb),
        "py" => ("PY", 0x2563eb),
        "exe" => ("EXE", 0x374151),
        _ => ("", 0x6b7280),
    };
    let label = if label.is_empty() { ext.to_uppercase().chars().take(4).collect() } else { label.to_owned() };
    let base = Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
    // The original colours were picked for a light page; they are lifted toward the text colour to read on a dark one.
    (if label.is_empty() { "FILE".to_owned() } else { label }, theme::fx::mix(base, theme::pal().fg, 0.45))
}

impl VaultPage {
    pub fn new() -> Self {
        Self::with_idle(IDLE)
    }

    /// A page whose vault locks itself after `idle` without a vault task.
    fn with_idle(idle: Duration) -> Self {
        let shared = Arc::new(Mutex::new(Shared { vault: None, last_used: Instant::now(), idle_locked: false, ctx: None }));
        // The watchdog runs on its own clock, so the vault locks on time even when the window is not being drawn.
        let watched = Arc::downgrade(&shared);
        let every = (idle / 4).clamp(Duration::from_millis(10), Duration::from_secs(2));
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(every);
                let Some(shared) = watched.upgrade() else { break };
                let mut shared = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if shared.vault.is_some() && shared.last_used.elapsed() >= idle {
                    shared.vault = None;
                    shared.idle_locked = true;
                    if let Some(ctx) = &shared.ctx {
                        ctx.request_repaint();
                    }
                }
            }
        });
        Self {
            shared,
            view: None,
            job: None,
            toasts: Toasts::default(),
            cost: vault::LOG_N,
            tab: Tab::Open,
            picked: None,
            password: Secret::default(),
            new_password: Secret::default(),
            new_again: Secret::default(),
            lock_error: None,
            selected: HashSet::new(),
            folder: None,
            search: String::new(),
            change: None,
            removing: false,
            lock_when_done: false,
            dialog: None,
        }
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Something the app lock runs the moment it engages, on whatever thread engages it: it drops the unlocked
    /// vault and so wipes its keys, without waiting for the window's next frame. (A task that holds the vault right
    /// then is stopped on the next frame and the vault is locked when the task hands it back.)
    pub fn key_wiper(&self) -> Arc<dyn Fn() + Send + Sync> {
        let shared = Arc::downgrade(&self.shared);
        Arc::new(move || {
            if let Some(shared) = shared.upgrade() {
                shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).vault = None;
            }
        })
    }

    /// True while a vault task is running.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// True while a vault is unlocked.
    pub fn unlocked(&self) -> bool {
        self.view.is_some()
    }

    /// Runs `work` on a background thread. It gets the unlocked vault (if there is one) and hands back the vault
    /// to keep unlocked, with the result.
    fn run(
        &mut self,
        ctx: &egui::Context,
        title: &'static str,
        work: impl FnOnce(Option<Vault>, &AtomicBool, &mut dyn FnMut(Progress)) -> (Option<Vault>, Outcome) + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (send, updates) = channel();
        let (shared, flag, ctx) = (self.shared.clone(), stop.clone(), ctx.clone());
        let taken = self.shared().vault.take();
        std::thread::spawn(move || {
            let progress = send.clone();
            let repaint = ctx.clone();
            let (vault, outcome) = work(taken, &flag, &mut |at| {
                let _ = progress.send(Update::Progress(at));
                repaint.request_repaint();
            });
            let view = vault.as_ref().map(View::of);
            {
                let mut shared = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                shared.vault = vault;
                shared.last_used = Instant::now();
            }
            let _ = send.send(Update::Done(outcome, view));
            ctx.request_repaint();
        });
        self.job = Some(Job { title, stop, updates, file: String::new(), fraction: 0.0 });
    }

    /// Creates a vault at `path` with the password typed on the Create tab.
    fn create_at(&mut self, ctx: &egui::Context, path: PathBuf) {
        let (password, cost) = (self.new_password.take(), self.cost);
        self.new_again.clear();
        self.run(ctx, "Creating vault\u{2026}", move |_, _, _| match Vault::create_with_cost(&path, &password, cost) {
            Ok(vault) => (Some(vault), Outcome::Unlocked(Ok(()))),
            Err(err) => (None, Outcome::Unlocked(Err(err))),
        });
    }

    /// The Create tab's button: check the passwords, then ask where to save. The vault is made in `show` once the
    /// save dialog has answered.
    fn create(&mut self, ctx: &egui::Context) {
        if !self.new_password_ok() || self.dialog.is_some() {
            return;
        }
        let pending = Pending::open(ctx, |dialog| {
            dialog
                .set_title("Create vault")
                .set_file_name("My vault.zvault")
                .add_filter("Encrypted vault", &["zvault"])
                .save_file()
                .map(|path| vec![path])
        });
        self.dialog = Some((DialogFor::Create, pending));
    }

    /// Checks the passwords typed on the Create tab, and shows what is wrong with them.
    fn new_password_ok(&mut self) -> bool {
        let length = self.new_password.text.encode_utf16().count();
        self.lock_error = if length == 0 {
            Some("Enter a new password.".to_owned())
        } else if length < 12 {
            Some("Use at least 12 characters.".to_owned())
        } else if *self.new_password.text != *self.new_again.text {
            Some("Passwords do not match.".to_owned())
        } else {
            vault::check_password(&self.new_password.text, true).err().map(|err| err.to_string())
        };
        self.lock_error.is_none()
    }

    /// Acts on a file dialog that has closed. `paths` is empty when it was cancelled, or when the app locked while
    /// it was open (then nothing that was picked is used).
    fn dialog_answered(&mut self, ctx: &egui::Context, purpose: DialogFor, paths: Vec<PathBuf>) {
        let Some(first) = paths.first().cloned() else { return };
        match purpose {
            DialogFor::OpenVault => {
                self.picked = Some(first);
                self.lock_error = None;
            }
            // The passwords are checked again: they are what the new vault gets.
            DialogFor::Create if self.new_password_ok() => match vault::new_vault_path(&first) {
                Ok(path) => self.create_at(ctx, path),
                Err(err) => self.lock_error = Some(err.to_string()),
            },
            DialogFor::Create => {}
            DialogFor::Add { folders } => self.add_paths(ctx, paths, folders),
            DialogFor::Extract => self.extract_to(ctx, first),
        }
    }

    /// Unlocks the picked vault file with the password typed on the Open tab.
    fn unlock(&mut self, ctx: &egui::Context) {
        let Some(path) = self.picked.clone() else { return };
        if self.password.text.is_empty() {
            self.lock_error = Some("Enter the password.".to_owned());
            return;
        }
        self.lock_error = None;
        let password = self.password.take();
        self.run(ctx, "Unlocking vault\u{2026}", move |_, _, _| match Vault::open(&path, &password) {
            Ok(vault) => (Some(vault), Outcome::Unlocked(Ok(()))),
            Err(err) => (None, Outcome::Unlocked(Err(err))),
        });
    }

    /// Opens a vault file at start (the `--vault` testing option).
    pub fn open_with(&mut self, ctx: &egui::Context, path: PathBuf, password: String) {
        self.picked = Some(path);
        self.password.text = Zeroizing::new(password);
        self.unlock(ctx);
    }

    /// Locks the vault because the whole app is locking. A task that is running is stopped, and the vault locks as
    /// soon as the task hands it back (a stopped task changes nothing in the vault file).
    pub fn lock_with_app(&mut self) {
        match &self.job {
            Some(job) => {
                job.stop.store(true, Ordering::Relaxed);
                self.lock_when_done = true;
            }
            None if self.unlocked() => self.lock(None),
            None => {
                self.password.clear();
                self.new_password.clear();
                self.new_again.clear();
            }
        }
    }

    /// Locks the vault: the keys are wiped and the lock screen comes back.
    fn lock(&mut self, message: Option<&str>) {
        // A running task holds the vault; the buttons that lock are disabled until it is done.
        if self.busy() {
            return;
        }
        self.shared().vault = None;
        self.view = None;
        self.selected.clear();
        self.folder = None;
        self.search.clear();
        self.change = None;
        self.removing = false;
        self.password.clear();
        self.tab = Tab::Open;
        self.lock_error = None;
        if let Some(message) = message {
            self.toasts.add(message, false);
        }
    }

    /// Adds files and folders to the unlocked vault. Ignored while locked or busy.
    pub fn add_paths(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, folders: bool) {
        if !self.unlocked() || paths.is_empty() {
            return;
        }
        let title = if folders { "Adding folders\u{2026}" } else { "Adding files\u{2026}" };
        self.run(ctx, title, move |vault, stop, report| {
            let Some(mut vault) = vault else { return (None, Outcome::Added(Err(Error::Failed("The vault is locked.".to_owned())))) };
            let added = vault.add(&paths, stop, report);
            (Some(vault), Outcome::Added(added))
        });
    }

    fn pick_and_add(&mut self, ctx: &egui::Context, folders: bool) {
        if self.dialog.is_some() {
            return;
        }
        let pending = Pending::open(ctx, move |dialog| {
            if folders {
                dialog.set_title("Choose folders to add to the vault").pick_folders()
            } else {
                dialog.set_title("Choose files to add to the vault").pick_files()
            }
        });
        self.dialog = Some((DialogFor::Add { folders }, pending));
    }

    /// Decrypts the selected files into `dir`.
    fn extract_to(&mut self, ctx: &egui::Context, dir: PathBuf) {
        let ids: Vec<String> = self.selected.iter().cloned().collect();
        self.run(ctx, "Extracting\u{2026}", move |vault, stop, report| {
            let Some(vault) = vault else { return (None, Outcome::Extracted(Err(Error::Failed("The vault is locked.".to_owned())))) };
            let extracted = vault.extract(&ids, &dir, stop, report);
            (Some(vault), Outcome::Extracted(extracted))
        });
    }

    fn remove_selected(&mut self, ctx: &egui::Context) {
        let ids: Vec<String> = self.selected.iter().cloned().collect();
        self.run(ctx, "Removing\u{2026}", move |vault, stop, report| {
            let Some(mut vault) = vault else { return (None, Outcome::Removed(Err(Error::Failed("The vault is locked.".to_owned())))) };
            let removed = vault.remove(&ids, stop, report);
            (Some(vault), Outcome::Removed(removed))
        });
    }

    /// The Change password dialog's button.
    fn change_password(&mut self, ctx: &egui::Context) {
        let Some(form) = &mut self.change else { return };
        let length = form.new.text.encode_utf16().count();
        form.error = if form.old.text.is_empty() {
            Some("Enter the current password.".to_owned())
        } else if length == 0 {
            Some("Enter a new password.".to_owned())
        } else if length < 12 {
            Some("Use at least 12 characters.".to_owned())
        } else if *form.new.text != *form.again.text {
            Some("Passwords do not match.".to_owned())
        } else {
            None
        };
        if form.error.is_some() {
            return;
        }
        let (old, new, cost) = (form.old.take(), form.new.take(), self.cost);
        self.change = None;
        self.run(ctx, "Changing password\u{2026}", move |vault, stop, report| {
            let Some(mut vault) = vault else { return (None, Outcome::Password(Err(Error::Failed("The vault is locked.".to_owned())))) };
            let changed = vault.change_password_with_cost(&old, &new, cost, stop, report);
            (Some(vault), Outcome::Password(changed))
        });
    }

    /// Collects progress and results from the task thread, and notices an idle lock. Called every frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        {
            let mut shared = self.shared();
            if shared.ctx.is_none() {
                shared.ctx = Some(ctx.clone());
            }
            if std::mem::take(&mut shared.idle_locked) {
                drop(shared);
                self.lock(Some(IDLE_MESSAGE));
            }
        }
        let Some(job) = &mut self.job else { return };
        let mut finished = None;
        loop {
            match job.updates.try_recv() {
                Ok(Update::Progress(at)) => {
                    job.fraction = (at.done as f64 / at.total.max(1) as f64) as f32;
                    job.file = at.name;
                }
                Ok(Update::Done(outcome, view)) => finished = Some((outcome, view)),
                Err(TryRecvError::Disconnected) if finished.is_none() => {
                    // The task thread ended without a result, which only happens if it crashed. Lock to be safe.
                    self.job = None;
                    self.lock(Some("The vault task stopped unexpectedly, so the vault was locked."));
                    return;
                }
                Err(_) => break,
            }
        }
        let Some((outcome, view)) = finished else { return };
        let asked_to_lock =
            std::mem::take(&mut self.lock_when_done) || (job.stop.load(Ordering::Relaxed) && matches!(outcome, Outcome::Unlocked(_)));
        self.job = None;
        let was_unlocked = self.unlocked();
        self.view = view;
        self.finish(outcome);
        if self.unlocked() && !was_unlocked {
            // A vault just opened: start from a clean browser.
            self.selected.clear();
            self.folder = None;
            self.search.clear();
            self.new_password.clear();
            self.new_again.clear();
        }
        if asked_to_lock {
            self.lock(None);
        }
        // Files that are gone cannot stay selected.
        if let Some(view) = &self.view {
            let ids: HashSet<&str> = view.files.iter().map(|file| file.id.as_str()).collect();
            self.selected.retain(|id| ids.contains(id.as_str()));
        }
    }

    /// Tells the user how a task ended. A task that was stopped says nothing, as in the original.
    fn finish(&mut self, outcome: Outcome) {
        let first_reason = |failed: &[vault::Failure]| failed.first().map(|failure| format!(": {}", failure.error)).unwrap_or_default();
        match outcome {
            Outcome::Unlocked(Ok(())) => self.lock_error = None,
            Outcome::Unlocked(Err(err)) => self.lock_error = (err != Error::Stopped).then(|| err.to_string()),
            Outcome::Added(Ok(added)) => {
                if added.added > 0 {
                    let replaced = if added.replaced > 0 { format!(", replaced {}", added.replaced) } else { String::new() };
                    self.toasts.add(format!("Added {} file{}{replaced}", added.added, plural(added.added)), true);
                }
                if !added.failed.is_empty() {
                    let n = added.failed.len();
                    self.toasts.add(format!("{n} file{} could not be added{}", plural(n), first_reason(&added.failed)), false);
                }
            }
            Outcome::Extracted(Ok(extracted)) => {
                if extracted.count > 0 {
                    self.toasts.add(format!("Extracted {} file{}", extracted.count, plural(extracted.count)), true);
                }
                if !extracted.failed.is_empty() {
                    self.toasts.add(format!("{} failed{}", extracted.failed.len(), first_reason(&extracted.failed)), false);
                }
                if extracted.cancelled {
                    self.toasts.add("Extraction cancelled.", false);
                }
            }
            Outcome::Removed(Ok(removed)) => {
                self.selected.clear();
                self.toasts.add(format!("Removed {removed} file{}", plural(removed)), true);
            }
            Outcome::Password(Ok(())) => self.toasts.add("Password changed successfully.", true),
            Outcome::Added(Err(err)) | Outcome::Extracted(Err(err)) | Outcome::Removed(Err(err)) | Outcome::Password(Err(err)) => {
                if err != Error::Stopped {
                    self.toasts.add(err.to_string(), false);
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if let Some(answer) = self.dialog.as_ref().and_then(|(_, pending)| pending.poll()) {
            let (purpose, _) = self.dialog.take().expect("a dialog was open");
            self.dialog_answered(&ctx, purpose, answer.unwrap_or_default());
        }
        theme::title(ui, "Encrypted vault");
        ui.add_space(8.0);

        Panel::bottom("vault-status").show_separator_line(false).frame(Frame::new().inner_margin(Margin::symmetric(4, 6))).show(ui, |ui| {
            match &self.view {
                Some(view) => {
                    let n = view.files.len();
                    theme::status_line(ui, &format!("Unlocked  \u{b7}  {n} file{}  \u{b7}  {}", plural(n), size_text(view.bytes)), true);
                }
                None => theme::status_line(ui, "Locked. Your files are encrypted on this PC and never uploaded", false),
            }
        });

        if self.unlocked() {
            Panel::left("vault-side").exact_size(250.0).resizable(false).show_separator_line(false).frame(theme::card()).show(ui, |ui| {
                self.side(ui);
            });
            CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 16, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_min_height(ui.available_height());
                    self.browser(ui);
                });
            });
        } else {
            CentralPanel::default().frame(Frame::new()).show(ui, |ui| self.lock_screen(ui));
        }

        if self.removing {
            self.remove_question(&ctx);
        }
        if self.change.is_some() {
            self.change_dialog(&ctx);
        }
        if self.busy() {
            self.progress_dialog(&ctx);
        }
        self.toasts.show(&ctx);
    }

    // ---- The lock screen ------------------------------------------------------------------------------------------

    fn lock_screen(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let busy = self.busy();
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.10).min(60.0));
            let card = ui.allocate_ui(vec2(430.0, 0.0), |ui| {
                theme::card().inner_margin(Margin::same(28)).show(ui, |ui| {
                    ui.set_width(374.0);
                    ui.vertical_centered(|ui| {
                        let shown = theme::fx::decode(ui, "hero", "Encrypted Vault");
                        ui.label(RichText::new(shown).font(FontId::new(22.0, theme::display())));
                        ui.label(theme::muted("AES-256  \u{b7}  scrypt  \u{b7}  zero knowledge").size(12.5));
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let half = (ui.available_width() - 8.0) / 2.0;
                        for (tab, text) in [(Tab::Open, "Open vault"), (Tab::Create, "Create new")] {
                            let on = self.tab == tab;
                            let color = if on { theme::pal().accent } else { theme::pal().muted };
                            let button = Button::new(RichText::new(text).font(FontId::new(14.0, theme::bold())).color(color)).selected(on);
                            if ui.add_enabled(!busy, button.min_size(vec2(half, 32.0))).clicked() && !on {
                                self.tab = tab;
                                self.lock_error = None;
                            }
                        }
                    });
                    ui.add_space(8.0);
                    if let Some(error) = &self.lock_error {
                        error_box(ui, error);
                    }
                    match self.tab {
                        Tab::Open => self.open_tab(ui, &ctx),
                        Tab::Create => self.create_tab(ui, &ctx),
                    }
                });
            });
            if theme::skin() == zanes_utilities::settings::Skin::Cyberdeck {
                let stroke = Stroke::new(1.5, theme::pal().accent.gamma_multiply(0.6));
                theme::brackets(ui.painter(), card.response.rect.expand(6.0), 16.0, stroke);
            }
        });
    }

    fn open_tab(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let busy = self.busy();
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy && self.dialog.is_none(), Button::new("Browse\u{2026}")).clicked() {
                let pending = Pending::open(ctx, |dialog| {
                    dialog
                        .set_title("Open vault")
                        .add_filter("Encrypted vault", &["zvault"])
                        .add_filter("All files", &["*"])
                        .pick_file()
                        .map(|path| vec![path])
                });
                self.dialog = Some((DialogFor::OpenVault, pending));
            }
            let name = match &self.picked {
                Some(path) => path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
                None => "No vault file chosen".to_owned(),
            };
            let label = ui.add(Label::new(theme::muted(name).size(13.0)).truncate());
            if let Some(path) = &self.picked {
                label.on_hover_text(path.display().to_string());
            }
        });
        ui.add_space(4.0);
        let ready = self.picked.is_some() && !busy;
        let field = self.password.edit(ui, "Vault password", ready);
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(6.0);
        let unlock = ui.add_enabled(ready, theme::primary_button("Unlock vault").min_size(vec2(ui.available_width(), 36.0)));
        if unlock.clicked() || (entered && ready) {
            self.unlock(ctx);
        }
    }

    fn create_tab(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let busy = self.busy();
        self.new_password.edit(ui, "New password (\u{2265}12 characters)", !busy);
        self.new_again.edit(ui, "Repeat password", !busy);
        ui.add_space(2.0);

        // The strength meter: five segments, filled and coloured by the score.
        let (score, word) = vault::strength(&self.new_password.text);
        let colors = [0xef4444, 0xf97316, 0xeab308, 0x22c55e, 0x10b981u32];
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
        let width = (rect.width() - 16.0) / 5.0;
        for segment in 0..5u8 {
            let rgb = colors[usize::from(score.max(1) - 1)];
            let lit = Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
            let at = egui::Rect::from_min_size(rect.left_top() + vec2(f32::from(segment) * (width + 4.0), 0.0), vec2(width, 5.0));
            ui.painter().rect_filled(at, CornerRadius::same(2), if segment < score { lit } else { theme::pal().border });
        }
        ui.label(theme::muted(word).size(12.5));
        ui.label(theme::muted("There is no password recovery: if you forget it, nobody can open the files.").size(12.5));
        ui.add_space(6.0);
        if ui.add_enabled(!busy, theme::primary_button("Create vault\u{2026}").min_size(vec2(ui.available_width(), 36.0))).clicked() {
            self.create(ctx);
        }
    }

    // ---- The browser ----------------------------------------------------------------------------------------------

    /// The left card: the vault's name, its folders, and the buttons that change or lock it.
    fn side(&mut self, ui: &mut Ui) {
        let Some(view) = self.view.clone() else { return };
        let busy = self.busy();
        ui.add(Label::new(theme::strong(&view.name).size(16.0)).truncate());
        ui.label(theme::muted(size_text(view.bytes)).size(12.5));
        ui.add_space(10.0);

        Panel::bottom("vault-side-foot").show_separator_line(false).frame(Frame::new()).show(ui, |ui| {
            ui.add_space(8.0);
            let width = ui.available_width();
            if ui.add_enabled(!busy, Button::new("Change password").min_size(vec2(width, 32.0))).clicked() {
                self.change = Some(ChangeForm { focus: true, ..ChangeForm::default() });
            }
            if ui.add_enabled(!busy, Button::new("Lock vault").min_size(vec2(width, 32.0))).clicked() {
                self.lock(None);
            }
        });

        CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
            theme::section(ui, "Folders");
            ui.add_space(2.0);
            let mut folders = BTreeSet::new();
            for file in &view.files {
                let mut folder = folder_of(&file.name);
                while !folder.is_empty() {
                    folders.insert(folder.to_owned());
                    folder = folder_of(folder);
                }
            }
            let mut choose = None;
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if folder_row(ui, "All files", 0, view.files.len(), self.folder.is_none()) {
                    choose = Some(None);
                }
                for folder in &folders {
                    let count = view.files.iter().filter(|file| in_folder(&file.name, folder)).count();
                    let depth = folder.matches('/').count();
                    if folder_row(ui, file_name(folder), depth, count, self.folder.as_deref() == Some(folder)) {
                        choose = Some(Some(folder.clone()));
                    }
                }
            });
            if let Some(folder) = choose {
                self.folder = folder;
                self.selected.clear();
            }
        });
    }

    /// The files that match the chosen folder and the search box.
    fn listed(&self) -> Vec<Entry> {
        let Some(view) = &self.view else { return Vec::new() };
        let query = self.search.to_lowercase();
        view.files
            .iter()
            .filter(|file| self.folder.as_deref().is_none_or(|folder| in_folder(&file.name, folder)))
            .filter(|file| query.is_empty() || file.name.to_lowercase().contains(&query))
            .cloned()
            .collect()
    }

    /// The main card: search and add buttons, the selection bar, and the table of files.
    fn browser(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let busy = self.busy();
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(!busy, Button::new("Folder").min_size(vec2(0.0, 32.0))).on_hover_text("Add whole folders").clicked() {
                    self.pick_and_add(&ctx, true);
                }
                if ui.add_enabled(!busy, theme::primary_button("Add files").min_size(vec2(0.0, 32.0))).clicked() {
                    self.pick_and_add(&ctx, false);
                }
                let search = TextEdit::singleline(&mut self.search).hint_text("Search files\u{2026}").desired_width(ui.available_width());
                if ui.add(search).changed() {
                    self.selected.clear();
                }
            });
        });

        let files = self.listed();
        if !self.selected.is_empty() {
            ui.add_space(4.0);
            let n = self.selected.len();
            let bar = Frame::new()
                .fill(theme::pal().accent.gamma_multiply(0.10))
                .stroke(Stroke::new(1.0, theme::rim(0.35)))
                .corner_radius(CornerRadius::same(theme::pal().radius_inset))
                .inner_margin(Margin::symmetric(12, 6));
            bar.show(ui, |ui| {
                theme::split_row(
                    ui,
                    |ui| {
                        ui.label(
                            RichText::new(format!("{n} file{} selected", plural(n)))
                                .font(FontId::new(14.0, theme::bold()))
                                .color(theme::pal().accent),
                        );
                    },
                    |ui| {
                        if ui.add_enabled(!busy, Button::new("Clear")).on_hover_text("Clear the selection").clicked() {
                            self.selected.clear();
                        }
                        if ui.add_enabled(!busy, theme::danger_button("Remove")).clicked() {
                            self.removing = true;
                        }
                        if ui.add_enabled(!busy && self.dialog.is_none(), Button::new("Extract")).clicked() {
                            let pending = Pending::open(&ctx, |dialog| {
                                dialog.set_title("Choose where to save the decrypted files").pick_folder().map(|dir| vec![dir])
                            });
                            self.dialog = Some((DialogFor::Extract, pending));
                        }
                    },
                );
            });
        }
        ui.add_space(6.0);

        if files.is_empty() {
            let nothing = if self.search.is_empty() && self.folder.is_none() {
                "No files yet. Click Add files to get started, or drop files onto this window."
            } else {
                "No files match."
            };
            ui.vertical_centered(|ui| {
                ui.add_space(50.0);
                ui.label(theme::muted(nothing));
            });
            return;
        }

        // The header row, with the box that ticks or clears every listed file.
        let all = files.iter().all(|file| self.selected.contains(&file.id));
        let some = !all && files.iter().any(|file| self.selected.contains(&file.id));
        let mut ticked = all;
        let header = table_row(
            ui,
            |ui| ui.add(Checkbox::without_text(&mut ticked).indeterminate(some)),
            |ui| {
                ui.label(column("TYPE"));
            },
            "NAME",
            None,
            "SIZE",
            "MODIFIED",
            true,
        );
        if header.changed() {
            for file in &files {
                if ticked {
                    self.selected.insert(file.id.clone());
                } else {
                    self.selected.remove(&file.id);
                }
            }
        }
        ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top() - 2.0, Stroke::new(1.0, theme::pal().border));

        ScrollArea::vertical().auto_shrink(false).show_rows(ui, ROW, files.len(), |ui, rows| {
            for file in &files[rows] {
                let mut on = self.selected.contains(&file.id);
                let name = file_name(&file.name);
                let (label, color) = kind_of(name);
                let folder = folder_of(&file.name);
                let changed = table_row(
                    ui,
                    |ui| ui.add(Checkbox::without_text(&mut on)),
                    |ui| {
                        theme::tag(ui, &label, color);
                    },
                    name,
                    (!folder.is_empty()).then_some(folder),
                    &size_text(file.size),
                    &date_text(file.mtime),
                    false,
                )
                .changed();
                if changed {
                    if on {
                        self.selected.insert(file.id.clone());
                    } else {
                        self.selected.remove(&file.id);
                    }
                }
            }
        });
    }

    // ---- Dialogs --------------------------------------------------------------------------------------------------

    fn progress_dialog(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        Modal::new(Id::unique("vault-progress")).frame(theme::card().fill(theme::pal().window)).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.label(theme::strong(job.title));
                ui.add(Label::new(theme::muted(&job.file).size(12.5)).truncate());
                ui.add(ProgressBar::new(job.fraction).desired_width(ui.available_width()));
                ui.add_space(6.0);
                let stopping = job.stop.load(Ordering::Relaxed);
                let cancel = Button::new(if stopping { "Stopping\u{2026}" } else { "Cancel" }).min_size(vec2(ui.available_width(), 32.0));
                if ui.add_enabled(!stopping, cancel).clicked() {
                    job.stop.store(true, Ordering::Relaxed);
                }
            });
        });
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn change_dialog(&mut self, ctx: &egui::Context) {
        let (mut submit, mut cancel) = (false, false);
        let Some(form) = &mut self.change else { return };
        let modal = Modal::new(Id::unique("vault-change")).frame(theme::card().fill(theme::pal().window)).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new("Change password").font(FontId::new(20.0, theme::display())));
            ui.add_space(6.0);
            if let Some(error) = &form.error {
                error_box(ui, error);
            }
            ui.label(theme::strong("Current password").size(12.5));
            let first = form.old.edit(ui, "Current password", true);
            if std::mem::take(&mut form.focus) {
                first.request_focus();
            }
            ui.label(theme::strong("New password").size(12.5));
            form.new.edit(ui, "At least 12 characters", true);
            ui.label(theme::strong("Confirm new password").size(12.5));
            form.again.edit(ui, "Repeat new password", true);
            ui.add_space(4.0);
            ui.label(theme::muted("Every file is encrypted again under a new key, so this can take a while for a big vault.").size(12.5));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let half = (ui.available_width() - 8.0) / 2.0;
                cancel = ui.add(Button::new("Cancel").min_size(vec2(half, 34.0))).clicked();
                submit = ui.add(theme::primary_button("Change password").min_size(vec2(half, 34.0))).clicked();
            });
        });
        if submit {
            self.change_password(ctx);
        } else if cancel || modal.should_close() {
            self.change = None;
        }
    }

    /// The last question before files are removed. Cancel has the focus; Escape or a click outside also cancels.
    fn remove_question(&mut self, ctx: &egui::Context) {
        let Some(view) = &self.view else { return };
        let gone: Vec<&str> = view.files.iter().filter(|file| self.selected.contains(&file.id)).map(|file| file.name.as_str()).collect();
        let (mut confirmed, mut cancelled) = (false, gone.is_empty());
        let modal = Modal::new(Id::unique("vault-remove")).frame(theme::card().fill(theme::pal().window)).show(ctx, |ui| {
            ui.set_width(460.0);
            let title = format!("Remove {} item{} from the vault?", gone.len(), plural(gone.len()));
            ui.label(RichText::new(title).font(FontId::new(20.0, theme::display())));
            ui.add_space(6.0);
            let mut names: Vec<String> = gone.iter().take(5).map(|name| (*name).to_owned()).collect();
            if gone.len() > 5 {
                names.push(format!("...and {} more", gone.len() - 5));
            }
            theme::code_block(ui, &names.join("\n"));
            ui.add_space(6.0);
            ui.label(theme::muted("The vault file is rewritten without them. Anything you have not extracted first is lost."));
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                confirmed = ui.add(theme::danger_button("Remove from vault").min_size(vec2(170.0, 34.0))).clicked();
                let cancel = ui.add(Button::new("Cancel").min_size(vec2(100.0, 34.0)));
                // Cancel takes the keyboard on the frame the question opens.
                if ui.memory(|memory| memory.focused().is_none()) {
                    cancel.request_focus();
                }
                cancelled |= cancel.clicked();
            });
        });
        if confirmed {
            self.removing = false;
            self.remove_selected(ctx);
        } else if cancelled || modal.should_close() {
            self.removing = false;
        }
    }
}

impl Default for VaultPage {
    fn default() -> Self {
        Self::new()
    }
}

fn column(text: &str) -> RichText {
    RichText::new(text).font(FontId::new(11.0, theme::bold())).color(theme::pal().muted).extra_letter_spacing(0.8)
}

/// A red box with a message, for a problem with what was typed.
fn error_box(ui: &mut Ui, text: &str) {
    let bad = theme::pal().bad;
    Frame::new()
        .fill(bad.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0, bad.gamma_multiply(0.4)))
        .corner_radius(CornerRadius::same(theme::pal().radius_inset))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(Label::new(RichText::new(text).size(13.5).color(bad)).wrap());
        });
    ui.add_space(6.0);
}

/// One row of the folder list. Returns true when clicked.
fn folder_row(ui: &mut Ui, name: &str, depth: usize, count: usize, chosen: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    let p = theme::pal();
    let radius = CornerRadius::same(p.radius_widget);
    if chosen {
        ui.painter().rect_filled(rect, radius, p.accent.gamma_multiply(0.14));
        theme::accent_bar(ui, rect, p.accent);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, radius, p.accent.gamma_multiply(0.06));
    }
    let mut row = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(10.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
    row.add_space(depth as f32 * 12.0);
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.label(theme::muted(count.to_string()).size(12.0));
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let text = if chosen { theme::strong(name).size(13.5) } else { RichText::new(name).size(13.5) };
            ui.add(Label::new(text).truncate());
        });
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// One row of the file table, exactly `ROW` tall: tick box, type, name (with its folder underneath), size, date.
/// Returns the tick box's response.
#[allow(clippy::too_many_arguments)]
fn table_row(
    ui: &mut Ui,
    tick: impl FnOnce(&mut Ui) -> egui::Response,
    kind: impl FnOnce(&mut Ui),
    name: &str,
    folder: Option<&str>,
    size: &str,
    date: &str,
    header: bool,
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW - ui.spacing().item_spacing.y), Sense::hover());
    if !header && ui.rect_contains_pointer(rect) {
        ui.painter().rect_filled(rect, CornerRadius::same(theme::pal().radius_widget), theme::pal().accent.gamma_multiply(0.05));
    }
    let mut row = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
    let ticked = tick(&mut row);
    // Each cell keeps its full width whatever is in it, so the columns line up from row to row.
    row.allocate_ui_with_layout(vec2(72.0, rect.height()), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(72.0);
        kind(ui);
    });
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let cell = |ui: &mut Ui, width: f32, layout: Layout, text: &str| {
            ui.allocate_ui_with_layout(vec2(width, rect.height()), layout, |ui| {
                ui.set_min_width(width);
                ui.label(if header { column(text) } else { theme::muted(text).size(13.0) });
            });
        };
        cell(ui, 104.0, Layout::left_to_right(Align::Center), date);
        cell(ui, 76.0, Layout::right_to_left(Align::Center), size);
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if header {
                ui.add_space((rect.height() - 14.0) / 2.0);
                ui.label(column(name));
            } else {
                ui.add_space(if folder.is_some() { 2.0 } else { (rect.height() - 18.0) / 2.0 });
                ui.add(Label::new(RichText::new(name).size(13.5)).truncate());
                if let Some(folder) = folder {
                    ui.add(Label::new(theme::muted(folder).size(11.5)).truncate());
                }
            }
        });
    });
    ticked
}

#[cfg(test)]
mod tests {
    use std::fs;

    use eframe::egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    const PW: &str = "correct horse battery staple";
    /// The lowest scrypt cost the format allows, so these tests take moments.
    const FAST: u8 = 14;

    /// A throwaway folder under the temp folder, removed when the test ends.
    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("zu-vault-ui-{tag}-{}", std::process::id()));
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
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    type Deck = Harness<'static, VaultPage>;

    /// The page in a window-less test harness, drawn the way the app draws it.
    fn harness(idle: Duration) -> Deck {
        let mut page = VaultPage::with_idle(idle);
        page.cost = FAST;
        let mut harness = Harness::builder()
            .with_size([1100.0, 760.0])
            .with_accessibility_check(false)
            .with_context_setup(theme::install)
            .build_ui_state(
                |ui, page: &mut VaultPage| {
                    let ctx = ui.ctx().clone();
                    page.poll(&ctx);
                    page.show(ui);
                },
                page,
            );
        harness.run_steps(3);
        harness
    }

    /// Draws frames until the running vault task has finished.
    fn settle(harness: &mut Deck) {
        let started = Instant::now();
        harness.step();
        while harness.state().busy() {
            assert!(started.elapsed() < Duration::from_secs(60), "the vault task did not finish");
            std::thread::sleep(Duration::from_millis(5));
            harness.step();
        }
        harness.run_steps(3);
    }

    /// Creates a vault through the page (skipping only the save dialog) and waits until it is unlocked.
    fn create(harness: &mut Deck, path: &std::path::Path) {
        let ctx = harness.ctx.clone();
        let page = harness.state_mut();
        *page.new_password.text = PW.to_owned();
        *page.new_again.text = PW.to_owned();
        page.create_at(&ctx, path.to_owned());
        settle(harness);
        assert!(harness.state().unlocked(), "{:?}", harness.state().lock_error);
    }

    fn add(harness: &mut Deck, paths: Vec<PathBuf>) {
        let ctx = harness.ctx.clone();
        harness.state_mut().add_paths(&ctx, paths, false);
        settle(harness);
    }

    fn toasts(harness: &Deck) -> Vec<String> {
        harness.state().toasts.texts().into_iter().map(str::to_owned).collect()
    }

    #[test]
    fn files_are_added_listed_extracted_and_removed_through_the_page() {
        let sandbox = Sandbox::new("flow");
        let file = sandbox.0.join("v.zvault");
        let loose = sandbox.file(&["a.txt"], b"alpha");
        sandbox.file(&["docs", "b.pdf"], &[7u8; 3000]);
        sandbox.file(&["docs", "deep", "c.bin"], b"");
        let mut harness = harness(IDLE);
        harness.get_by_label("No vault file chosen");

        create(&mut harness, &file);
        harness.get_by_label("v.zvault");
        harness.get_by_label("No files yet. Click Add files to get started, or drop files onto this window.");

        add(&mut harness, vec![loose, sandbox.0.join("docs")]);
        assert_eq!(toasts(&harness), ["Added 3 files"]);
        for shown in ["a.txt", "b.pdf", "c.bin", "docs/deep", "Unlocked  \u{b7}  3 files  \u{b7}  2.9 KB"] {
            harness.get_by_label(shown);
        }

        // The folder list narrows the table; searching narrows it further.
        harness.get_by_label("deep").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("a.txt").is_none() && harness.query_by_label("b.pdf").is_none());
        harness.get_by_label("c.bin");
        harness.get_by_label("All files").click();
        harness.run_steps(3);
        harness.state_mut().search = "PDF".to_owned();
        harness.run_steps(3);
        assert!(harness.query_by_label("a.txt").is_none());
        harness.get_by_label("b.pdf");
        harness.state_mut().search.clear();
        harness.run_steps(3);

        // The box in the header ticks every listed file.
        harness.get_all_by_role(Role::CheckBox).next().expect("the header tick box").click();
        harness.run_steps(3);
        harness.get_by_label("3 files selected");

        let out = sandbox.0.join("out");
        fs::create_dir_all(&out).unwrap();
        let ctx = harness.ctx.clone();
        harness.state_mut().extract_to(&ctx, out.clone());
        settle(&mut harness);
        assert!(toasts(&harness).contains(&"Extracted 3 files".to_owned()));
        assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(fs::read(out.join("docs").join("b.pdf")).unwrap(), [7u8; 3000]);
        assert_eq!(fs::read(out.join("docs").join("deep").join("c.bin")).unwrap(), b"");

        // Removing asks first; Cancel changes nothing.
        harness.get_by_label("Remove").click();
        harness.run_steps(3);
        harness.get_by_label("Remove 3 items from the vault?");
        harness.get_by_label("Cancel").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Remove 3 items from the vault?").is_none());
        assert_eq!(harness.state().view.as_ref().unwrap().files.len(), 3);

        harness.get_by_label("Remove").click();
        harness.run_steps(3);
        harness.get_by_label("Remove from vault").click();
        settle(&mut harness);
        assert!(toasts(&harness).contains(&"Removed 3 files".to_owned()));
        harness.get_by_label("No files yet. Click Add files to get started, or drop files onto this window.");
        assert_eq!(Vault::open(&file, PW).unwrap().files().len(), 0, "the vault file on disk agrees");
    }

    #[test]
    fn locking_wipes_the_vault_and_unlocking_needs_the_right_password() {
        let sandbox = Sandbox::new("lock");
        let file = sandbox.0.join("v.zvault");
        let mut harness = harness(IDLE);
        create(&mut harness, &file);
        add(&mut harness, vec![sandbox.file(&["a.txt"], b"alpha")]);

        harness.get_by_label("Lock vault").click();
        harness.run_steps(3);
        assert!(!harness.state().unlocked());
        assert!(harness.state().shared().vault.is_none(), "the keys are gone, not just hidden");
        assert!(harness.query_by_label("a.txt").is_none());
        harness.get_by_label("Locked. Your files are encrypted on this PC and never uploaded");

        // Dropped files have nowhere to go while locked.
        let ctx = harness.ctx.clone();
        harness.state_mut().add_paths(&ctx, vec![file.clone()], false);
        assert!(!harness.state().busy());

        harness.state_mut().picked = Some(file.clone());
        *harness.state_mut().password.text = "not the password".to_owned();
        harness.run_steps(2);
        harness.get_by_label("Unlock vault").click();
        settle(&mut harness);
        harness.get_by_label("Wrong password, or the vault file is damaged.");
        assert!(!harness.state().unlocked());
        assert!(harness.state().password.text.is_empty(), "a typed password is not kept after it is used");

        *harness.state_mut().password.text = PW.to_owned();
        harness.run_steps(2);
        harness.get_by_label("Unlock vault").click();
        settle(&mut harness);
        assert!(harness.state().unlocked());
        harness.get_by_label("a.txt");
    }

    #[test]
    fn an_idle_vault_locks_itself() {
        let sandbox = Sandbox::new("idle");
        let mut harness = harness(Duration::from_millis(1500));
        create(&mut harness, &sandbox.0.join("v.zvault"));
        let started = Instant::now();
        while harness.state().unlocked() {
            assert!(started.elapsed() < Duration::from_secs(10), "the vault never locked");
            std::thread::sleep(Duration::from_millis(20));
            harness.step();
        }
        harness.run_steps(2);
        assert!(harness.state().shared().vault.is_none());
        harness.get_by_label(IDLE_MESSAGE);
        harness.get_by_label("Unlock vault");
    }

    #[test]
    fn the_password_is_changed_through_the_dialog() {
        let sandbox = Sandbox::new("change");
        let file = sandbox.0.join("v.zvault");
        let new = "a totally different passphrase 42";
        let mut harness = harness(IDLE);
        create(&mut harness, &file);
        add(&mut harness, vec![sandbox.file(&["a.txt"], b"alpha")]);

        let open_dialog = |harness: &mut Deck| {
            harness.get_by_role_and_label(Role::Button, "Change password").click();
            harness.run_steps(3);
        };
        let fill = |harness: &mut Deck, old: &str, new: &str, again: &str| {
            let form = harness.state_mut().change.as_mut().expect("the dialog is open");
            (*form.old.text, *form.new.text, *form.again.text) = (old.to_owned(), new.to_owned(), again.to_owned());
            harness.run_steps(2);
            // With the dialog open there are two such buttons: the one in the sidebar, then the one in the dialog.
            harness.get_all_by_role_and_label(Role::Button, "Change password").last().unwrap().click();
        };

        open_dialog(&mut harness);
        fill(&mut harness, PW, new, "something else entirely");
        harness.run_steps(3);
        harness.get_by_label("Passwords do not match.");
        fill(&mut harness, PW, "too short", "too short");
        harness.run_steps(3);
        harness.get_by_label("Use at least 12 characters.");

        fill(&mut harness, "not the password", new, new);
        settle(&mut harness);
        assert_eq!(toasts(&harness), ["Added 1 file", "The current password is wrong."]);
        assert!(harness.state().change.is_none());

        open_dialog(&mut harness);
        fill(&mut harness, PW, new, new);
        settle(&mut harness);
        assert!(toasts(&harness).contains(&"Password changed successfully.".to_owned()));
        assert!(harness.state().unlocked(), "the vault stays open with its new keys");

        harness.get_by_label("Lock vault").click();
        harness.run_steps(3);
        assert!(Vault::open(&file, PW).is_err());
        assert_eq!(Vault::open(&file, new).unwrap().files().len(), 1);
    }

    #[test]
    fn a_new_vault_needs_a_long_matching_password_that_is_hard_to_guess() {
        let mut harness = harness(IDLE);
        harness.get_by_label("Create new").click();
        harness.run_steps(3);
        harness.get_by_label("Enter a password");
        harness.get_by_label("There is no password recovery: if you forget it, nobody can open the files.");

        // Each of these stops before the save dialog would open.
        let mut try_with = |first: &str, again: &str, shown: &str| {
            *harness.state_mut().new_password.text = first.to_owned();
            *harness.state_mut().new_again.text = again.to_owned();
            harness.run_steps(2);
            harness.get_by_label("Create vault\u{2026}").click();
            harness.run_steps(3);
            harness.get_by_label(shown);
            assert!(!harness.state().busy() && !harness.state().unlocked());
        };
        try_with("", "", "Enter a new password.");
        try_with("short", "short", "Use at least 12 characters.");
        try_with(PW, "correct horse battery stapler", "Passwords do not match.");
        try_with(
            "passwordpassword1",
            "passwordpassword1",
            "That password is too easy to guess. Use a longer passphrase made of several unrelated words.",
        );
        // The meter under the fields follows what is typed.
        harness.get_by_label("Good");
    }

    #[test]
    fn an_extract_folder_picked_after_the_app_locked_decrypts_nothing() {
        let sandbox = Sandbox::new("dialog");
        let mut harness = harness(IDLE);
        create(&mut harness, &sandbox.0.join("v.zvault"));
        add(&mut harness, vec![sandbox.file(&["a.txt"], b"alpha")]);
        let ids: Vec<String> = harness.state().view.as_ref().unwrap().files.iter().map(|f| f.id.clone()).collect();
        harness.state_mut().selected.extend(ids);
        let out = sandbox.0.join("out");
        fs::create_dir_all(&out).unwrap();

        // The owner clicks Extract and walks away with the folder picker open; the app locks.
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let picked = out.clone();
        let pending = Pending::open(&harness.ctx, move |_| {
            gate.recv().ok();
            Some(vec![picked])
        });
        harness.state_mut().dialog = Some((DialogFor::Extract, pending));
        harness.run_steps(2);
        // What the app lock does the moment it engages: wipe the keys and cancel open dialogs.
        harness.state().key_wiper()();
        super::super::dialog::cancel_all(&harness.ctx);
        assert!(harness.state().shared().vault.is_none(), "the keys are gone before any frame is drawn");

        // Someone else picks the folder.
        release.send(()).unwrap();
        let started = Instant::now();
        while harness.state().dialog.is_some() {
            assert!(started.elapsed() < Duration::from_secs(5), "the dialog's answer never arrived");
            std::thread::sleep(Duration::from_millis(5));
            harness.step();
        }
        settle(&mut harness);
        assert!(!harness.state().busy(), "no extraction started");
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0, "nothing was decrypted into the folder");

        // Even an extraction started directly finds no keys.
        let ctx = harness.ctx.clone();
        harness.state_mut().extract_to(&ctx, out.clone());
        settle(&mut harness);
        assert!(toasts(&harness).contains(&"The vault is locked.".to_owned()));
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    }

    #[test]
    fn sizes_dates_types_and_folders_read_like_the_original() {
        for (bytes, text) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1 KB"),
            (1536, "1.5 KB"),
            (40_000, "39.1 KB"),
            (1_048_576, "1 MB"),
            (3_460_300, "3.3 MB"),
            (1_073_741_824, "1.00 GB"),
            (1_610_612_736, "1.50 GB"),
        ] {
            assert_eq!(size_text(bytes), text, "{bytes} bytes");
        }
        assert_eq!(date_text(0), "\u{2014}");
        assert!(date_text(1_700_000_000_000).ends_with(", 2023"));
        assert_eq!(kind_of("holiday.JPG").0, "IMG");
        assert_eq!(kind_of("archive.tar.gz").0, "GZ");
        assert_eq!(kind_of("notes.markdown").0, "MARK");
        assert_eq!(kind_of("Makefile").0, "MAKE", "a name without a dot is used as its own type, as in the original");
        assert_eq!((file_name("a/b/c.txt"), folder_of("a/b/c.txt"), folder_of("c.txt")), ("c.txt", "a/b", ""));
        assert!(in_folder("a/b/c.txt", "a") && in_folder("a/b/c.txt", "a/b"));
        assert!(!in_folder("ab/c.txt", "a") && !in_folder("c.txt", "a"));
    }
}
