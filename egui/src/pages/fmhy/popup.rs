//! One child per shortcut, plus a shared window for directory links.
//! The pipe keeps URLs out of command lines and ties window lifetime to the parent.
use super::browser::{Browser, Filter};
use eframe::egui::{self, ViewportCommand};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, channel},
    },
};
use zanes_utilities::fmhy::{read_engine, web};
#[derive(Serialize, Deserialize)]
struct Launch {
    url: String,
    dir: PathBuf,
    block: bool,
}
#[derive(Serialize, Deserialize)]
enum Message {
    Open(String),
    Block(bool),
    Update,
}
type Slots = Arc<Mutex<[Option<Child>; 5]>>;
#[derive(Default)]
pub struct Windows(Slots);
fn close(slots: &Slots) {
    for c in slots.lock().unwrap_or_else(|e| e.into_inner()).iter_mut() {
        if let Some(mut child) = c.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
fn write(child: &mut Child, msg: &impl Serialize) -> std::io::Result<()> {
    writeln!(child.stdin.as_mut().unwrap(), "{}", serde_json::to_string(msg)?)
}
impl Windows {
    pub fn hook(&self) -> Arc<dyn Fn() + Send + Sync> {
        let slots = self.0.clone();
        Arc::new(move || close(&slots))
    }
    pub fn stop(&self) {
        close(&self.0)
    }
    pub fn open(&self, slot: usize, url: String, dir: &Path, block: bool) -> std::io::Result<()> {
        if web(&url).is_none() {
            return Err(std::io::Error::other("Invalid web address"));
        }
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = &mut guard[slot];
        if let Some(c) = entry {
            if c.try_wait()?.is_none() && write(c, &Message::Open(url.clone())).is_ok() {
                return Ok(());
            }
            let _ = c.kill();
            let _ = c.wait();
        }
        let mut child = Command::new(std::env::current_exe()?).arg("--fmhy-popup").stdin(Stdio::piped()).spawn()?;
        let result = write(&mut child, &Launch { url, dir: dir.to_owned(), block });
        *entry = Some(child);
        result
    }
    pub fn notify(&self, block: Option<bool>) {
        let msg = block.map_or(Message::Update, Message::Block);
        for c in self.0.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().flatten() {
            if matches!(c.try_wait(), Ok(None)) {
                let _ = write(c, &msg);
            }
        }
    }
}
impl Drop for Windows {
    fn drop(&mut self) {
        self.stop()
    }
}
pub fn run() -> eframe::Result {
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return Ok(());
    }
    let Ok(info) = serde_json::from_str::<Launch>(&line) else { return Ok(()) };
    if web(&info.url).is_none() {
        return Ok(());
    }
    let viewport = egui::ViewportBuilder::default()
        .with_title("FMHY • Zane's Utilities")
        .with_inner_size([1080., 720.])
        .with_min_inner_size([480., 360.]);
    eframe::run_native(
        "Zane's Utilities • FMHY",
        eframe::NativeOptions { viewport, ..Default::default() },
        Box::new(move |cc| {
            crate::theme::install(&cc.egui_ctx);
            let (tx, rx) = channel();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                    if let Ok(msg) = serde_json::from_str(&line) {
                        if tx.send(msg).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                }
                ctx.send_viewport_cmd(ViewportCommand::Close);
            });
            let filter = Rc::new(Filter::default());
            filter.enabled.set(info.block);
            if info.block {
                filter.engine.replace(read_engine(&info.dir));
            }
            Ok(Box::new(Popup { info, filter, rx, browser: None, error: None, full: false }))
        }),
    )
}
struct Popup {
    info: Launch,
    filter: Rc<Filter>,
    rx: Receiver<Message>,
    browser: Option<Browser>,
    error: Option<String>,
    full: bool,
}
impl eframe::App for Popup {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        for msg in self.rx.try_iter() {
            match msg {
                Message::Open(url) if web(&url).is_some() => {
                    self.info.url = url;
                    self.error = None;
                    if let Some(b) = &self.browser
                        && b.view.url().ok().as_ref() != Some(&self.info.url)
                    {
                        let _ = b.view.load_url(&self.info.url);
                    }
                    ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(false));
                    ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
                }
                Message::Block(on) => {
                    self.filter.enabled.set(on);
                    if on && self.filter.engine.borrow().is_none() {
                        self.filter.engine.replace(read_engine(&self.info.dir));
                    }
                }
                Message::Update => {
                    if let Some(e) = read_engine(&self.info.dir) {
                        self.filter.engine.replace(Some(e));
                    }
                }
                _ => {}
            }
        }
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(b) = &mut self.browser {
                    b.poll();
                    b.controls(ui, &self.info.url);
                }
                if ui.button(if self.full { "Exit fullscreen" } else { "Fullscreen" }).clicked() {
                    self.full = !self.full;
                    ui.ctx().send_viewport_cmd(ViewportCommand::Fullscreen(self.full));
                }
                let state = if !self.filter.enabled.get() {
                    "Filtering off"
                } else if self.filter.engine.borrow().is_some() {
                    "Lists active"
                } else {
                    "Basic filtering"
                };
                ui.label(crate::theme::muted(format!("{state}  ·  {} blocked", self.filter.blocked.get())));
            });
            if let Some(b) = &mut self.browser {
                if let Ok(url) = b.view.url()
                    && let Some(u) = web(&url)
                {
                    ui.label(crate::theme::strong(u.origin().ascii_serialization()));
                }
                b.layout(ui);
            } else if let Some(e) = &self.error {
                ui.label(e);
            } else {
                match Browser::open(frame, ui, &self.info.dir, &self.info.url, Some(self.filter.clone())) {
                    Ok(b) => self.browser = Some(b),
                    Err(e) => self.error = Some(e.to_string()),
                }
                ui.ctx().request_repaint()
            }
        });
    }
}
