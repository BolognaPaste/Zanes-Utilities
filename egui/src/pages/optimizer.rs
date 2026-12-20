//! Game optimizer. Hardware scans and changes run off the window thread.
mod controls;
use controls::Controls;
use zanes_utilities::optimizer::Optimizer;
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Tab {
    Overview,
    Games,
    Windows,
    Graphics,
    Tips,
}
use crate::theme;
use eframe::egui::{self, ScrollArea, Ui};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
};
use zanes_utilities::{
    optimizer::{
        Goal, Specs,
        rating::{self, Rating, SUMMARY, TIERS},
        specs,
    },
    settings::Settings,
};

type Report = Result<(Specs, Rating), String>;
pub struct OptimizerPage {
    fixture: Option<PathBuf>,
    pending: Option<Receiver<Report>>,
    report: Option<Report>,
    controls: Controls,
    tab: Tab,
}
impl OptimizerPage {
    pub fn open_tab(mut self, name: Option<&str>) -> Self {
        self.tab = match name {
            Some("games") => Tab::Games,
            Some("windows") => Tab::Windows,
            Some("gpu") => Tab::Graphics,
            Some("tips") => Tab::Tips,
            _ => Tab::Overview,
        };
        self
    }
    pub fn new(fixture: Option<PathBuf>, opt: Optimizer) -> Self {
        Self { fixture, pending: None, report: None, controls: Controls::new(opt), tab: Tab::Overview }
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.controls.busy()
    }
    fn start(&mut self, ctx: &egui::Context) {
        self.controls.refresh(ctx);
        let opt = self.controls.opt.clone();
        let fixture = self.fixture.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = match fixture {
                Some(path) => std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|s| specs::parse(&s)),
                None => opt.specs(),
            };
            let _ = tx.send(result.and_then(|s| {
                if s.gpus.is_empty() && s.cpu.name.is_empty() && s.ram.gb == 0. {
                    return Err("Windows returned no CPU, memory or graphics details. Try scanning again.".into());
                }
                let rating = rating::analyze(&s);
                Ok((s, rating))
            }));
            ctx.request_repaint();
        });
    }
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.controls.poll(ctx);
        if let Some(rx) = &self.pending {
            self.report = Some(match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("The scan stopped unexpectedly.".into()),
            });
            self.pending = None;
        }
    }
    pub fn show(&mut self, ui: &mut Ui, settings: &mut Settings) {
        if self.report.is_none() && !self.busy() {
            self.start(ui.ctx());
        }
        ui.horizontal_wrapped(|ui| {
            theme::title(ui, "Game optimizer");
            if self.busy() {
                ui.spinner();
                ui.label(if self.pending.is_some() { "Reading hardware…" } else { "Working…" });
            } else if ui.button("Scan again").clicked() {
                self.start(ui.ctx());
            }
            if self.fixture.is_some() {
                theme::tag(ui, "Sample hardware", theme::pal().warn);
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in [
                (Tab::Overview, "Recommendations"),
                (Tab::Games, "My games"),
                (Tab::Windows, "Windows tweaks"),
                (Tab::Graphics, "Graphics chip"),
                (Tab::Tips, "Other checks"),
            ] {
                ui.selectable_value(&mut self.tab, tab, label);
            }
        });
        self.controls.status(ui);
        if matches!(self.tab, Tab::Games | Tab::Windows | Tab::Graphics) {
            let report = self.report.as_ref().and_then(|r| r.as_ref().ok());
            let cfg = report.map(|(_, r)| r.recommend(settings.optimizer_goal).cfg);
            ScrollArea::vertical().id_salt(self.tab).auto_shrink([false, false]).show(ui, |ui| {
                self.controls.show(ui, self.tab, report.map(|(s, _)| s), cfg, settings.optimizer_goal, self.pending.is_some());
            });
            return;
        }
        ui.add_space(8.);
        let Some(result) = &self.report else { return };
        let (s, r) = match result {
            Ok(report) => report,
            Err(e) => {
                ui.colored_label(theme::pal().bad, e);
                return;
            }
        };
        ScrollArea::vertical().id_salt(self.tab).auto_shrink([false, false]).show(ui, |ui| {
            if self.tab == Tab::Overview {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        theme::heading(ui, TIERS[r.tier - 1]);
                        theme::tag(ui, &format!("{} / 5", r.tier), theme::pal().accent);
                        ui.label(SUMMARY[r.tier - 1]);
                    });
                    ui.horizontal_wrapped(|ui| {
                        for (label, t) in [("Graphics", r.graphics), ("Processor", r.processor), ("Memory", r.memory)] {
                            theme::tag(ui, &format!("{label}  ·  {}", TIERS[t - 1]), theme::pal().alt);
                        }
                    });
                    if let Some(weak) = r.weak {
                        ui.colored_label(theme::pal().warn, format!("Your {weak} limits the overall rating."));
                    }
                    ui.label(&r.cards[0].name);
                    ui.collapsing("Hardware details", |ui| {
                        ui.label(format!("{} · {} cores · {} threads · {} MHz", s.cpu.name, s.cpu.cores, s.cpu.threads, s.cpu.mhz));
                        ui.label(format!("{} GB RAM · {} MHz · {} memory modules", s.ram.gb, s.ram.mhz, s.ram.sticks));
                        for g in &r.cards {
                            ui.label(format!("{} · {} GB · driver {}", g.name, g.vram, g.drv));
                        }
                        for d in &s.disks {
                            ui.label(format!("{} · {} {} · {} GB", d.name, d.bus, d.kind, d.gb));
                        }
                        ui.label(&s.os);
                    });
                });
                ui.add_space(10.);
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    theme::heading(ui, "Recommended game settings");
                    let mut goal = settings.optimizer_goal;
                    ui.horizontal_wrapped(|ui| {
                        for g in Goal::ALL {
                            ui.selectable_value(&mut goal, g, g.label());
                        }
                    });
                    if goal != settings.optimizer_goal {
                        settings.optimizer_goal = goal;
                        settings.save();
                    }
                    let plan = r.recommend(goal);
                    ui.add_space(6.);
                    let screen = &r.screen;
                    if screen.h == 0. || screen.hz <= 0. {
                        ui.label(theme::muted("Missing display details use 1920×1080 or 60 Hz."));
                    } else {
                        ui.label(theme::muted(format!("Display  ·  {}×{} at {} Hz", screen.w, screen.h, screen.hz)));
                    }
                    let wide = ui.available_width() >= 700.;
                    let columns = if wide { 3 } else { 2 };
                    egui::Grid::new(("game-settings", columns))
                        .num_columns(columns)
                        .striped(true)
                        .spacing([20., 8.])
                        .max_col_width((ui.available_width() - 44.) / columns as f32)
                        .show(ui, |ui| {
                            for (key, value) in plan.rows {
                                let why = match key {
                                    "Overall preset" => "Start here, then adjust individual settings.",
                                    "Resolution" => &plan.explanation,
                                    "Texture quality" if r.shared => "The GPU shares system memory.",
                                    "Texture quality" => "Based on available video memory.",
                                    "Shadows" => "Lower this first if frame rates drop.",
                                    "Anti-aliasing" => "FXAA is faster. TAA smooths moving edges.",
                                    "Ray tracing" => "Can substantially reduce frame rates.",
                                    "Frame generation" => "Adds some input delay. Aim for 50–60 fps first.",
                                    "Frame limit" => "Use the in-game limiter when available.",
                                    "Motion blur, film grain, depth of field" => "Keeps the picture sharp in motion.",
                                    _ => "",
                                };
                                ui.label(key).on_hover_text(why);
                                ui.label(theme::strong(value));
                                if wide {
                                    ui.label(theme::muted(why));
                                }
                                ui.end_row();
                            }
                        });
                    ui.add_space(6.);
                    if !wide {
                        ui.label(theme::muted(plan.explanation));
                    }
                });
            } else {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    theme::heading(ui, "Tips for this PC");
                    let tips = tips(s, r);
                    if tips.is_empty() {
                        ui.label("Nothing else stands out.");
                    }
                    for tip in tips {
                        ui.label(format!("•  {tip}"));
                    }
                });
            }
        });
    }
}

fn tips(s: &Specs, r: &Rating) -> Vec<String> {
    let mut tips = Vec::new();
    if s.disks.iter().any(|d| d.kind.eq_ignore_ascii_case("HDD")) {
        tips.push(
            if s.disks.iter().any(|d| d.kind.eq_ignore_ascii_case("SSD") || d.bus.eq_ignore_ascii_case("NVMe")) {
                "Install demanding games on your SSD for faster loading."
            } else {
                "An SSD can reduce loading times and texture streaming delays."
            }
            .into(),
        );
    }
    if s.ram.gb > 0. && s.ram.gb < 16. {
        tips.push(format!("With {} GB of memory, close browsers and unused launchers before playing.", s.ram.gb));
    }
    if s.ram.sticks == 1. && s.ram.gb >= 4. {
        tips.push("A second matching memory stick can improve performance, especially on integrated graphics.".into());
    }
    if s.ram.mhz > 0. && ((s.ram.kind == 26. && s.ram.mhz <= 2666.) || (s.ram.kind == 34. && s.ram.mhz <= 4800.)) {
        tips.push(format!("Memory is running at {} MHz. Check the rated speed of your kit.", s.ram.mhz));
    }
    if r.screen.hz > 0. && r.screen.hz <= 60. {
        tips.push("Check Advanced display in Windows for a higher refresh rate.".into());
    }
    if s.laptop {
        tips.push("Plug in the charger while gaming for more consistent performance.".into());
        if s.gpus.len() > 1 {
            tips.push(format!("Check that Windows uses {} for your games.", r.cards[0].name));
        }
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(&r.cards[0].date, "%Y-%m-%d")
        && (chrono::Utc::now().date_naive() - date).num_days() > 180
    {
        tips.push(format!("Your graphics driver is from {date}. Check for game fixes in newer drivers."));
    }
    if s.hags != 0. && r.ray_tracing {
        tips.push(format!(
            "Hardware-accelerated GPU scheduling is {}. Performance varies by game.",
            if s.hags == 2. { "on" } else { "off" }
        ));
    }
    tips
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn changing_goal_updates_recommendations_and_survives_restart() {
        let path = std::env::temp_dir().join(format!("zu-opt-goal-{}.json", std::process::id()));
        let mut settings = Settings::load(&path);
        settings.optimizer_goal = Goal::Balanced;
        let mut page = OptimizerPage::new(
            None,
            Optimizer::new(
                std::env::temp_dir(),
                zanes_utilities::protect::Protection::none(),
                std::sync::Arc::new(zanes_utilities::optimizer::fake::FakeSystem::default()),
            ),
        );
        let s = specs::parse(include_str!("../../tests/fixtures/optimizer-pc.json")).unwrap();
        let rating = rating::analyze(&s);
        page.report = Some(Ok((s, rating)));
        let mut h = Harness::builder()
            .with_size([1100., 1400.])
            .with_accessibility_check(false)
            .with_context_setup(theme::install)
            .build_ui_state(|ui, (page, settings): &mut (OptimizerPage, Settings)| page.show(ui, settings), (page, settings));
        h.run_steps(3);
        h.get_by_label("75 fps");
        h.get_by_label("Smoothest play").click();
        h.run_steps(3);
        h.get_by_label("100 fps");
        assert_eq!(Settings::load(&path).optimizer_goal, Goal::Fps);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn controls_apply_and_undo_on_an_isolated_pc() {
        use std::{
            fs,
            sync::Arc,
            time::{Duration, Instant},
        };
        use zanes_utilities::{
            optimizer::{System, fake::FakeSystem},
            protect::Protection,
        };
        let dir = std::env::temp_dir().join(format!("zu-optimizer-buttons-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let sys = Arc::new(FakeSystem {
            local: Some(dir.clone()),
            specs: specs::parse(include_str!("../../tests/fixtures/optimizer-pc.json")).unwrap(),
            ..Default::default()
        });
        let original = "381b4222-f694-41f0-9685-ff5bb260df2e";
        sys.set_active_scheme(original);
        let opt = Optimizer::new(&dir, Protection::none(), sys.clone());
        let exe = dir.join("Game.exe");
        let ini = dir.join(r"Game\Saved\Config\Windows\GameUserSettings.ini");
        fs::create_dir_all(ini.parent().unwrap()).unwrap();
        fs::write(&exe, b"").unwrap();
        fs::write(&ini, b"[Original]").unwrap();
        opt.add_games(&[exe.to_string_lossy().into_owned()]).unwrap();
        let page = OptimizerPage::new(None, opt.clone());
        let settings = Settings::load(dir.join("settings.json"));
        let mut h =
            Harness::builder().with_size([1050., 800.]).with_accessibility_check(false).with_context_setup(theme::install).build_ui_state(
                |ui, (page, settings): &mut (OptimizerPage, Settings)| {
                    page.poll(ui.ctx());
                    page.show(ui, settings);
                },
                (page, settings),
            );
        macro_rules! settle {
            () => {{
                let deadline = Instant::now() + Duration::from_secs(10);
                h.run_steps(3);
                while h.state().0.busy() {
                    assert!(Instant::now() < deadline, "optimizer task did not finish");
                    std::thread::sleep(Duration::from_millis(5));
                    h.run_steps(2);
                }
                h.run_steps(2);
            }};
        }
        macro_rules! click {
            ($name:literal) => {{
                h.get_by_label($name).click();
                settle!();
            }};
        }
        settle!();
        click!("My games");
        click!("Apply recommended settings");
        assert!(fs::read_to_string(&ini).unwrap().contains("FrameRateLimit=75.000000"));
        click!("Undo game settings");
        assert_eq!(fs::read_to_string(&ini).unwrap(), "[Original]");
        click!("Graphics chip");
        click!("Remove");
        assert!(opt.state().unwrap().gpu.is_empty());
        click!("Windows tweaks");
        click!("Apply selected");
        assert_eq!(opt.state().unwrap().enabled, [true; 3]);
        click!("Undo my changes");
        assert_eq!(sys.active_scheme().guid, original);
        assert!(sys.registry.lock().unwrap().is_empty());
        click!("Other checks");
        h.get_by_label("Tips for this PC");
        fs::remove_dir_all(dir).unwrap();
    }
}
