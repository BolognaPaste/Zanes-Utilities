//! App lock: the screen that covers the whole app while it is locked, the watchdog that locks it after a chosen
//! time without keyboard or mouse use, and the App lock and Data protection cards on the Settings page.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui::{self, Button, ComboBox, FontId, Label, Margin, RichText, Ui, vec2};
use zanes_utilities::history::now_ms;
use zanes_utilities::keystore::MIN_PW;
use zanes_utilities::lock::{AUTO_MINUTES, AppLock, MIN_LEN, Refused, system_idle_ms};
use zanes_utilities::protect::{Method, Protection};

use super::{Secret, dialog};
use crate::theme::{self, Toasts};

/// How often the watchdog looks at the idle time, as in the original.
const WATCH_EVERY: Duration = Duration::from_secs(15);

/// What the watchdog thread shares with the page.
struct Shared {
    locked: bool,
    /// The lock just engaged and the app has not reacted yet (the vault locks with it).
    just_locked: bool,
    /// The lock screen has not been drawn since the lock engaged, so its form should start fresh.
    fresh: bool,
    /// The auto-lock time in minutes while a password is set, else 0.
    auto: u32,
    ctx: Option<egui::Context>,
    /// Run the moment the lock engages, on whichever thread engages it (the vault wipes its keys this way).
    hooks: Vec<Arc<dyn Fn() + Send + Sync>>,
}

impl Shared {
    /// Locks the app: from this moment no file dialog's answer is used, the hooks run, and the window is asked
    /// to draw the lock screen.
    fn engage(&mut self) {
        self.locked = true;
        self.just_locked = true;
        self.fresh = true;
        for hook in &self.hooks {
            hook();
        }
        // Before the first frame there is no window yet, so no dialog can be open either.
        if let Some(ctx) = &self.ctx {
            dialog::cancel_all(ctx);
            ctx.request_repaint();
        }
    }
}

/// A message under a form: good news, or a problem.
struct Note {
    text: String,
    bad: bool,
}

/// The App lock and Data protection cards' fields.
#[derive(Default)]
struct Forms {
    new: Secret,
    new_again: Secret,
    current: Secret,
    change_new: Secret,
    change_again: Secret,
    remove_current: Secret,
    /// Data protection: the app lock password, when one is set, to switch to a data password.
    data_current: Secret,
    data_new: Secret,
    data_again: Secret,
    /// Data protection: the password, to go back to the Windows account.
    data_back: Secret,
}

/// Work that can take a moment (the data password's scrypt needs 128 MB and about half a second). It runs on the
/// frame after it was asked for, so the frame in between can show that something is happening.
struct Later {
    run: fn(&mut LockPage),
    asked_on_frame: u64,
}

impl Forms {
    fn clear(&mut self) {
        *self = Self::default();
    }
}

pub struct LockPage {
    lock: AppLock,
    shared: Arc<Mutex<Shared>>,
    toasts: Toasts,

    // The lock screen.
    password: Secret,
    error: Option<String>,
    /// Wrong attempts have to wait until this moment.
    wait_until: Option<Instant>,
    focus: bool,

    // The settings cards.
    forms: Forms,
    note: Option<Note>,
    data_note: Option<Note>,
    later: Option<Later>,
}

fn minutes_text(minutes: u32) -> String {
    match minutes {
        0 => "Never".to_owned(),
        1 => "1 minute".to_owned(),
        60 => "1 hour".to_owned(),
        m => format!("{m} minutes"),
    }
}

impl LockPage {
    /// Loads the lock from `dir`. When a password is set (the lock's own, or the one locking the saved data) the app
    /// starts locked.
    pub fn new(dir: &Path, protection: Protection) -> Self {
        Self::with_watch(dir, WATCH_EVERY, system_idle_ms, protection)
    }

    /// As `new`, with the watchdog's interval and idle-time source chosen (tests pass their own).
    fn with_watch(dir: &Path, every: Duration, idle_ms: fn() -> u64, protection: Protection) -> Self {
        let lock = AppLock::load_with(dir, protection);
        let shared = Arc::new(Mutex::new(Shared {
            locked: lock.enabled(),
            just_locked: lock.enabled(),
            fresh: true,
            auto: lock.auto(),
            ctx: None,
            hooks: Vec::new(),
        }));
        // The watchdog runs on its own clock, so the app locks on time even while minimised or in the background.
        let watched = Arc::downgrade(&shared);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(every);
                let Some(shared) = watched.upgrade() else { break };
                let mut shared = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if !shared.locked && shared.auto > 0 && idle_ms() >= u64::from(shared.auto) * 60_000 {
                    shared.engage();
                }
            }
        });
        Self {
            lock,
            shared,
            toasts: Toasts::default(),
            password: Secret::default(),
            error: None,
            wait_until: None,
            focus: true,
            forms: Forms::default(),
            note: None,
            data_note: None,
            later: None,
        }
    }

    /// Runs `run` on the next frame, unless other work is already waiting.
    fn run_next_frame(&mut self, ctx: &egui::Context, run: fn(&mut Self)) {
        if self.later.is_none() {
            self.later = Some(Later { run, asked_on_frame: ctx.cumulative_frame_nr() });
            ctx.request_repaint();
        }
    }

    /// True while work waits for the next frame.
    fn busy(&self) -> bool {
        self.later.is_some()
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// True while the app is locked.
    pub fn locked(&self) -> bool {
        self.shared().locked
    }

    /// True when a password is set.
    pub fn enabled(&self) -> bool {
        self.lock.enabled()
    }

    /// True once after the lock engages, so the app can lock whatever else needs locking.
    pub fn take_just_locked(&self) -> bool {
        std::mem::take(&mut self.shared().just_locked)
    }

    /// Locks the app now. Does nothing when no password is set.
    pub fn lock_now(&mut self) {
        if !self.enabled() {
            return;
        }
        let mut shared = self.shared();
        if !shared.locked {
            shared.engage();
        }
    }

    /// Runs `hook` every time the lock engages, right away on the thread that engages it, before the window has
    /// drawn anything. Used to wipe secrets that must not wait for the next frame.
    pub fn on_lock(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        self.shared().hooks.push(hook);
    }

    /// Lets the watchdog wake the window, and does work that was waiting for this frame. Called every frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        {
            let mut shared = self.shared();
            if shared.ctx.is_none() {
                shared.ctx = Some(ctx.clone());
            }
        }
        if self.later.as_ref().is_some_and(|later| ctx.cumulative_frame_nr() > later.asked_on_frame)
            && let Some(later) = self.later.take()
        {
            (later.run)(self);
            ctx.request_repaint();
        }
    }

    /// Keeps the watchdog's copy of the auto-lock time up to date.
    fn sync_auto(&self) {
        let auto = self.lock.auto();
        self.shared().auto = auto;
    }

    // ---- The lock screen ------------------------------------------------------------------------------------------

    /// Seconds left before the next try, or `None` when trying is allowed.
    fn waiting(&mut self) -> Option<u64> {
        let until = self.wait_until?;
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            self.wait_until = None;
            self.error = None;
            self.focus = true;
            return None;
        }
        Some(left.as_secs_f64().ceil() as u64)
    }

    fn try_unlock(&mut self) {
        if self.password.text.is_empty() || self.waiting().is_some() {
            return;
        }
        let password = self.password.take();
        match self.lock.unlock(&password, now_ms()) {
            Ok(()) => {
                self.shared().locked = false;
                self.error = None;
            }
            Err(refused) => {
                self.error = Some(refused.error.clone());
                if refused.wait > 0 {
                    self.wait_until = Some(Instant::now() + Duration::from_secs(refused.wait));
                }
                self.focus = true;
            }
        }
    }

    /// The screen that covers the whole window while the app is locked.
    pub fn show_lock_screen(&mut self, ui: &mut Ui) {
        // Each time the lock engages the form starts empty, hidden and focused, whoever locked it.
        if std::mem::take(&mut self.shared().fresh) {
            self.password.clear();
            self.error = None;
            self.focus = true;
        }
        let waiting = self.waiting();
        if waiting.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.28).max(40.0));
            let card = ui.allocate_ui(vec2(420.0, 0.0), |ui| {
                theme::card().inner_margin(Margin::same(28)).show(ui, |ui| {
                    ui.set_width(364.0);
                    ui.vertical_centered(|ui| {
                        padlock(ui, 34.0, theme::pal().accent);
                        ui.add_space(6.0);
                        let title = theme::fx::decode(ui, "lock-title", "Zane's Utilities is locked");
                        ui.label(RichText::new(title).font(FontId::new(22.0, theme::display())));
                        ui.label(theme::muted("Enter your password to continue."));
                    });
                    ui.add_space(10.0);
                    let field = self.password.edit(ui, "Password", waiting.is_none());
                    if std::mem::take(&mut self.focus) && waiting.is_none() {
                        field.request_focus();
                    }
                    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.add_space(6.0);
                    let unlock = theme::primary_button("Unlock").min_size(vec2(ui.available_width(), 36.0));
                    if (ui.add_enabled(waiting.is_none() && !self.busy(), unlock).clicked() || entered) && !self.password.text.is_empty() {
                        self.error = None;
                        self.run_next_frame(ui.ctx(), Self::try_unlock);
                    }
                    let message = match waiting {
                        Some(left) => Some(format!("Too many wrong attempts. Try again in {left} s.")),
                        None => self.error.clone(),
                    };
                    if self.busy() {
                        ui.add_space(6.0);
                        ui.vertical_centered(|ui| ui.label(theme::muted("Checking\u{2026}")));
                    } else if let Some(message) = message {
                        ui.add_space(6.0);
                        ui.vertical_centered(|ui| ui.label(RichText::new(message).color(theme::pal().bad)));
                    }
                });
            });
            if theme::skin() == zanes_utilities::settings::Skin::Cyberdeck {
                let stroke = egui::Stroke::new(1.5, theme::pal().accent.gamma_multiply(0.6));
                theme::brackets(ui.painter(), card.response.rect.expand(6.0), 16.0, stroke);
            }
        });
    }

    // ---- The App lock card on the Settings page -------------------------------------------------------------------

    fn say(&mut self, text: impl Into<String>, bad: bool) {
        self.note = Some(Note { text: text.into(), bad });
    }

    fn refused(&mut self, refused: &Refused) {
        self.say(refused.message(), true);
    }

    fn turn_on(&mut self) {
        let (first, again) = (self.forms.new.take(), self.forms.new_again.take());
        if first.encode_utf16().count() < MIN_LEN {
            return self.say(format!("Use at least {MIN_LEN} characters."), true);
        }
        if *first != *again {
            return self.say("The two passwords do not match.", true);
        }
        match self.lock.set(&first, "", now_ms()) {
            Ok(()) => {
                self.forms.clear();
                self.sync_auto();
                self.say("App lock is on. The app will ask for this password each time it opens.", false);
                self.toasts.add("App lock is on", true);
            }
            Err(refused) => self.refused(&refused),
        }
    }

    /// Checks the Change password form; when it is filled in right, the change runs on the next frame (with the data
    /// password it takes a moment).
    fn ask_change(&mut self, ctx: &egui::Context) {
        let min = self.lock.min_len();
        if self.forms.current.text.is_empty() {
            return self.say("Enter your current password.", true);
        }
        if self.forms.change_new.text.encode_utf16().count() < min {
            return self.say(format!("Use at least {min} characters."), true);
        }
        if *self.forms.change_new.text != *self.forms.change_again.text {
            return self.say("The two new passwords do not match.", true);
        }
        self.say("Working\u{2026} this takes a moment.", false);
        self.run_next_frame(ctx, Self::change);
    }

    fn change(&mut self) {
        let (current, first) = (self.forms.current.take(), self.forms.change_new.take());
        self.forms.change_again.clear();
        match self.lock.set(&first, &current, now_ms()) {
            Ok(()) => {
                self.forms.clear();
                self.say("Password changed.", false);
                self.toasts.add("Password changed", true);
            }
            Err(refused) => self.refused(&refused),
        }
    }

    fn remove(&mut self) {
        let current = self.forms.remove_current.take();
        if current.is_empty() {
            return self.say("Enter your current password.", true);
        }
        match self.lock.remove(&current, now_ms()) {
            Ok(()) => {
                self.forms.clear();
                self.sync_auto();
                self.say("App lock is off.", false);
                self.toasts.add("App lock is off", true);
            }
            Err(refused) => self.refused(&refused),
        }
    }

    fn set_auto(&mut self, minutes: u32) {
        match self.lock.set_auto(minutes) {
            Ok(()) => {
                self.sync_auto();
                let text = match minutes {
                    0 => "Auto-lock is off.".to_owned(),
                    1 => "The app will lock after 1 minute without keyboard or mouse use.".to_owned(),
                    m => format!("The app will lock after {m} minutes without keyboard or mouse use."),
                };
                self.say(text, false);
            }
            Err(refused) => self.refused(&refused),
        }
    }

    /// The App lock card's contents. Returns true when it asked to lock the app now.
    pub fn settings_card(&mut self, ui: &mut Ui) -> bool {
        let mut lock_now = false;
        let p = theme::pal();
        ui.label(theme::muted(
            "Lock the whole app behind a password. It asks for the password every time the app opens, and whenever you press the \
             padlock at the top of the menu (or Ctrl+L).",
        ));
        ui.add_space(6.0);
        let (status, color) =
            if self.enabled() { ("App lock is on", p.ok) } else { ("App lock is off. Anyone who opens the app can use it.", p.muted) };
        ui.label(RichText::new(status).font(FontId::new(14.5, theme::bold())).color(color));
        ui.add_space(4.0);

        let labelled = |ui: &mut Ui, label: &str, secret: &mut Secret| {
            ui.label(theme::strong(label).size(12.5));
            secret.edit(ui, "", true);
        };
        if !self.enabled() {
            labelled(ui, "New password", &mut self.forms.new);
            labelled(ui, "Repeat password", &mut self.forms.new_again);
            ui.add_space(4.0);
            if ui.add(theme::primary_button("Turn on app lock")).clicked() {
                self.turn_on();
            }
        } else {
            if ui.add(theme::primary_button("Lock now")).clicked() {
                lock_now = true;
            }
            theme::heading(ui, "Auto-lock");
            ui.horizontal(|ui| {
                ui.label(theme::muted("Lock after no keyboard or mouse use for"));
                let mut minutes = self.lock.auto();
                ComboBox::from_id_salt("lock-auto").selected_text(minutes_text(minutes)).show_ui(ui, |ui| {
                    for choice in AUTO_MINUTES {
                        ui.selectable_value(&mut minutes, choice, minutes_text(choice));
                    }
                });
                if minutes != self.lock.auto() {
                    self.set_auto(minutes);
                }
            });

            theme::heading(ui, "Change password");
            labelled(ui, "Current password", &mut self.forms.current);
            labelled(ui, "New password", &mut self.forms.change_new);
            labelled(ui, "Repeat new password", &mut self.forms.change_again);
            ui.add_space(4.0);
            if ui.add_enabled(!self.busy(), Button::new("Change password")).clicked() {
                self.ask_change(ui.ctx());
            }

            // The data password cannot be taken off here: the saved data would have nothing left to protect it.
            if !self.lock.data_password() {
                theme::heading(ui, "Turn off app lock");
                labelled(ui, "Current password", &mut self.forms.remove_current);
                ui.add_space(4.0);
                if ui.add(Button::new("Remove password")).clicked() {
                    self.remove();
                }
            }
        }
        show_note(ui, self.note.as_ref(), self.later.is_some());
        ui.add_space(8.0);
        ui.label(
            theme::muted(
                "The lock keeps other people out of this app. Your saved data is encrypted separately (see Data protection); the \
                 Encrypted vault keeps its own password, and an open vault is locked too whenever the app locks.",
            )
            .size(12.5),
        );
        if self.lock.data_password() {
            ui.add(
                Label::new(
                    theme::muted(format!(
                        "This password also protects your saved data, so it cannot be turned off here (use Data protection to go \
                     back to your Windows account). Forgot it? Nothing can be recovered: the only way back in is to delete the files \
                     {} and {} from this folder (the second holds the same password for the lock), which makes the app start fresh, \
                     and the old saved data is lost for good: {}",
                        zanes_utilities::keystore::LOC,
                        zanes_utilities::lock::FILE,
                        self.lock.dir().display()
                    ))
                    .size(12.5),
                )
                .wrap(),
            );
        } else if self.enabled() {
            ui.add(
                Label::new(theme::muted(format!(
                    "Forgot the password? There is no reset. The lock can only be taken off by deleting the file {} from this folder: {}",
                    zanes_utilities::lock::FILE,
                    self.lock.dir().display()
                ))
                .size(12.5))
                .wrap(),
            );
        }
        lock_now
    }

    // ---- The Data protection card on the Settings page ------------------------------------------------------------

    fn say_data(&mut self, text: impl Into<String>, bad: bool) {
        self.data_note = Some(Note { text: text.into(), bad });
    }

    /// Checks the "Use a password" form; when it is filled in right, the switch runs on the next frame.
    fn ask_data_password(&mut self, ctx: &egui::Context) {
        if self.forms.data_new.text.encode_utf16().count() < MIN_PW {
            return self.say_data(format!("Use at least {MIN_PW} characters."), true);
        }
        if *self.forms.data_new.text != *self.forms.data_again.text {
            return self.say_data("The two passwords do not match.", true);
        }
        if self.enabled() && self.forms.data_current.text.is_empty() {
            return self.say_data("Enter your current app lock password.", true);
        }
        self.say_data("Working\u{2026} this takes a moment.", false);
        self.run_next_frame(ctx, Self::use_data_password);
    }

    fn use_data_password(&mut self) {
        let (current, password) = (self.forms.data_current.take(), self.forms.data_new.take());
        self.forms.data_again.clear();
        match self.lock.use_data_password(&password, &current, now_ms()) {
            Ok(()) => {
                self.forms.clear();
                self.sync_auto();
                self.say_data(
                    "Done. The app will ask for this password every time it opens, and it is now your app lock password too.",
                    false,
                );
                self.toasts.add("Data is now protected by your password", true);
            }
            Err(refused) => self.say_data(refused.message(), true),
        }
    }

    fn ask_windows(&mut self, ctx: &egui::Context) {
        if self.forms.data_back.text.is_empty() {
            return self.say_data("Enter your current password.", true);
        }
        self.say_data("Working\u{2026} this takes a moment.", false);
        self.run_next_frame(ctx, Self::use_windows);
    }

    fn use_windows(&mut self) {
        let current = self.forms.data_back.take();
        match self.lock.use_windows(&current, now_ms()) {
            Ok(()) => {
                self.forms.clear();
                self.say_data(
                    "Done. The keys are protected by your Windows account again. The app lock keeps the same password; change or \
                     remove it in the App lock section.",
                    false,
                );
                self.toasts.add("Data is now protected by your Windows account", true);
            }
            Err(refused) => self.say_data(refused.message(), true),
        }
    }

    /// The Data protection card's contents.
    pub fn data_protection_card(&mut self, ui: &mut Ui) {
        let p = theme::pal();
        ui.add(
            Label::new(theme::muted(
                "Data protection covers scan history, shredding stats, settings, saved SSH profiles, chat data, the game library \
                 and optimizer backups. WebView2 site data, captures, downloads and exported reports are stored separately.",
            ))
            .wrap(),
        );
        ui.add_space(6.0);
        let status = self.lock.protection().status();
        let two = " Saved data is encrypted twice with AES-256-GCM, and the keys move to a new place each time the app starts.";
        let (text, color) = match (status.on || status.pending, status.method) {
            (true, Method::Password) => (format!("Active.{two} The keys are locked with your own password."), p.ok),
            (true, Method::Windows) => (format!("Active.{two} The keys are protected by your Windows account."), p.ok),
            (true, _) => (
                "Active, but Windows could not protect the keys on this PC, so they are kept in a private file next to the data. \
                 The data is still encrypted twice."
                    .to_owned(),
                p.warn,
            ),
            (false, _) => {
                ("Not active: encryption could not start, so data is saved the normal way. Restart the app to try again.".to_owned(), p.bad)
            }
        };
        ui.add(Label::new(RichText::new(text).font(FontId::new(14.5, theme::bold())).color(color)).wrap());
        ui.add_space(4.0);

        let labelled = |ui: &mut Ui, label: &str, secret: &mut Secret| {
            ui.label(theme::strong(label).size(12.5));
            secret.edit(ui, "", true);
        };
        if status.on && status.method != Method::Password {
            theme::heading(ui, "Use a password instead of your Windows account");
            ui.add(
                Label::new(theme::muted(
                    "Nothing can then be opened without the password, even by a program running as you. The app asks for it every \
                     time it opens (it becomes your app lock password too), and opening takes about half a second longer. If it is \
                     forgotten, the saved data cannot be recovered.",
                ))
                .wrap(),
            );
            if self.enabled() {
                labelled(ui, "Current app lock password", &mut self.forms.data_current);
            }
            labelled(ui, &format!("New password (at least {MIN_PW} characters)"), &mut self.forms.data_new);
            labelled(ui, "Repeat password", &mut self.forms.data_again);
            ui.add_space(4.0);
            if ui.add_enabled(!self.busy(), theme::primary_button("Use a password")).clicked() {
                self.ask_data_password(ui.ctx());
            }
        } else if status.on {
            theme::heading(ui, "Go back to your Windows account");
            ui.add(
                Label::new(theme::muted(
                    "The keys are protected by Windows again and the app no longer needs the password to open its saved data. To \
                     change the password, use the App lock section.",
                ))
                .wrap(),
            );
            labelled(ui, "Current password", &mut self.forms.data_back);
            ui.add_space(4.0);
            if ui.add_enabled(!self.busy(), Button::new("Use my Windows account")).clicked() {
                self.ask_windows(ui.ctx());
            }
        }
        show_note(ui, self.data_note.as_ref(), self.later.is_some());
        ui.add_space(8.0);
        ui.add(
            Label::new(
                theme::muted(
                    "The limit with the Windows account: a program running as you while you are signed in can ask Windows for the \
                     key, as this app does. A password closes that gap. Moving the keys and the look-alike decoy files only make a \
                     copied folder harder to work with; the protection itself is the Windows account or the password. The app \
                     lock's own file is not encrypted: it holds only a scrypt hash of the password. Vault files keep their own \
                     password.",
                )
                .size(12.5),
            )
            .wrap(),
        );
    }

    /// Draws the lock's corner messages.
    pub fn show_toasts(&mut self, ctx: &egui::Context) {
        self.toasts.show(ctx);
    }
}

/// A message under a form. While work is waiting it is shown muted, as it says what is happening.
fn show_note(ui: &mut Ui, note: Option<&Note>, busy: bool) {
    let Some(note) = note else { return };
    let p = theme::pal();
    let color = if busy && !note.bad {
        p.muted
    } else if note.bad {
        p.bad
    } else {
        p.ok
    };
    ui.add_space(6.0);
    ui.add(Label::new(RichText::new(&note.text).color(color)).wrap());
}

/// A padlock drawn with shapes, `size` points tall.
pub fn padlock(ui: &mut Ui, size: f32, color: egui::Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size * 0.8, size), egui::Sense::click());
    paint_padlock(ui.painter(), rect, color);
    response
}

/// Paints a padlock filling `rect`: a body in the lower part and a shackle arching over it.
pub fn paint_padlock(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new((rect.height() * 0.09).max(1.5), color);
    let body = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.top() + rect.height() * 0.45), rect.max);
    painter.rect_stroke(body, egui::CornerRadius::same((rect.height() * 0.1) as u8), stroke, egui::StrokeKind::Inside);
    let radius = rect.width() * 0.3;
    let centre = egui::pos2(rect.center().x, rect.top() + radius + stroke.width / 2.0);
    let mut points: Vec<egui::Pos2> = (0..=16)
        .map(|i| {
            let angle = std::f32::consts::PI * (1.0 + i as f32 / 16.0);
            centre + vec2(angle.cos() * radius, angle.sin() * radius)
        })
        .collect();
    points.insert(0, egui::pos2(centre.x - radius, body.top()));
    points.push(egui::pos2(centre.x + radius, body.top()));
    painter.add(egui::Shape::line(points, stroke));
    painter.circle_filled(body.center(), rect.height() * 0.07, color);
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use eframe::egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    /// A throwaway folder under the temp folder, removed when the test ends.
    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("zu-lock-ui-{tag}-{}", std::process::id()));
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

    type Deck = Harness<'static, LockPage>;

    /// The page as the app shows it: the lock screen while locked, else the App lock and Data protection cards.
    fn harness(page: LockPage) -> Deck {
        let mut harness = Harness::builder()
            .with_size([900.0, 1700.0])
            .with_accessibility_check(false)
            .with_context_setup(theme::install)
            .build_ui_state(
                |ui, page: &mut LockPage| {
                    let ctx = ui.ctx().clone();
                    page.poll(&ctx);
                    if page.locked() {
                        page.show_lock_screen(ui);
                        return;
                    }
                    if page.settings_card(ui) {
                        page.lock_now();
                    }
                    ui.separator();
                    page.data_protection_card(ui);
                },
                page,
            );
        harness.run_steps(3);
        harness
    }

    fn never_idle() -> u64 {
        0
    }

    fn type_into(harness: &mut Deck, pick: impl FnOnce(&mut LockPage) -> &mut Secret, text: &str) {
        *pick(harness.state_mut()).text = text.to_owned();
        harness.run_steps(2);
    }

    #[test]
    fn turning_the_lock_on_locking_and_unlocking() {
        let sandbox = Sandbox::new("flow");
        let mut harness = harness(LockPage::with_watch(&sandbox.0, WATCH_EVERY, never_idle, Protection::none()));
        harness.get_by_label("App lock is off. Anyone who opens the app can use it.");
        assert!(!harness.state().locked());

        type_into(&mut harness, |p| &mut p.forms.new, "abc");
        type_into(&mut harness, |p| &mut p.forms.new_again, "abc");
        harness.get_by_label("Turn on app lock").click();
        harness.run_steps(3);
        harness.get_by_label("Use at least 4 characters.");

        type_into(&mut harness, |p| &mut p.forms.new, "open sesame");
        type_into(&mut harness, |p| &mut p.forms.new_again, "open sesame!");
        harness.get_by_label("Turn on app lock").click();
        harness.run_steps(3);
        harness.get_by_label("The two passwords do not match.");
        assert!(!harness.state().enabled());

        type_into(&mut harness, |p| &mut p.forms.new, "open sesame");
        type_into(&mut harness, |p| &mut p.forms.new_again, "open sesame");
        harness.get_by_label("Turn on app lock").click();
        harness.run_steps(3);
        harness.get_by_label("App lock is on. The app will ask for this password each time it opens.");
        assert!(harness.state().enabled());
        assert!(sandbox.0.join(zanes_utilities::lock::FILE).exists());
        assert!(harness.state().forms.new.text.is_empty(), "the typed password does not stay in the form");

        harness.get_by_label("Lock now").click();
        harness.run_steps(3);
        assert!(harness.state().locked());
        assert!(harness.state().take_just_locked(), "the app hears about the lock once");
        assert!(!harness.state().take_just_locked());
        harness.get_by_label("Enter your password to continue.");
        assert!(harness.query_by_label("Lock now").is_none(), "nothing behind the lock is drawn");

        type_into(&mut harness, |p| &mut p.password, "open says me");
        harness.get_by_label("Unlock").click();
        harness.run_steps(3);
        harness.get_by_label("Wrong password.");
        assert!(harness.state().locked());

        type_into(&mut harness, |p| &mut p.password, "open sesame");
        harness.get_by_label("Unlock").click();
        harness.run_steps(3);
        assert!(!harness.state().locked());
        harness.get_by_label("App lock is on");

        // A fresh start with a password set begins locked.
        assert!(LockPage::with_watch(&sandbox.0, WATCH_EVERY, never_idle, Protection::none()).locked());
    }

    #[test]
    fn five_wrong_passwords_make_the_lock_screen_wait() {
        let sandbox = Sandbox::new("wait");
        AppLock::load(&sandbox.0).set("open sesame", "", 0).unwrap();
        let mut harness = harness(LockPage::with_watch(&sandbox.0, WATCH_EVERY, never_idle, Protection::none()));
        assert!(harness.state().locked());
        for _ in 0..5 {
            type_into(&mut harness, |p| &mut p.password, "guess");
            harness.get_by_label("Unlock").click();
            harness.run_steps(3);
        }
        harness.get_by_label("Too many wrong attempts. Try again in 5 s.");
        // While waiting, even the right password is not tried.
        type_into(&mut harness, |p| &mut p.password, "open sesame");
        harness.state_mut().try_unlock();
        harness.run_steps(2);
        assert!(harness.state().locked());
        assert_eq!(harness.state().lock.throttle().0, 5, "the attempt during the wait was not counted");
    }

    static IDLE_MS: AtomicU64 = AtomicU64::new(0);

    fn test_idle() -> u64 {
        IDLE_MS.load(Ordering::Relaxed)
    }

    #[test]
    fn the_app_locks_itself_after_the_chosen_idle_time() {
        let sandbox = Sandbox::new("auto");
        AppLock::load(&sandbox.0).set("open sesame", "", 0).unwrap();
        let mut harness = harness(LockPage::with_watch(&sandbox.0, Duration::from_millis(20), test_idle, Protection::none()));
        type_into(&mut harness, |p| &mut p.password, "open sesame");
        harness.get_by_label("Unlock").click();
        harness.run_steps(3);
        assert!(!harness.state().locked());
        harness.state().take_just_locked();
        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        harness.state().on_lock(Arc::new(move || flag.store(true, Ordering::SeqCst)));

        // Auto-lock is off by default: a long idle time does nothing.
        IDLE_MS.store(10 * 60_000, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(120));
        assert!(!harness.state().locked());

        IDLE_MS.store(0, Ordering::Relaxed);
        harness.state_mut().set_auto(5);
        harness.run_steps(2);
        harness.get_by_label("The app will lock after 5 minutes without keyboard or mouse use.");
        assert_eq!(AppLock::load(&sandbox.0).auto(), 5, "the choice is saved");

        // Four minutes idle is not enough; five is.
        IDLE_MS.store(4 * 60_000, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(120));
        assert!(!harness.state().locked());
        IDLE_MS.store(5 * 60_000, Ordering::Relaxed);
        let started = Instant::now();
        while !harness.state().locked() {
            assert!(started.elapsed() < Duration::from_secs(5), "auto-lock never fired");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(harness.state().take_just_locked());
        assert!(ran.load(Ordering::SeqCst), "the hook ran on the watchdog thread, before any frame was drawn");
        harness.run_steps(2);
        harness.get_by_label("Enter your password to continue.");
    }

    #[test]
    fn locking_throws_away_an_open_dialogs_answer_and_starts_the_form_fresh() {
        let sandbox = Sandbox::new("dialog");
        AppLock::load(&sandbox.0).set("open sesame", "", 0).unwrap();
        let mut harness = harness(LockPage::with_watch(&sandbox.0, WATCH_EVERY, never_idle, Protection::none()));
        type_into(&mut harness, |p| &mut p.password, "open sesame");
        harness.get_by_label("Unlock").click();
        harness.run_steps(3);

        // A file dialog is open when the app locks; someone else picks something in it afterwards.
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let open = dialog::Pending::open(&harness.ctx, move |_| {
            gate.recv().ok();
            Some(vec![PathBuf::from("picked after the lock")])
        });
        let wrong_try_then_lock = |harness: &mut Deck| {
            // A wrong try and a shown password, left behind on the lock screen from the last time.
            harness.state_mut().error = Some("Wrong password.".to_owned());
            *harness.state_mut().password.text = "half typed".to_owned();
            harness.state_mut().lock_now();
        };
        wrong_try_then_lock(&mut harness);
        release.send(()).unwrap();
        let started = Instant::now();
        let answer = loop {
            if let Some(answer) = open.poll() {
                break answer;
            }
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(answer, None, "the answer picked after the lock is thrown away");

        harness.run_steps(2);
        assert!(harness.state().password.text.is_empty(), "the lock screen starts empty");
        assert!(harness.query_by_label("Wrong password.").is_none(), "an old message is not shown");
    }

    #[test]
    fn changing_and_removing_the_password_need_the_current_one() {
        let sandbox = Sandbox::new("change");
        AppLock::load(&sandbox.0).set("open sesame", "", 0).unwrap();
        let mut harness = harness(LockPage::with_watch(&sandbox.0, WATCH_EVERY, never_idle, Protection::none()));
        type_into(&mut harness, |p| &mut p.password, "open sesame");
        harness.get_by_label("Unlock").click();
        harness.run_steps(3);

        harness.get_by_role_and_label(Role::Button, "Change password").click();
        harness.run_steps(3);
        harness.get_by_label("Enter your current password.");
        type_into(&mut harness, |p| &mut p.forms.current, "not it");
        type_into(&mut harness, |p| &mut p.forms.change_new, "new secret");
        type_into(&mut harness, |p| &mut p.forms.change_again, "new secret");
        harness.get_by_role_and_label(Role::Button, "Change password").click();
        harness.run_steps(3);
        harness.get_by_label("Wrong password.");
        type_into(&mut harness, |p| &mut p.forms.current, "open sesame");
        type_into(&mut harness, |p| &mut p.forms.change_new, "new secret");
        type_into(&mut harness, |p| &mut p.forms.change_again, "new secret");
        harness.get_by_role_and_label(Role::Button, "Change password").click();
        harness.run_steps(3);
        harness.get_by_label("Password changed.");
        assert!(AppLock::load(&sandbox.0).check("new secret", 0).is_ok());

        type_into(&mut harness, |p| &mut p.forms.remove_current, "open sesame");
        harness.get_by_label("Remove password").click();
        harness.run_steps(3);
        harness.get_by_label("Wrong password.");
        assert!(harness.state().enabled());
        type_into(&mut harness, |p| &mut p.forms.remove_current, "new secret");
        harness.get_by_label("Remove password").click();
        harness.run_steps(3);
        harness.get_by_label("App lock is off.");
        assert!(!harness.state().enabled());
        assert!(!sandbox.0.join(zanes_utilities::lock::FILE).exists());
        // Without a password, locking does nothing.
        harness.state_mut().lock_now();
        assert!(!harness.state().locked());
    }

    const TWO: &str = " Saved data is encrypted twice with AES-256-GCM, and the keys move to a new place each time the app starts.";

    #[test]
    fn the_data_password_from_the_settings_card_to_the_lock_screen_and_back() {
        let sandbox = Sandbox::new("data");
        let page = LockPage::with_watch(&sandbox.0, WATCH_EVERY, never_idle, Protection::start(&sandbox.0));
        let mut harness = harness(page);
        harness.get_by_label(&format!("Active.{TWO} The keys are protected by your Windows account."));
        assert!(!harness.state().locked());

        type_into(&mut harness, |p| &mut p.forms.data_new, "short");
        type_into(&mut harness, |p| &mut p.forms.data_again, "short");
        harness.get_by_label("Use a password").click();
        harness.run_steps(3);
        harness.get_by_label("Use at least 8 characters.");

        type_into(&mut harness, |p| &mut p.forms.data_new, "correct horse");
        type_into(&mut harness, |p| &mut p.forms.data_again, "correct horse");
        harness.get_by_label("Use a password").click();
        harness.step();
        harness.get_by_label("Working\u{2026} this takes a moment.");
        harness.run_steps(4);
        harness.get_by_label("Done. The app will ask for this password every time it opens, and it is now your app lock password too.");
        harness.get_by_label(&format!("Active.{TWO} The keys are locked with your own password."));
        assert!(harness.state().enabled() && harness.state().lock.data_password());
        assert!(sandbox.0.join(zanes_utilities::lock::FILE).exists(), "the app lock got the same password");
        assert!(harness.state().forms.data_new.text.is_empty(), "the typed password does not stay in the form");
        assert!(harness.query_by_label("Remove password").is_none(), "the data password cannot be removed from the App lock card");

        // A new start is locked, and the keys wait for the password.
        let fresh = LockPage::with_watch(&sandbox.0, WATCH_EVERY, never_idle, Protection::start(&sandbox.0));
        assert!(fresh.locked());
        assert!(fresh.lock.protection().status().pending);
        let mut harness = self::harness(fresh);
        type_into(&mut harness, |p| &mut p.password, "wrong guess");
        harness.get_by_label("Unlock").click();
        harness.step();
        harness.get_by_label("Checking\u{2026}");
        harness.run_steps(4);
        harness.get_by_label("Wrong password.");
        assert!(harness.state().locked());
        type_into(&mut harness, |p| &mut p.password, "correct horse");
        harness.get_by_label("Unlock").click();
        harness.run_steps(5);
        assert!(!harness.state().locked());
        assert!(harness.state().lock.protection().take_unlocked(), "the app hears that the saved data can be read now");

        type_into(&mut harness, |p| &mut p.forms.data_back, "wrong guess");
        harness.get_by_label("Use my Windows account").click();
        harness.run_steps(5);
        harness.get_by_label("Wrong password.");
        type_into(&mut harness, |p| &mut p.forms.data_back, "correct horse");
        harness.get_by_label("Use my Windows account").click();
        harness.run_steps(5);
        harness.get_by_label(
            "Done. The keys are protected by your Windows account again. The app lock keeps the same password; change or remove it \
             in the App lock section.",
        );
        assert!(!harness.state().lock.data_password());
        assert!(harness.state().enabled(), "the app lock stays on");
        harness.get_by_label("Remove password");
        assert!(
            !LockPage::with_watch(&sandbox.0, WATCH_EVERY, never_idle, Protection::start(&sandbox.0)).lock.protection().status().pending
        );
    }

    #[test]
    fn switching_with_an_app_lock_set_asks_for_its_password() {
        let sandbox = Sandbox::new("data-lock");
        AppLock::load(&sandbox.0).set("open sesame", "", 0).unwrap();
        let page = LockPage::with_watch(&sandbox.0, WATCH_EVERY, never_idle, Protection::start(&sandbox.0));
        page.shared().locked = false;
        let mut harness = harness(page);
        harness.get_by_label("Current app lock password");
        type_into(&mut harness, |p| &mut p.forms.data_new, "correct horse");
        type_into(&mut harness, |p| &mut p.forms.data_again, "correct horse");
        harness.get_by_label("Use a password").click();
        harness.run_steps(3);
        harness.get_by_label("Enter your current app lock password.");
        type_into(&mut harness, |p| &mut p.forms.data_current, "open sesame");
        harness.get_by_label("Use a password").click();
        harness.run_steps(5);
        assert!(harness.state().lock.data_password());
        assert!(AppLock::load_with(&sandbox.0, Protection::start(&sandbox.0)).check("correct horse", 0).is_ok());
    }
}
