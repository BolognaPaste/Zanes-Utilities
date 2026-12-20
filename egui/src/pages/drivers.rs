//! Driver updater. Worker threads own all WMI, Windows Update and network calls.
use crate::theme;
use eframe::egui::{self, Rect, Stroke, Ui, vec2};
use std::{
    collections::HashSet,
    sync::mpsc::{self, Receiver},
    time::Duration,
};
use zanes_utilities::{
    drivers::{
        self, Driver, Progress, Summary,
        vendor::{self, Finding, Installer, Status},
    },
    settings::Settings,
    shred::size_text,
};
#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Tab {
    #[default]
    Updates,
    Installed,
    Vendors,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Install,
    Automatic,
    Launch,
}
enum ResultData {
    Updates(Vec<Driver>),
    Installed(Vec<Driver>),
    Manufacturers(Vec<Finding>),
    Progress(Progress),
    Saved(Installer),
    Launched,
    Finished,
    Error(String),
}
type Notify = dyn Fn(ResultData);
#[derive(Default)]
pub struct Drivers {
    tab: Tab,
    preview: bool,
    startup_done: bool,
    auto: bool,
    initial_scan: bool,
    initial_vendor: bool,
    worker: Option<Receiver<ResultData>>,
    status: String,
    error: String,
    offers: Option<Vec<Driver>>,
    selected: HashSet<String>,
    log: Vec<Progress>,
    confirm: Option<Confirm>,
    installed: Option<Vec<Driver>>,
    query: String,
    older: bool,
    tried: bool,
    vendors: Option<Vec<Finding>>,
    installer: Option<Installer>,
}
impl Drivers {
    pub fn new(tab: Option<&str>, preview: bool) -> Self {
        let mut page = Self {
            preview,
            tab: match tab {
                Some("installed") => Tab::Installed,
                Some("vendors" | "check-vendors") => Tab::Vendors,
                _ => Tab::Updates,
            },
            initial_scan: tab == Some("scan"),
            initial_vendor: tab == Some("check-vendors"),
            ..Default::default()
        };
        if preview && tab == Some("demo") {
            page.offers = Some(
                [
                    ("Intel Corporation", "Network", "Intel Wi-Fi 6 AX201", "23.100.0.4", 18.2),
                    ("Realtek", "Audio", "Realtek High Definition Audio", "6.0.9712.1", 42.7),
                    ("Intel Corporation", "Bluetooth", "Intel Wireless Bluetooth", "23.90.0.8", 9.6),
                ]
                .into_iter()
                .map(|(m, c, n, v, mb)| Driver {
                    id: n.into(),
                    name: n.into(),
                    maker: m.into(),
                    class: c.into(),
                    version: v.into(),
                    mb,
                    ..Default::default()
                })
                .collect(),
            );
            page.selected.insert("Intel Wi-Fi 6 AX201".into());
        }
        page
    }
    pub fn busy(&self) -> bool {
        self.worker.is_some()
    }
    pub fn lock(&mut self) {
        self.confirm = None;
        self.auto = false;
    }
    fn work(&mut self, ctx: &egui::Context, label: &str, job: impl FnOnce(Box<Notify>) -> Result<ResultData, String> + Send + 'static) {
        if self.busy() {
            return;
        }
        self.status = label.into();
        self.error.clear();
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let repaint = ctx.clone();
            let send = tx.clone();
            let result = job(Box::new(move |event| {
                let _ = send.send(event);
                repaint.request_repaint();
            }));
            let _ = tx.send(result.unwrap_or_else(ResultData::Error));
            ctx.request_repaint();
        });
    }
    fn scan(&mut self, ctx: &egui::Context, auto: bool) {
        self.startup_done = true;
        self.auto = auto && !self.preview;
        self.selected.clear();
        self.offers = None;
        self.work(ctx, "Checking Windows Update. This can take a few minutes…", |_| drivers::scan().map(ResultData::Updates))
    }
    fn install(&mut self, ctx: &egui::Context, restore: bool) {
        if self.preview || self.busy() || self.selected.is_empty() {
            return;
        }
        let ids: Vec<_> = self.selected.iter().cloned().collect();
        self.log.clear();
        self.work(ctx, "Waiting for administrator approval…", move |send| {
            drivers::install(&ids, restore, |event| send(ResultData::Progress(event)))?;
            Ok(ResultData::Finished)
        })
    }
    fn list(&mut self, ctx: &egui::Context) {
        self.tried = true;
        self.work(ctx, "Reading signed drivers on this PC…", |_| Ok(ResultData::Installed(drivers::inventory()?.devices)))
    }
    fn vendors(&mut self, ctx: &egui::Context) {
        self.vendors = None;
        self.installer = None;
        self.work(ctx, "Identifying devices on this PC…", |send| {
            Ok(ResultData::Manufacturers(vendor::compare(&drivers::inventory()?, |msg| send(ResultData::Progress(Progress::Status(msg))))))
        })
    }
    pub fn poll(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        if self.busy() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        while let Some(rx) = &self.worker {
            let event = match rx.try_recv() {
                Ok(e) => e,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => ResultData::Error("The driver worker stopped unexpectedly.".into()),
            };
            if let ResultData::Progress(p) = event {
                if let Progress::Status(s) = p {
                    self.status = s
                } else {
                    self.log.push(p)
                }
                continue;
            }
            self.worker = None;
            self.status.clear();
            let automatic = std::mem::take(&mut self.auto);
            match event {
                ResultData::Updates(rows) => {
                    if !self.preview {
                        settings.drivers.last = Some(Summary::new(&rows));
                        settings.save();
                    }
                    self.offers = Some(rows);
                    if automatic && settings.drivers.automatic && settings.drivers.startup {
                        self.selected = self.offers.iter().flatten().map(|d| d.id.clone()).collect();
                        self.install(ctx, settings.drivers.restore)
                    }
                }
                ResultData::Installed(rows) => {
                    if self.preview {
                        use std::io::Write;
                        let _ = writeln!(std::io::stdout(), "installed drivers={}", rows.len());
                    }
                    self.installed = Some(rows);
                }
                ResultData::Manufacturers(rows) => self.vendors = Some(rows),
                ResultData::Saved(file) => self.installer = Some(file),
                ResultData::Launched => {
                    self.installer = None;
                    self.status = "Installer started.".into();
                }
                ResultData::Finished => {
                    self.installed = None;
                    self.tried = false;
                    self.scan(ctx, false);
                }
                ResultData::Error(e) => self.error = e,
                ResultData::Progress(_) => unreachable!(),
            }
        }
        if !self.busy() && !self.startup_done && !self.preview {
            if !settings.drivers.startup {
                self.startup_done = true
            } else if ctx.input(|i| i.time) >= 4. {
                self.scan(ctx, settings.drivers.automatic)
            } else {
                ctx.request_repaint_after(Duration::from_millis(500))
            }
        }
    }
    pub fn show(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let ctx = ui.ctx().clone();
        ui.horizontal_wrapped(|ui| {
            theme::title(ui, "Driver updater");
            if let Some(s) = &settings.drivers.last {
                ui.label(theme::muted(format!("Last scan   {}", s.label())));
            }
        });
        ui.add_space(7.);
        ui.horizontal_wrapped(|ui| {
            for (tab, title) in [(Tab::Updates, "Windows Update"), (Tab::Installed, "Installed drivers"), (Tab::Vendors, "Manufacturers")] {
                if ui.add(egui::Button::new(title).selected(self.tab == tab).min_size(vec2(144., 32.))).clicked() {
                    self.tab = tab
                }
            }
        });
        ui.add_space(7.);
        if self.busy() || !self.status.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if self.busy() {
                    ui.spinner();
                }
                ui.label(&self.status);
            });
        }
        if !self.error.is_empty() {
            ui.colored_label(theme::pal().warn, &self.error);
        }
        if !self.busy() {
            if std::mem::take(&mut self.initial_scan) {
                self.scan(&ctx, false)
            } else if std::mem::take(&mut self.initial_vendor) {
                self.vendors(&ctx)
            } else if self.tab == Tab::Installed && !self.tried {
                self.list(&ctx)
            }
        }
        match self.tab {
            Tab::Updates => self.updates(ui, settings),
            Tab::Installed => self.inventory(ui),
            Tab::Vendors => self.manufacturers(ui),
        }
        if let Some(action) = self.confirm {
            let modal=egui::Modal::new(egui::Id::unique("driver-confirm")).frame(theme::card().fill(theme::pal().window)).show(&ctx,|ui|{
 ui.set_width(435.);
 let (title,button)=match action{
 Confirm::Install=>("Install selected drivers?","Install"),
 Confirm::Automatic=>("Install updates at startup?","Enable"),
 Confirm::Launch=>("Start the NVIDIA installer?","Run installer"),
 };
 theme::heading(ui,title);
 if action==Confirm::Launch{
 ui.label("Windows will check the NVIDIA signature again before opening the installer.");
 }else{
 if action==Confirm::Install{
 egui::ScrollArea::vertical().max_height(155.).show(ui,|ui|{
 for d in self.offers.iter().flatten().filter(|d|self.selected.contains(&d.id)){ui.label(&d.name);}
 });
 }else{ui.label("Every startup scan will request installation of all driver updates Windows offers. Manual scans still let you choose.");}
 ui.label("Installation requires administrator rights and accepts the driver license terms. Save your work first. Your display may flicker and a restart may be needed.");
 if settings.drivers.restore{ui.label(theme::muted("Windows will be asked for a restore point. Installation continues if Windows cannot create one."));}
 }
 ui.add_space(8.);
 ui.horizontal(|ui|{
 if ui.button("Cancel").clicked(){self.confirm=None}
 if ui.add(theme::primary_button(button)).clicked(){
 self.confirm=None;
 match action{
 Confirm::Install=>self.install(&ctx,settings.drivers.restore),
 Confirm::Automatic=>{settings.drivers.automatic=true;settings.save();}
 Confirm::Launch=>if let Some(file)=self.installer.clone(){self.work(&ctx,"Checking NVIDIA signature…",move|_|{file.launch()?;Ok(ResultData::Launched)})}
 }
 }
 });
 });
            if modal.should_close() {
                self.confirm = None
            }
        }
    }
    fn updates(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical().id_salt("driver-updates").auto_shrink(false).show(ui, |ui| {
            ui.set_width(ui.available_width() - 10.);
            let busy = self.busy();
            let count = self.offers.as_ref().map(Vec::len);
            let headline = match count {
                None => "Check this PC".into(),
                Some(0) => "No driver updates offered".into(),
                Some(1) => "1 driver update available".into(),
                Some(n) => format!("{n} driver updates available"),
            };
            let shown = theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    chip(ui, busy);
                    ui.vertical(|ui| {
                        theme::heading(ui, &headline);
                        ui.label(theme::muted("Find drivers for your hardware through Windows Update."));
                        ui.add_space(5.);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(!busy, theme::primary_button(if count.is_some() { "Scan again" } else { "Scan for updates" }))
                                .clicked()
                            {
                                self.log.clear();
                                self.scan(&ctx, false)
                            }
                            if count.unwrap_or(0) > 0
                                && ui
                                    .add_enabled(
                                        !busy && !self.preview && !self.selected.is_empty() && self.selected.len() <= 150,
                                        egui::Button::new(format!("Install selected ({})", self.selected.len())),
                                    )
                                    .clicked()
                            {
                                self.confirm = Some(Confirm::Install)
                            }
                        });
                    });
                });
            });
            theme::accent_bar(ui, shown.response.rect, theme::pal().accent);
            if !self.log.is_empty() {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    theme::section(ui, "Installation results");
                    for event in &self.log {
                        match event {
                            Progress::Item { title, code, reboot } => {
                                let label = match code {
                                    2 => "Installed",
                                    3 => "Installed with errors",
                                    _ => "Failed",
                                };
                                ui.label(format!("{label}  ·  {title}{}", if *reboot { "  ·  Restart needed" } else { "" }));
                            }
                            Progress::Warning(msg) => {
                                ui.colored_label(theme::pal().warn, msg);
                            }
                            Progress::Done { message, reboot } => {
                                ui.label(theme::strong(message));
                                if *reboot {
                                    ui.colored_label(theme::pal().warn, "Restart your PC to finish.");
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
            if let Some(rows) = &self.offers
                && !rows.is_empty()
            {
                ui.add_space(4.);
                ui.horizontal(|ui| {
                    theme::section(ui, "Available updates");
                    if ui.add_enabled(!busy, egui::Button::new("Select all")).clicked() {
                        self.selected = rows.iter().map(|d| d.id.clone()).collect();
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Clear")).clicked() {
                        self.selected.clear();
                    }
                    if self.selected.len() > 150 {
                        ui.colored_label(theme::pal().warn, "Select up to 150 updates.");
                    }
                });
                for d in rows {
                    theme::inset().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let mut selected = self.selected.contains(&d.id);
                        if ui.add_enabled(!busy, egui::Checkbox::new(&mut selected, theme::strong(&d.name))).changed() {
                            if selected {
                                self.selected.insert(d.id.clone());
                            } else {
                                self.selected.remove(&d.id);
                            }
                        }
                        let mut bits: Vec<_> =
                            [&d.maker, &d.class, &d.version, &d.date].into_iter().filter(|v| !v.is_empty()).cloned().collect();
                        if d.mb > 0. {
                            bits.push(format!("{:.1} MB", d.mb))
                        }
                        ui.label(theme::muted(format!("      {}", bits.join("   ·   "))).size(13.));
                    });
                }
            }
            ui.add_space(7.);
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::section(ui, "Update options");
                let p = &mut settings.drivers;
                let before = p.clone();
                ui.checkbox(&mut p.restore, "Request a system restore point before installation");
                ui.checkbox(&mut p.startup, "Check for driver updates when the app opens");
                if !p.startup {
                    p.automatic = false
                }
                let mut auto = p.automatic;
                if ui
                    .add_enabled(
                        p.startup && !self.preview,
                        egui::Checkbox::new(&mut auto, "Automatically install updates found at startup"),
                    )
                    .changed()
                {
                    if auto { self.confirm = Some(Confirm::Automatic) } else { p.automatic = false }
                }
                if *p != before && !self.preview {
                    settings.save()
                }
                ui.label(theme::muted("Automatic installation requires Windows administrator approval.").size(12.5));
            });
        });
    }

    fn inventory(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Device, maker, class or version").desired_width(265.));
                ui.checkbox(&mut self.older, "Older than 3 years");
                if ui.add_enabled(!self.busy(), egui::Button::new("Refresh")).clicked() {
                    self.list(&ctx)
                }
            });
            ui.label(theme::muted("An older date alone does not mean a driver needs updating.").size(12.5));
        });
        let Some(rows) = &self.installed else { return };
        let q = self.query.trim().to_lowercase();
        let today = chrono::Local::now().date_naive();
        let shown: Vec<_> = rows.iter().filter(|d| d.matches(&q, self.older, today)).collect();
        ui.label(theme::muted(format!("{} of {} installed drivers", shown.len(), rows.len())));
        let w = ui.available_width() - 16.;
        let row = |ui: &mut Ui, cells: [&str; 5], header: bool| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                for (i, cell) in cells.iter().enumerate() {
                    let text = if header {
                        theme::strong(*cell).color(theme::pal().accent)
                    } else if i == 0 {
                        theme::strong(*cell)
                    } else {
                        theme::muted(*cell)
                    };
                    let width = w * [0.30, 0.19, 0.17, 0.19, 0.15][i];
                    ui.allocate_ui_with_layout(vec2(width, 28.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_width(width);
                        ui.add_space(7.);
                        ui.add(egui::Label::new(text.size(13.)).truncate()).on_hover_text(*cell);
                    });
                }
            });
        };
        row(ui, ["Device", "Maker", "Class", "Version", "Date"], true);
        ui.spacing_mut().item_spacing.y = 3.;
        egui::ScrollArea::vertical().id_salt(("installed", &q, self.older)).show_rows(ui, 28., shown.len(), |ui, range| {
            for i in range {
                let d = shown[i];
                let r = Rect::from_min_size(ui.next_widget_position(), vec2(w, 28.));
                ui.painter().rect_filled(r, 3, if i % 2 == 0 { theme::pal().glass_hi } else { theme::pal().glass });
                row(ui, [&d.name, &d.maker, &d.class, &d.version, &d.date], false);
            }
        });
    }
    fn manufacturers(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut download = None;
        let busy = self.busy();
        egui::ScrollArea::vertical().id_salt("driver-vendors").auto_shrink(false).show(ui, |ui| {
            ui.set_width(ui.available_width() - 10.);
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                theme::heading(ui, "Manufacturer releases");
                ui.label(theme::muted("Check vendor versions or visit your PC maker for model-specific drivers."));
                ui.add_space(5.);
                if ui.add_enabled(!busy, theme::primary_button("Check manufacturers")).clicked() {
                    self.vendors(&ctx)
                }
            });
            if let Some(installer) = &self.installer {
                theme::card().show(ui, |ui| {
                    theme::tag(ui, "Verified • NVIDIA Corporation", theme::pal().ok);
                    ui.label(installer.path().display().to_string());
                    if ui.add_enabled(!busy && !self.preview, egui::Button::new("Run installer")).clicked() {
                        self.confirm = Some(Confirm::Launch)
                    }
                });
            }
            let Some(rows) = &self.vendors else { return };
            let newer = rows.iter().filter(|f| f.status == Status::Newer).count();
            let manual = rows.iter().filter(|f| matches!(f.status, Status::Unknown | Status::Manual)).count();
            ui.label(theme::muted(format!("{newer} newer version{}   ·   {manual} to check manually", if newer == 1 { "" } else { "s" })));
            let mut last = "";
            for f in rows {
                if last != f.category {
                    last = f.category;
                    ui.add_space(5.);
                    theme::section(ui, last);
                }
                theme::inset().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let p = theme::pal();
                    let (label, tint) = match f.status {
                        Status::Newer => ("Newer version", p.accent),
                        Status::Current => ("Up to date", p.ok),
                        Status::Manual => ("Check manually", p.muted),
                        Status::Unknown => ("Could not compare", p.warn),
                    };
                    ui.horizontal_wrapped(|ui| {
                        theme::tag(ui, label, tint);
                        ui.label(theme::strong(&f.name));
                    });
                    let parts: Vec<_> = [("Installed", &f.installed), ("Latest", &f.latest), ("Released", &f.released)]
                        .into_iter()
                        .filter(|(_, s)| !s.is_empty())
                        .map(|(k, v)| format!("{k}  {v}"))
                        .collect();
                    if !parts.is_empty() {
                        ui.label(theme::muted(parts.join("   ·   ")));
                    }
                    if !f.note.is_empty() {
                        ui.label(theme::muted(&f.note).size(13.));
                    }
                    ui.horizontal_wrapped(|ui| {
                        if let Some(url) = &f.download
                            && ui
                                .add_enabled(!busy && !self.preview, egui::Button::new(format!("Download {}  {}", f.latest, f.size)))
                                .clicked()
                        {
                            download = Some(url.clone());
                        }
                        if !f.page.is_empty() {
                            ui.hyperlink_to("Open support page", &f.page);
                        }
                    });
                });
            }
        });
        if let Some(url) = download {
            self.installer = None;
            self.work(&ctx, "Starting NVIDIA download…", move |send| {
                vendor::download(&url, |got, total| {
                    let text = if got == 0 {
                        "Verifying NVIDIA signature…".into()
                    } else if total == 0 {
                        format!("Downloaded {}", size_text(got))
                    } else {
                        format!("Downloading {} of {}   ·   {}%", size_text(got), size_text(total), got * 100 / total)
                    };
                    send(ResultData::Progress(Progress::Status(text)))
                })
                .map(ResultData::Saved)
            })
        }
    }
}
fn chip(ui: &mut Ui, busy: bool) {
    let p = theme::pal();
    let (r, _) = ui.allocate_exact_size(vec2(104., 92.), egui::Sense::hover());
    let pen = ui.painter();
    let c = r.center();
    let t = if theme::fx::live() { theme::fx::now(ui.ctx()) as f32 } else { 0. };
    for k in 0..4 {
        let axis = egui::Vec2::angled(k as f32 * std::f32::consts::FRAC_PI_2);
        for i in -2..=2 {
            let a = c + axis * 26. + axis.rot90() * i as f32 * 9.;
            let b = a + axis * (8. + if i % 2 == 0 { 5. } else { 0. });
            let col = theme::fx::mix(p.alt, p.accent, (0.5 + 0.5 * (i as f32 + t * 2.).sin()).clamp(0., 1.));
            pen.line_segment([a, b], Stroke::new(1.4, col.gamma_multiply(0.7)));
            pen.circle_filled(b, 2., col);
        }
    }
    let square = Rect::from_center_size(c, vec2(52., 52.));
    pen.rect(square, 9, p.inset, Stroke::new(1.6, p.accent), egui::StrokeKind::Inside);
    let color = if busy { p.alt } else { p.accent };
    for offset in [-1., 1.] {
        for y in [-1., 1.] {
            pen.rect_filled(Rect::from_center_size(c + vec2(offset, y) * 7., vec2(12., 12.)), 1, color);
        }
    }
    if busy {
        let y = c.y + 23. * (t * 3.).sin();
        pen.line_segment([egui::pos2(c.x - 24., y), egui::pos2(c.x + 24., y)], Stroke::new(2., p.accent));
    }
}
