//! Phone Link. Only the open page initiates scans. An active mirror survives navigation.
use super::dialog::Pending;
use crate::theme;
use eframe::egui::{self, Rect, Stroke, Ui, vec2};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use zanes_utilities::{
    phone::{self, Action, Cancel, Device, Key, Log, Mirror, Preferences, Tools},
    settings::Settings,
};

struct Scan {
    tools: Option<Tools>,
    version: String,
    devices: Result<Vec<Device>, String>,
}
struct Job {
    worker: JoinHandle<Result<Option<PathBuf>, String>>,
    busy: &'static str,
    done: &'static str,
}
pub struct PhonePage {
    dir: PathBuf,
    preview: bool,
    cancel: Arc<Mutex<Cancel>>,
    scan: Option<JoinHandle<Scan>>,
    next: Instant,
    checked: bool,
    tools: Option<Tools>,
    version: String,
    devices: Vec<Device>,
    scan_error: String,
    mirror: Option<Mirror>,
    log: Log,
    job: Option<Job>,
    picker: Option<(String, Pending<PathBuf>)>,
    install: Option<(String, PathBuf)>,
    status: String,
    error: String,
    saved: Option<PathBuf>,
}
impl PhonePage {
    pub fn new(dir: &Path, preview: bool) -> Self {
        Self {
            dir: dir.to_owned(),
            preview,
            cancel: Arc::default(),
            scan: None,
            next: Instant::now(),
            checked: false,
            tools: if preview { Tools::find(dir) } else { None },
            version: String::new(),
            devices: vec![],
            scan_error: String::new(),
            mirror: None,
            log: Log::default(),
            job: None,
            picker: None,
            install: None,
            status: String::new(),
            error: String::new(),
            saved: None,
        }
    }
    pub fn lock_hook(&self) -> Arc<dyn Fn() + Send + Sync> {
        let token = self.cancel.clone();
        Arc::new(move || token.lock().unwrap().stop())
    }
    fn token(&self) -> Cancel {
        self.cancel.lock().unwrap().clone()
    }
    pub fn shutdown(&mut self) {
        self.token().stop();
        self.mirror.take();
        if let Some(job) = self.job.take() {
            let _ = job.worker.join();
        }
    }
    pub fn lock(&mut self) {
        self.token().stop();
        if let Some(m) = &self.mirror {
            m.stop()
        }
        self.picker = None;
        self.install = None;
        self.scan = None;
        self.devices.clear();
        self.checked = false;
        self.next = Instant::now();
        *self.cancel.lock().unwrap() = Cancel::default();
    }
    fn refresh(&mut self, manual: bool) {
        if self.preview || self.scan.is_some() {
            return;
        }
        let token = self.token();
        let dir = self.dir.clone();
        let old = self.tools.clone();
        let cache = self.devices.clone();
        let previous = self.version.clone();
        self.scan = Some(thread::spawn(move || {
            let tools = if manual || old.is_none() { Tools::find(&dir) } else { old.clone() };
            let mut version = String::new();
            let mut devices = Ok(vec![]);
            if let Some(t) = &tools {
                let reuse = old.as_ref() == Some(t) && !manual;
                version = if reuse { previous } else { t.version(&token) };
                devices = t.devices(if reuse { &cache } else { &[] }, &token);
            }
            Scan { tools, version, devices }
        }));
    }
    fn selected(&self, p: &Preferences) -> Option<&Device> {
        self.devices.iter().find(|d| d.serial() == p.serial && d.ready())
    }
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.picker.is_some() || self.install.is_some()
    }
    fn act(&mut self, p: &Preferences, action: Action) {
        if self.busy() || self.preview {
            return;
        }
        let (Some(tools), Some(d)) = (self.tools.clone(), self.selected(p).cloned()) else { return };
        let (busy, done) = match action {
            Action::Screenshot => ("Taking screenshot…", "Screenshot saved."),
            Action::Key(_) => ("Sending command…", ""),
            Action::Install(_) => ("Installing… Check the phone for a confirmation prompt.", "Android confirmed installation."),
        };
        let token = self.token();
        self.error.clear();
        self.status.clear();
        self.job = Some(Job { worker: thread::spawn(move || tools.action(&d, action, &token)), busy, done });
    }
    fn result(&mut self, result: Result<Option<PathBuf>, String>, done: &str) {
        match result {
            Ok(file) => {
                self.status = done.into();
                if file.is_some() {
                    self.saved = file
                }
            }
            Err(e) => {
                self.error = e;
                self.status.clear()
            }
        }
    }
    pub fn poll(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        if self.scan.as_ref().is_some_and(|s| s.is_finished()) {
            let scan = self.scan.take().unwrap().join().unwrap_or_else(|_| Scan {
                tools: None,
                version: String::new(),
                devices: Err("Device scan failed.".into()),
            });
            self.tools = scan.tools;
            self.checked = true;
            self.version = scan.version;
            self.scan_error.clear();
            self.devices = scan.devices.unwrap_or_else(|e| {
                self.scan_error = e;
                vec![]
            });
            if self.selected(&settings.phone).is_none()
                && self.mirror.is_none()
                && !self.busy()
                && let Some(d) = self.devices.iter().find(|d| d.ready())
            {
                settings.phone.serial = d.serial().into();
                settings.save();
            }
            self.next = Instant::now() + Duration::from_secs(3);
        }
        if let Some((serial, picker)) = &self.picker
            && let Some(choice) = picker.poll()
        {
            self.install = choice.map(|file| (serial.clone(), file));
            self.picker = None;
        }
        if self.job.as_ref().is_some_and(|j| j.worker.is_finished()) {
            let job = self.job.take().unwrap();
            self.result(job.worker.join().unwrap_or_else(|_| Err("The phone action failed.".into())), job.done);
        }
        if let Some(result) = self.mirror.as_mut().and_then(Mirror::poll) {
            self.mirror = None;
            let done = if matches!(result, Ok(Some(_))) { "Recording saved." } else { "Mirroring stopped." };
            self.result(result, done);
        }
        if self.scan.is_some() || self.job.is_some() || self.mirror.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
    pub fn show(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let before = settings.phone.clone();
        let p = &mut settings.phone;
        if !self.preview && self.scan.is_none() && self.job.is_none() && (self.tools.is_some() || !self.checked) {
            if self.next <= Instant::now() {
                self.refresh(false)
            } else {
                ui.ctx().request_repaint_after(self.next.saturating_duration_since(Instant::now()))
            }
        }
        ui.horizontal(|ui| {
            theme::title(ui, "Phone Link");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!self.preview && self.scan.is_none(), egui::Button::new("Refresh").min_size(vec2(92., 32.))).clicked() {
                    self.refresh(true)
                }
                if let Some(t) = &self.tools {
                    ui.label(theme::muted(format!("scrcpy {}", self.version))).on_hover_text(t.path().display().to_string());
                }
            });
        });
        ui.add_space(9.);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            self.connection(ui, p);
            ui.add_space(8.);
            if ui.available_width() >= 790. {
                ui.columns(2, |cols| {
                    self.options(&mut cols[0], p);
                    self.controls(&mut cols[1], p);
                    self.help(&mut cols[1]);
                });
            } else {
                self.options(ui, p);
                ui.add_space(8.);
                self.controls(ui, p);
                self.help(ui);
            }
        });
        if self.scan.is_some() || self.job.is_some() || self.mirror.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        if *p != before && !self.preview {
            settings.save()
        }
        self.confirm(ui, &settings.phone);
    }
    fn help(&self, ui: &mut Ui) {
        ui.add_space(8.);
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.collapsing("Set up your Android phone", |ui| {
                ui.label("1. In About phone, tap Build number seven times to enable Developer options.");
                ui.label("2. In Developer options, enable USB debugging. Connect a USB data cable and choose File transfer if prompted.");
                ui.label("3. Unlock your phone and approve debugging only for a PC you trust. The list refreshes every three seconds.");
                ui.label(theme::muted(
                    "Some phones require an additional USB debugging permission for input. Protected apps may display a black screen.",
                ));
            });
            ui.collapsing("scrcpy log", |ui| {
                let text = self.log.text();
                if text.is_empty() {
                    ui.label(theme::muted("Messages from the mirror window will appear here."));
                } else {
                    egui::ScrollArea::vertical().max_height(160.).stick_to_bottom(true).show(ui, |ui| {
                        ui.monospace(text);
                    });
                }
            });
        });
    }
    fn connection(&mut self, ui: &mut Ui, p: &mut Preferences) {
        let ready = self.selected(p).is_some();
        let running = self.mirror.is_some();
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                diagram(ui, ready, running);
                ui.add_space(9.);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    if !self.scan_error.is_empty() {
                        ui.colored_label(theme::pal().warn, &self.scan_error);
                    } else if self.tools.is_none() && self.scan.is_some() {
                        ui.label(theme::strong("Checking for scrcpy and ADB…"));
                    } else if self.tools.is_none() {
                        ui.label(theme::strong("Set up scrcpy for Windows"));
                        ui.label(theme::muted(
                            "Extract the complete Windows ZIP here, including adb.exe and the DLLs. Then press Refresh.",
                        ));
                        ui.horizontal_wrapped(|ui| {
                            ui.hyperlink_to("Get scrcpy", "https://github.com/Genymobile/scrcpy/releases");
                            if ui.button("Open scrcpy folder").clicked()
                                && let Err(e) = phone::open_folder(&self.dir.join("scrcpy"))
                            {
                                self.error = e
                            }
                        });
                    } else if self.devices.is_empty() {
                        ui.label(theme::strong("Connect your Android phone").size(18.));
                        ui.label(theme::muted("Use a USB data cable, enable USB debugging and approve this PC on your phone."));
                    } else {
                        for d in &self.devices {
                            ui.horizontal_wrapped(|ui| {
                                if d.ready() {
                                    ui.add_enabled_ui(!running && !self.busy(), |ui| {
                                        ui.radio_value(&mut p.serial, d.serial().into(), theme::strong(d.name()));
                                    });
                                    if d.serial() == p.serial {
                                        theme::tag(ui, if running { "Mirroring" } else { "Ready" }, theme::pal().ok);
                                    }
                                } else {
                                    ui.label(theme::strong(d.name()));
                                    ui.colored_label(theme::pal().warn, d.help());
                                }
                                ui.label(theme::muted(d.details()));
                            });
                        }
                    }
                    if running {
                        ui.label(theme::muted(if p.view_only {
                            "View only. Input is disabled."
                        } else {
                            "Use your mouse and keyboard in the scrcpy window. Drag files there to send them to the phone."
                        }));
                        if p.record {
                            ui.colored_label(theme::pal().warn, "Recording to MKV");
                        }
                    }
                });
            });
        });
    }

    fn options(&mut self, ui: &mut Ui, p: &mut Preferences) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::section(ui, "Mirror settings");
            ui.add_space(6.);
            ui.add_enabled_ui(self.mirror.is_none(), |ui| {
                ui.columns(3, |cols| {
                    pick(&mut cols[0], "Long edge", &mut p.size, &phone::SIZES, "px");
                    pick(&mut cols[1], "Video rate", &mut p.rate, &phone::RATES, "Mbit/s");
                    pick(&mut cols[2], "Frame rate", &mut p.fps, &phone::FPS, "fps");
                });
                ui.add_space(6.);
                ui.spacing_mut().interact_size.y = 24.;
                ui.checkbox(&mut p.audio, "Play phone audio on this PC (Android 11+)");
                ui.checkbox(&mut p.top, "Keep mirror on top");
                ui.checkbox(&mut p.fullscreen, "Start fullscreen");
                ui.checkbox(&mut p.view_only, "View only");
                ui.add_enabled_ui(!p.view_only, |ui| {
                    ui.checkbox(&mut p.awake, "Keep phone awake");
                    ui.checkbox(&mut p.screen_off, "Turn screen off while mirroring");
                    ui.checkbox(&mut p.touches, "Show touches");
                    ui.checkbox(&mut p.off_on_close, "Turn screen off when closing");
                });
                ui.checkbox(&mut p.record, "Record video to MKV");
            });
            ui.add_space(8.);
            let size = vec2(ui.available_width(), 36.);
            if let Some(m) = &self.mirror {
                if ui
                    .add_enabled(
                        !m.stopping(),
                        theme::danger_button(if m.stopping() { "Stopping…" } else { "Stop mirroring" }).min_size(size),
                    )
                    .clicked()
                {
                    m.stop()
                }
            } else {
                let enable = self.selected(p).is_some() && !self.busy() && !self.preview;
                let label = if p.record { "Start mirroring and record" } else { "Start mirroring" };
                if ui.add_enabled(enable, theme::primary_button(label).min_size(size)).clicked()
                    && let (Some(tools), Some(d)) = (self.tools.clone(), self.selected(p).cloned())
                {
                    self.log = Log::default();
                    self.status.clear();
                    self.error.clear();
                    self.mirror = Some(Mirror::start(tools, d, p.clone(), self.token(), self.log.clone()));
                }
            }
        });
    }
    fn controls(&mut self, ui: &mut Ui, p: &Preferences) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::section(ui, "Quick controls");
            ui.add_space(7.);
            let can = self.selected(p).is_some() && !self.busy() && !self.preview;
            let control = can && !(p.view_only && self.mirror.is_some());
            for pair in Key::ALL.chunks(2) {
                ui.columns(2, |cols| {
                    for (ui, &(key, label)) in cols.iter_mut().zip(pair) {
                        if ui.add_enabled(control, egui::Button::new(label).min_size(vec2(ui.available_width(), 32.))).clicked() {
                            self.act(p, Action::Key(key))
                        }
                    }
                });
            }
            ui.add_space(12.);
            theme::section(ui, "Screenshots and apps");
            ui.add_space(6.);
            ui.columns(2, |cols| {
                let width = cols[0].available_width();
                if cols[0].add_enabled(can, egui::Button::new("Take screenshot").min_size(vec2(width, 33.))).clicked() {
                    self.act(p, Action::Screenshot)
                }
                if cols[1].add_enabled(control, egui::Button::new("Install APK…").min_size(vec2(width, 33.))).clicked() {
                    self.picker = Some((
                        p.serial.clone(),
                        Pending::open(cols[1].ctx(), |d| {
                            d.set_title("Choose an Android app").add_filter("Android app", &["apk"]).pick_file()
                        }),
                    ));
                }
            });
            ui.add_space(7.);
            ui.label(theme::muted(r"Captures go to Downloads\ZanesUtilities."));
            if let Some(job) = &self.job {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(job.busy);
                });
            } else if !self.status.is_empty() {
                ui.colored_label(theme::pal().ok, &self.status);
            }
            if !self.error.is_empty() {
                ui.colored_label(theme::pal().warn, &self.error);
            }
            if let Some(path) = &self.saved {
                ui.horizontal_wrapped(|ui| {
                    ui.label(path.file_name().unwrap_or_default().to_string_lossy());
                    if ui.link("Show in folder").clicked()
                        && let Err(e) = phone::reveal(path)
                    {
                        self.error = e
                    }
                });
            }
        });
    }
    fn confirm(&mut self, ui: &Ui, p: &Preferences) {
        let Some((serial, file)) = self.install.clone() else { return };
        let mut yes = false;
        let modal =
            egui::Modal::new(egui::Id::unique("phone-install")).frame(theme::card().fill(theme::pal().window)).show(ui.ctx(), |ui| {
                ui.set_width(410.);
                theme::heading(ui, "Install this Android app?");
                ui.label(file.display().to_string());
                let target = self.selected(p).filter(|d| d.serial() == serial);
                if let Some(d) = target {
                    ui.label(format!("{}  ·  {}", d.name(), d.serial()));
                    ui.label(theme::muted("Only install an APK you trust. This can replace an existing version."));
                } else {
                    ui.colored_label(theme::pal().warn, "The selected phone disconnected. Cancel and reconnect it.");
                }
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        ui.close()
                    }
                    yes = ui.add_enabled(target.is_some(), theme::primary_button("Install")).clicked();
                });
            });
        if yes || modal.should_close() {
            self.install = None
        }
        if yes {
            self.act(p, Action::Install(file))
        }
    }
}

fn pick(ui: &mut Ui, label: &str, value: &mut u16, values: &[u16], unit: &str) {
    ui.label(theme::muted(label));
    let text = |n: u16| if n == 0 { "Native".to_owned() } else { format!("{n} {unit}") };
    egui::ComboBox::from_id_salt(label).width(ui.available_width()).selected_text(text(*value)).show_ui(ui, |ui| {
        for &n in values {
            ui.selectable_value(value, n, text(n));
        }
    });
}

fn diagram(ui: &mut Ui, ready: bool, running: bool) {
    let (rect, response) = ui.allocate_exact_size(vec2(124., 66.), egui::Sense::hover());
    let p = theme::pal();
    let a = if ready { p.ok } else { p.accent };
    let b = p.alt;
    let painter = ui.painter();
    theme::brackets(painter, rect, 7., Stroke::new(1., a.gamma_multiply(0.55)));
    let c = rect.center();
    let phone = Rect::from_center_size(c - vec2(38., 0.), vec2(24., 46.));
    let pc = Rect::from_center_size(c + vec2(27., -3.), vec2(50., 32.));
    for (r, color) in [(phone, a), (pc, b)] {
        painter.rect_filled(r, 4., color.gamma_multiply(0.09));
        painter.rect_stroke(r, 4., Stroke::new(1.7, color), egui::StrokeKind::Inside);
        let t = theme::fx::wave(ui, if response.hovered() { 0.85 } else { 2.5 });
        let y = r.top() + 6. + t * (r.height() - 12.);
        painter.hline(r.x_range().shrink(4.), y, Stroke::new(1., color.gamma_multiply(0.6)));
    }
    painter.circle_filled(phone.center_top() + vec2(0., 4.), 1.2, a);
    painter.line_segment([pc.center_bottom(), pc.center_bottom() + vec2(0., 6.)], Stroke::new(2., b));
    painter.hline(pc.x_range().shrink(14.), pc.bottom() + 6., Stroke::new(2., b));
    for i in 0..3 {
        let t = theme::fx::wave(ui, 1.4);
        painter.circle_filled(
            c + vec2(-19. + 7. * i as f32, 0.),
            if running { 2.6 } else { 1.8 },
            a.gamma_multiply(0.25 + 0.75 * (1. - (t - i as f32 * 0.5).abs())),
        );
    }
}
