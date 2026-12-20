//! One worker at a time. Refresh the displayed state after partial failures as well as successes.
use super::*;
use crate::pages::dialog::Pending;
use egui::Button;
use zanes_utilities::optimizer::{GameCfg, Optimizer, games::Games, tweaks::State};

enum Action {
    Refresh,
    Add(Vec<String>),
    Remove(String),
    Apply(GameCfg, bool),
    Restore,
    Tweaks([bool; 3]),
    Undo,
    Prefer(Vec<String>),
    Forget(String),
}
impl Action {
    fn execute(self, opt: &Optimizer) -> Result<String, String> {
        let message = match self {
            Self::Refresh => "",
            Self::Add(paths) => {
                opt.add_games(&paths)?;
                "Games added."
            }
            Self::Remove(p) => {
                opt.remove_game(&p)?;
                "Game removed. Existing backups are kept until undo."
            }
            Self::Apply(cfg, gpu) => return opt.apply_games(cfg, gpu),
            Self::Restore => {
                opt.undo_games()?;
                "Original game settings restored."
            }
            Self::Tweaks(selected) => {
                opt.apply_tweaks(selected)?;
                "Windows tweaks applied."
            }
            Self::Undo => {
                opt.undo_tweaks()?;
                "Original Windows settings restored."
            }
            Self::Prefer(paths) => {
                opt.set_gpu(&paths)?;
                "High performance GPU selected."
            }
            Self::Forget(p) => {
                opt.remove_gpu(&p)?;
                "Graphics preference removed."
            }
        };
        Ok(message.into())
    }
}
struct Update {
    state: Result<State, String>,
    games: Result<Games, String>,
    message: Result<String, String>,
}
pub(super) struct Controls {
    pub opt: Optimizer,
    worker: Option<Receiver<Update>>,
    picker: Option<(bool, Pending<Vec<PathBuf>>)>,
    state: State,
    games: Games,
    selected: [bool; 3],
    prefer: bool,
    message: Result<String, String>,
}
impl Controls {
    pub fn new(opt: Optimizer) -> Self {
        Self {
            opt,
            worker: None,
            picker: None,
            state: State::default(),
            games: Games::default(),
            selected: [true; 3],
            prefer: true,
            message: Ok(String::new()),
        }
    }
    pub fn busy(&self) -> bool {
        self.worker.is_some() || self.picker.is_some()
    }
    pub fn refresh(&mut self, ctx: &egui::Context) {
        self.run(ctx, Action::Refresh);
    }
    fn run(&mut self, ctx: &egui::Context, action: Action) {
        if self.busy() {
            return;
        }
        self.message = Ok(String::new());
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        let opt = self.opt.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let message = action.execute(&opt);
            let _ = tx.send(Update { state: opt.state(), games: opt.games(), message });
            ctx.request_repaint();
        });
    }
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some((gpu, pending)) = &self.picker
            && let Some(paths) = pending.poll()
        {
            let gpu = *gpu;
            self.picker = None;
            if let Some(paths) = paths {
                let paths = paths.into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
                self.run(ctx, if gpu { Action::Prefer(paths) } else { Action::Add(paths) });
            }
        }
        if let Some(rx) = &self.worker {
            match rx.try_recv() {
                Ok(update) => {
                    self.message = update.message;
                    match update.state {
                        Ok(state) => self.state = state,
                        Err(e) => self.message = Err(e),
                    }
                    match update.games {
                        Ok(games) => self.games = games,
                        Err(e) => self.message = Err(e),
                    }
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.message = Err("The optimizer task stopped unexpectedly.".into()),
            }
            self.worker = None;
        }
    }
    fn pick(&mut self, ui: &Ui, gpu: bool) {
        self.picker = Some((gpu, Pending::open(ui.ctx(), |dialog| dialog.add_filter("Game executables", &["exe"]).pick_files())));
    }
    pub fn status(&self, ui: &mut Ui) {
        match &self.message {
            Ok(text) if !text.is_empty() => {
                ui.colored_label(theme::pal().ok, text);
            }
            Err(e) => {
                ui.colored_label(theme::pal().bad, e);
            }
            _ => {}
        }
    }
    pub fn show(&mut self, ui: &mut Ui, tab: Tab, s: Option<&Specs>, cfg: Option<GameCfg>, goal: Goal, scanning: bool) {
        let enabled = !self.busy() && !scanning && self.opt.can_change();
        if !self.opt.can_change() {
            ui.label(theme::muted("Read-only preview. Changes are disabled."));
        }
        let mut action = None;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add_enabled_ui(enabled, |ui| match tab {
                Tab::Games => self.games_tab(ui, s, cfg, goal, &mut action),
                Tab::Windows => self.windows_tab(ui, s, &mut action),
                Tab::Graphics => self.graphics_tab(ui, s, &mut action),
                _ => {}
            });
        });
        if let Some(action) = action {
            self.run(ui.ctx(), action);
        }
    }
    fn games_tab(&mut self, ui: &mut Ui, s: Option<&Specs>, cfg: Option<GameCfg>, goal: Goal, action: &mut Option<Action>) {
        theme::heading(ui, "Apply to my games");
        ui.label("Launch each Unreal Engine game once, then close it before applying.");
        ui.label("Undo restores the original settings files for all games, including removed games.");
        ui.label(theme::muted(format!("Current goal  ·  {}    /    Change it under Recommendations.", goal.label())));
        let multi = s.is_some_and(|s| s.gpus.len() > 1);
        if multi {
            ui.checkbox(&mut self.prefer, "Also set the high-performance GPU for all listed games");
            ui.label(theme::muted("Manage this separately under Graphics chip. Undo game settings only restores files."));
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Add games…").clicked() {
                self.pick(ui, false);
            }
            if ui.add_enabled(!self.games.games.is_empty() && cfg.is_some(), theme::primary_button("Apply recommended settings")).clicked()
                && let Some(cfg) = cfg
            {
                *action = Some(Action::Apply(cfg, multi && self.prefer));
            }
            if ui.add_enabled(self.games.has_backup, Button::new("Undo game settings")).clicked() {
                *action = Some(Action::Restore);
            }
        });
        if self.games.games.is_empty() {
            ui.label(theme::muted("No games added yet."));
        }
        for g in &self.games.games {
            ui.separator();
            let name = g.path.rsplit(['\\', '/']).next().unwrap_or_default();
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::strong(name));
                ui.label(if !g.exists {
                    "File not found"
                } else if g.applied {
                    "Original backed up"
                } else if g.files > 0 {
                    "Ready to apply"
                } else {
                    "No supported settings file found"
                });
                if ui.button("Remove").clicked() {
                    *action = Some(Action::Remove(g.path.clone()));
                }
            });
            ui.label(theme::muted(&g.path));
        }
    }
    fn windows_tab(&mut self, ui: &mut Ui, s: Option<&Specs>, action: &mut Option<Action>) {
        theme::heading(ui, "Windows tweaks");
        if !self.state.plan.is_empty() {
            ui.label(theme::muted(format!("Active power plan  ·  {}", self.state.plan)));
        }
        let power = if s.is_some_and(|s| s.laptop) {
            "Uses more battery and may increase heat on this laptop."
        } else {
            "Prioritizes performance over power savings."
        };
        let tweaks = [
            ("Turn on Windows Game Mode", "Gives the running game priority for system resources."),
            ("Turn off background game recording", "Game Bar clips stop working until you undo this change."),
            ("Use the High performance power plan", power),
        ];
        for (i, (label, why)) in tweaks.into_iter().enumerate() {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if self.state.enabled[i] {
                    ui.add_enabled(false, egui::Checkbox::new(&mut true, label));
                    theme::tag(ui, "Already on", theme::pal().ok);
                } else {
                    ui.checkbox(&mut self.selected[i], label);
                }
            });
            ui.label(theme::muted(why));
        }
        ui.add_space(8.);
        ui.horizontal_wrapped(|ui| {
            let selected = std::array::from_fn(|i| self.selected[i] && !self.state.enabled[i]);
            if ui.add_enabled(selected.contains(&true), theme::primary_button("Apply selected")).clicked() {
                *action = Some(Action::Tweaks(selected));
            }
            if ui.add_enabled(self.state.has_backup, Button::new("Undo my changes")).clicked() {
                *action = Some(Action::Undo);
            }
        });
    }
    fn graphics_tab(&mut self, ui: &mut Ui, s: Option<&Specs>, action: &mut Option<Action>) {
        theme::heading(ui, "Choose the graphics chip for each game");
        ui.label("Choose game executables to set the high-performance GPU in Windows. Remove clears the Windows preference.");
        if s.is_some_and(|s| s.gpus.len() == 1) {
            ui.label(theme::muted("Only one graphics chip detected. Changing this usually has no effect."));
        }
        if ui.add(theme::primary_button("Choose game .exe files…")).clicked() {
            self.pick(ui, true);
        }
        if self.state.gpu.is_empty() {
            ui.label(theme::muted("No games set yet."));
        }
        for (path, pref) in &self.state.gpu {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::strong(match pref {
                    2 => "High performance GPU",
                    1 => "Power saving GPU",
                    _ => "Windows decides",
                }));
                if ui.button("Remove").clicked() {
                    *action = Some(Action::Forget(path.clone()));
                }
            });
            ui.label(theme::muted(path));
        }
    }
}
