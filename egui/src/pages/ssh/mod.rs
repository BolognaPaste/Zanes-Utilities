//! Native connection manager, host verification, interactive prompts and session tabs.
mod browser;
mod terminal;
use super::dialog::Pending;
use crate::theme;
use browser::Browser;
use eframe::egui::{self, Ui, vec2};
use std::{path::PathBuf, sync::Arc, time::Duration};
use terminal::Terminal;
use tokio::sync::{mpsc::error::TryRecvError, oneshot, watch};
use zanes_utilities::{
    settings::Settings,
    ssh::{self, Event, Profile, Secret, Session, Trust},
};

struct Form {
    host: String,
    port: String,
    user: String,
    key_mode: bool,
    key: Option<PathBuf>,
    secret: Secret,
    picking: Option<Pending<PathBuf>>,
    save: bool,
    error: String,
}
impl Default for Form {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: "22".into(),
            user: String::new(),
            key_mode: false,
            key: None,
            secret: Secret::default(),
            picking: None,
            save: false,
            error: String::new(),
        }
    }
}
impl Form {
    fn fill(&mut self, profile: &Profile) {
        *self = Self {
            host: profile.host.clone(),
            user: profile.user.clone(),
            port: profile.port.to_string(),
            key_mode: profile.key.is_some(),
            key: profile.key.clone(),
            ..Default::default()
        };
    }
    fn profile(&self) -> Result<Profile, String> {
        let port = match self.port.trim() {
            "" => 22,
            n => n.parse().map_err(|_| "Enter a port from 1 to 65535.")?,
        };
        let profile = Profile {
            host: self.host.trim().into(),
            user: self.user.trim().into(),
            port,
            key: if self.key_mode { Some(self.key.clone().ok_or("Choose a private key file.")?) } else { None },
        };
        profile.validate()?;
        if !self.key_mode && self.secret.is_empty() {
            return Err("Enter your password.".into());
        }
        Ok(profile)
    }
    fn show(&mut self, ui: &mut Ui, enabled: bool) -> bool {
        let mut submit = false;
        if let Some(choice) = self.picking.as_ref().and_then(Pending::poll) {
            self.picking = None;
            if let Some(path) = choice {
                self.key = Some(path);
                self.secret = Secret::default()
            }
        }
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::section(ui, "Connection");
            ui.add_space(7.);
            let width = ui.available_width();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(width - 98.);
                    ui.label(theme::muted("Host name or IP address"));
                    submit |= field(ui, &mut self.host, "server.example.com", false);
                });
                ui.vertical(|ui| {
                    ui.set_width(86.);
                    ui.label(theme::muted("Port"));
                    submit |= field(ui, &mut self.port, "22", false);
                });
            });
            ui.label(theme::muted("User name"));
            submit |= field(ui, &mut self.user, "Your account on the server", false);
            ui.add_space(7.);
            theme::section(ui, "Authentication");
            let old = self.key_mode;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.key_mode, false, "Password");
                ui.selectable_value(&mut self.key_mode, true, "Private key");
            });
            if self.key_mode != old {
                self.secret = Secret::default()
            }
            if self.key_mode {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Choose key…").clicked() {
                        self.picking = Some(Pending::open(ui.ctx(), |d| d.set_title("Select a private key").pick_file()))
                    }
                    ui.label(theme::muted(self.key.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "No file selected".into())));
                });
            }
            submit |= field(ui, &mut self.secret, if self.key_mode { "Passphrase, if required" } else { "Password" }, true);
            ui.checkbox(&mut self.save, "Save this profile after sign-in");
            ui.label(theme::muted("Passwords and passphrases are never saved.").size(13.));
            ui.add_space(7.);
            submit |= ui.add_enabled(enabled, theme::primary_button("Connect").min_size(vec2(ui.available_width(), 37.))).clicked();
            if !self.error.is_empty() {
                ui.colored_label(theme::pal().warn, &self.error);
            }
        });
        enabled && submit
    }
}
fn field(ui: &mut Ui, text: &mut String, hint: &str, secret: bool) -> bool {
    let r = ui.add_sized([ui.available_width(), 31.], egui::TextEdit::singleline(text).password(secret).hint_text(hint).char_limit(1024));
    if secret && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), r.id) {
        state.clear_undoer();
        state.store(ui.ctx(), r.id);
    }
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

enum Question {
    Verify(oneshot::Sender<bool>),
    Challenge { heading: String, prompts: Vec<(String, bool)>, values: Vec<Secret>, answer: oneshot::Sender<Vec<Secret>> },
}
struct Tab {
    profile: Profile,
    save: bool,
    session: Option<Session>,
    ready: bool,
    terminal: Terminal,
    browser: Browser,
    files: bool,
    algorithm: String,
    fp: String,
    question: Option<Question>,
    message: String,
}
impl Tab {
    fn new(profile: Profile, session: Session, save: bool) -> Self {
        Self {
            profile,
            save,
            session: Some(session),
            ready: false,
            terminal: Terminal::default(),
            browser: Browser::default(),
            files: false,
            algorithm: String::new(),
            fp: String::new(),
            question: None,
            message: String::new(),
        }
    }
    fn close(&mut self, why: String) {
        self.session = None;
        self.ready = false;
        self.files = false;
        self.browser = Browser::default();
        self.question = None;
        self.message = why;
    }
    fn poll(&mut self, settings: &mut Settings) {
        for _ in 0..64 {
            let Some(session) = &mut self.session else { break };
            let event = match session.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => Event::End("Connection closed.".into()),
            };
            match event {
                Event::Verify { algorithm, fp, answer } => {
                    let addr = self.profile.endpoint();
                    self.algorithm = algorithm;
                    self.fp = fp;
                    match settings.ssh.trust(&addr, &self.fp) {
                        Trust::Match => {
                            let _ = answer.send(true);
                        }
                        Trust::Changed => {
                            let _ = answer.send(false);
                            self.close(format!("Server identity changed for {addr}. Connection refused.\nSaved  {}\nReceived  {}\nVerify the new fingerprint with the server owner before forgetting the saved one.",settings.ssh.known[&addr],self.fp));
                        }
                        Trust::New => self.question = Some(Question::Verify(answer)),
                    }
                }
                Event::Challenge { heading, prompts, answer } => {
                    let values = vec![Secret::default(); prompts.len()];
                    self.question = Some(Question::Challenge { heading, prompts, values, answer })
                }
                Event::Ready => {
                    self.ready = true;
                    self.terminal.connected();
                    if self.save {
                        settings.ssh.remember(self.profile.clone());
                        settings.save();
                    }
                }
                Event::Output(data) => self.terminal.write(&data),
                Event::Files(result) => self.browser.finish(result),
                Event::Progress(message) => self.browser.message = message,
                Event::End(why) => self.close(why),
            }
        }
    }
    fn prompt(&mut self, ui: &Ui, settings: &mut Settings) {
        let Some(q) = &mut self.question else { return };
        let mut accept = false;
        let modal = egui::Modal::new(egui::Id::unique("ssh-request")).frame(theme::card().fill(theme::pal().window)).show(ui.ctx(), |ui| {
            ui.set_width(470.);
            let verify = matches!(q, Question::Verify(_));
            theme::heading(ui, if verify { "Trust this server?" } else { "Complete sign-in" });
            ui.label(theme::strong(self.profile.label()));
            match q {
                Question::Verify(_) => {
                    ui.label(
                        "Check this fingerprint with the server owner before continuing. The app will remember it for this host and port.",
                    );
                    ui.monospace(format!("{}\n{}", self.algorithm, self.fp));
                }
                Question::Challenge { heading, prompts, values, .. } => {
                    egui::ScrollArea::vertical().max_height(300.).show(ui, |ui| {
                        ui.label(heading.as_str());
                        for ((prompt, echo), value) in prompts.iter().zip(values) {
                            ui.label(prompt);
                            field(ui, value, "", !*echo);
                        }
                    });
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    ui.close()
                }
                accept = ui.add(theme::primary_button(if verify { "Trust and connect" } else { "Continue" })).clicked();
            });
        });
        if accept {
            match self.question.take().unwrap() {
                Question::Verify(answer) => {
                    let addr = self.profile.endpoint();
                    if answer.is_closed() {
                        self.close("The server request expired.".into());
                        return;
                    }
                    match settings.ssh.trust(&addr, &self.fp) {
                        Trust::Changed => {
                            self.close("A different identity is already saved for this server.".into());
                            return;
                        }
                        Trust::New => {
                            settings.ssh.known.insert(addr.clone(), self.fp.clone());
                            settings.save();
                            if settings.save_failed {
                                settings.ssh.known.remove(&addr);
                                self.close("Could not save this fingerprint. Connection cancelled.".into());
                                return;
                            }
                        }
                        Trust::Match => {}
                    }
                    let _ = answer.send(true);
                }
                Question::Challenge { answer, values, .. } => {
                    let _ = answer.send(values);
                }
            }
        } else if modal.should_close() {
            self.close("Sign-in cancelled.".into())
        }
    }
    fn show(&mut self, ui: &mut Ui, settings: &mut Settings) -> bool {
        let mut retry = false;
        let mut disconnect = false;
        ui.horizontal_wrapped(|ui| {
            if self.ready {
                theme::tag(ui, "Connected", theme::pal().ok).on_hover_text(format!("{}  {}", self.algorithm, self.fp));
                if ui.selectable_value(&mut self.files, false, "Terminal").clicked() {
                    self.terminal.focus = true
                }
                ui.selectable_value(&mut self.files, true, "Files");
            } else if self.session.is_some() {
                ui.spinner();
                ui.label("Connecting…");
            } else {
                theme::tag(ui, "Closed", theme::pal().muted);
            }
            ui.label(theme::strong(self.profile.label()));
            if self.session.is_some() {
                disconnect = ui.button(if self.ready { "Disconnect" } else { "Cancel" }).clicked()
            } else {
                retry = ui.button("Reconnect…").clicked()
            }
        });
        if disconnect {
            self.close("Disconnected.".into())
        }
        if !self.message.is_empty() {
            ui.colored_label(theme::pal().warn, &self.message);
        }
        if self.files
            && let Some(session) = &self.session
        {
            self.browser.show(ui, &session.files);
        } else {
            let old = settings.ssh.font;
            let tx = self.session.as_ref().filter(|_| self.ready && self.question.is_none()).map(|s| &s.input);
            if self.terminal.show(ui, &mut settings.ssh.font, tx) {
                self.message = "Input was too large or the server is busy. Retry in smaller pieces.".into()
            }
            if old != settings.ssh.font {
                settings.save()
            }
        }
        self.prompt(ui, settings);
        retry
    }
}

pub struct SshPage {
    form: Form,
    tabs: Vec<Tab>,
    active: Option<usize>,
    forget: Option<String>,
    preview: bool,
    locks: watch::Sender<u64>,
}
impl SshPage {
    pub fn new(preview: bool) -> Self {
        Self { form: Form::default(), tabs: vec![], active: None, forget: None, preview, locks: watch::channel(0).0 }
    }
    pub fn lock_hook(&self) -> Arc<dyn Fn() + Send + Sync> {
        let locks = self.locks.clone();
        Arc::new(move || locks.send_modify(|n| *n = n.wrapping_add(1)))
    }
    pub fn lock(&mut self) {
        self.tabs.clear();
        self.active = None;
        self.form = Form::default();
        self.forget = None;
    }
    pub fn poll(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        for tab in &mut self.tabs {
            tab.poll(settings)
        }
        if self.tabs.iter().any(|t| t.session.is_some()) {
            ctx.request_repaint_after(Duration::from_millis(32))
        }
    }
    fn connect(&mut self) -> Result<(), String> {
        if self.preview || self.tabs.len() >= ssh::LIMIT {
            return Err("Close a tab before opening another.".into());
        }
        let profile = self.form.profile()?;
        let session = Session::start(profile.clone(), std::mem::take(&mut self.form.secret), self.locks.subscribe())?;
        self.active = Some(self.tabs.len());
        self.tabs.push(Tab::new(profile, session, self.form.save));
        self.form.error.clear();
        Ok(())
    }
    pub fn show(&mut self, ui: &mut Ui, settings: &mut Settings) {
        ui.horizontal(|ui| {
            theme::title(ui, "SSH terminal");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(theme::muted(format!("{} / {} sessions", self.tabs.iter().filter(|t| t.session.is_some()).count(), ssh::LIMIT)));
            });
        });
        ui.add_space(7.);
        let mut close = None;
        if !self.tabs.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if ui.selectable_label(self.active.is_none(), "+ New connection").clicked() {
                    self.active = None
                }
                for (i, tab) in self.tabs.iter_mut().enumerate() {
                    let name = tab.profile.label();
                    let label = if tab.question.is_some() { format!("Verify  {name}") } else { name };
                    if ui.selectable_label(self.active == Some(i), label).clicked() {
                        self.active = Some(i);
                        tab.terminal.focus = true
                    }
                    if ui.small_button("×").on_hover_text("Close tab").clicked() {
                        close = Some(i)
                    }
                    ui.separator();
                }
            });
            ui.add_space(5.);
        }
        if let Some(i) = close {
            self.tabs.remove(i);
            self.active = match self.active {
                Some(n) if n == i => self.tabs.len().checked_sub(1),
                Some(n) if n > i => Some(n - 1),
                other => other,
            };
        }
        if let Some(i) = self.active {
            ui.push_id(i, |ui| {
                let tab = &mut self.tabs[i];
                if tab.show(ui, settings) {
                    self.form.fill(&tab.profile);
                    self.tabs.remove(i);
                    self.active = None;
                }
            });
        } else {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.columns(2, |cols| {
                    let can = self.tabs.len() < ssh::LIMIT;
                    if self.form.show(&mut cols[0], can)
                        && let Err(e) = self.connect()
                    {
                        self.form.error = e
                    }
                    if !can {
                        cols[0].label(theme::muted("Close a tab to open another session."));
                    }
                    self.saved(&mut cols[1], settings);
                });
            });
        }
    }
    fn saved(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let mut remove = None;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::section(ui, "Saved connections");
            ui.add_space(8.);
            if settings.ssh.profiles.is_empty() {
                ui.label(theme::strong("No saved connections"));
                ui.label(theme::muted("Save a profile to reuse the host, port, user name and optional key path."));
            }
            for (i, p) in settings.ssh.profiles.iter().enumerate() {
                ui.label(theme::strong(p.label()));
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::muted(format!("Port {}  ·  {}", p.port, if p.key.is_some() { "Private key" } else { "Password" })));
                    if ui.button("Use").clicked() {
                        self.form.fill(p)
                    }
                    if ui.button("Remove").clicked() {
                        remove = Some(i)
                    }
                });
            }
        });
        if let Some(i) = remove {
            settings.ssh.profiles.remove(i);
            settings.save()
        }
        ui.add_space(8.);
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::section(ui, "Trusted servers");
            ui.add_space(8.);
            if settings.ssh.known.is_empty() {
                ui.label(theme::strong("Verify on first connection"));
                ui.label(theme::muted(
                    "Compare the SHA-256 fingerprint with the server owner’s copy. A changed fingerprint blocks sign-in.",
                ));
            }
            for (addr, fp) in &settings.ssh.known {
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::strong(addr));
                    if ui.button("Forget…").clicked() {
                        self.forget = Some(addr.clone())
                    }
                });
                ui.monospace(fp);
            }
        });
        if let Some(addr) = self.forget.clone() {
            let mut yes = false;
            let modal =
                egui::Modal::new(egui::Id::unique("ssh-forget")).frame(theme::card().fill(theme::pal().window)).show(ui.ctx(), |ui| {
                    ui.set_width(390.);
                    theme::heading(ui, "Forget this fingerprint?");
                    ui.label(&addr);
                    ui.label(
                        "Verify the server with its owner before trusting a different key. You will be asked again on the next connection.",
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            ui.close()
                        }
                        yes = ui.add(theme::danger_button("Forget")).clicked();
                    });
                });
            if yes {
                settings.ssh.known.remove(&addr);
                settings.save()
            }
            if yes || modal.should_close() {
                self.forget = None
            }
        }
    }
}
