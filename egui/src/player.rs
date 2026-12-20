//! A separate native window hosting one WebView2 game. The main app owns the
//! child process and keeps its input pipe open for the lifetime of the session.
use crate::pages::fmhy::Filter;
use crate::theme;
use eframe::egui::{self, ViewportCommand};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use std::{
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2NavigationCompletedEventArgs2;
use windows::core::Interface;
use wry::{WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};
use zanes_utilities::fmhy;
use zanes_utilities::web_games::{self, COOLMATH, Game};

#[derive(Serialize, Deserialize)]
struct Launch {
    profile: PathBuf,
    #[serde(default)]
    filters: Option<PathBuf>,
    url: String,
    title: String,
    how: String,
    block_ads: bool,
    size: [u32; 2],
}
impl Launch {
    fn coolmath(&self) -> bool {
        self.url == COOLMATH
    }
}

#[derive(Default)]
pub struct Players(Arc<Mutex<Vec<Child>>>);
impl Players {
    fn children(&self) -> std::sync::MutexGuard<'_, Vec<Child>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn lock_hook(&self) -> Arc<dyn Fn() + Send + Sync> {
        let players = Players(self.0.clone());
        Arc::new(move || players.close())
    }
    pub fn play(&mut self, game: Option<&Game>, block_ads: bool, root: &Path, filters: &Path) -> Result<(), String> {
        let info = match game {
            None => Launch {
                profile: root.join("Coolmath"),
                url: COOLMATH.into(),
                title: "Coolmath Games".into(),
                how: String::new(),
                block_ads,
                filters: block_ads.then(|| filters.to_owned()),
                size: [1200, 720],
            },
            Some(g) => Launch {
                profile: root.join("WebGames"),
                url: g.url.clone(),
                title: g.title.clone(),
                how: if g.how.is_empty() { g.desc.clone() } else { g.how.clone() },
                block_ads,
                filters: block_ads.then(|| filters.to_owned()),
                size: g.size,
            },
        };
        if !web_games::allowed(&info.url, info.coolmath()) {
            return Err("Unsupported game address.".into());
        }
        let line = serde_json::to_string(&info).map_err(|e| e.to_string())?;
        let mut children = self.children();
        let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .arg("--web-player")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Could not open the game player. {e}"))?;
        if let Err(e) = writeln!(child.stdin.as_mut().expect("piped input"), "{line}") {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.to_string());
        }
        children.push(child);
        Ok(())
    }
    pub fn poll(&mut self) -> bool {
        let mut failed = false;
        self.children().retain_mut(|c| match c.try_wait() {
            Ok(Some(status)) => {
                failed |= !status.success();
                false
            }
            _ => true,
        });
        failed
    }
    pub fn close(&self) {
        for mut player in self.children().drain(..) {
            let _ = player.kill();
            let _ = player.wait();
        }
    }
}
impl Drop for Players {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn run() -> eframe::Result {
    let mut input = std::io::stdin().lock().lines();
    let Some(Ok(line)) = input.next() else { return Ok(()) };
    let Ok(info) = serde_json::from_str::<Launch>(&line) else { return Ok(()) };
    if !web_games::allowed(&info.url, info.coolmath()) {
        return Ok(());
    }
    drop(input);
    let viewport = egui::ViewportBuilder::default()
        .with_title(format!("{} — Zane's Utilities", info.title))
        .with_inner_size([info.size[0].clamp(800, 1200) as f32, info.size[1].clamp(480, 720) as f32 + 96.])
        .with_min_inner_size([520., 380.]);
    eframe::run_native(
        "Zane's Utilities • Web games",
        eframe::NativeOptions { viewport, ..Default::default() },
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                // If the parent exits unexpectedly the pipe closes too.
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                ctx.send_viewport_cmd(ViewportCommand::Close);
            });
            let filter = Rc::new(Filter::default());
            filter.enabled.set(info.block_ads);
            Ok(Box::new(Player {
                info,
                filter,
                modified: None,
                check: Instant::now(),
                loaded: Arc::default(),
                view: None,
                bounds: None,
                error: None,
                full: false,
                failed: Arc::default(),
            }))
        }),
    )
}

struct Player {
    info: Launch,
    filter: Rc<Filter>,
    loaded: Arc<AtomicBool>,
    modified: Option<SystemTime>,
    check: Instant,
    view: Option<WebView>,
    bounds: Option<[i32; 4]>,
    error: Option<String>,
    full: bool,
    failed: Arc<AtomicBool>,
}

pub(crate) fn bounds([x, y, w, h]: [i32; 4]) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::PhysicalPosition::new(x, y).into(),
        size: wry::dpi::PhysicalSize::new(w.max(1) as u32, h.max(1) as u32).into(),
    }
}
impl Player {
    fn open(&self, frame: &eframe::Frame, rect: [i32; 4], ctx: &egui::Context) -> Result<WebView, Box<dyn std::error::Error>> {
        let cool = self.info.coolmath();
        let mut context = wry::WebContext::new(Some(self.info.profile.clone()));
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_bounds(bounds(rect))
            .with_additional_browser_args("--autoplay-policy=no-user-gesture-required")
            .with_browser_accelerator_keys(false)
            .with_devtools(false)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_navigation_handler(move |url| web_games::allowed(&url, cool))
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .build_as_child(frame)?;
        let core = view.webview();
        let loaded = self.loaded.clone();
        let failed = self.failed.clone();
        let repaint = ctx.clone();
        // SAFETY: all WebView2 interfaces live on this window's STA. The event handlers
        // are owned by the webview. Request URIs are copied and freed with take_pwstr.
        unsafe {
            let settings = core.Settings()?;
            settings.SetIsWebMessageEnabled(false)?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetAreDefaultContextMenusEnabled(false)?;
            settings.SetIsStatusBarEnabled(false)?;
            let mut token = 0;
            core.add_NavigationCompleted(
                &webview2_com::NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut ok = windows::core::BOOL::default();
                        args.IsSuccess(&mut ok)?;
                        let mut status = 0;
                        if let Ok(details) = args.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
                            details.HttpStatusCode(&mut status)?;
                        }
                        let success = ok.as_bool() && status < 400;
                        failed.store(!success, Ordering::Relaxed);
                        loaded.store(success, Ordering::Relaxed);
                        // Only status, never a title or URL. The live test reads this through a pipe.
                        let _ = writeln!(std::io::stdout(), "navigation {success} {status}");
                        repaint.request_repaint();
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        if self.info.block_ads {
            self.filter.clone().attach(&view)?;
        }
        view.load_url(&self.info.url)?;
        Ok(view)
    }
}
impl eframe::App for Player {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.info.block_ads
            && let Some(dir) = &self.info.filters
        {
            if Instant::now() >= self.check {
                self.check = Instant::now() + Duration::from_secs(3);
                let modified = std::fs::metadata(dir.join(fmhy::CACHE)).and_then(|m| m.modified()).ok();
                if modified != self.modified
                    && let Some(engine) = fmhy::read_engine(dir)
                {
                    self.filter.engine.replace(Some(engine));
                    self.modified = modified;
                    self.loaded.store(true, Ordering::Relaxed);
                }
            }
            ctx.request_repaint_after(self.check.saturating_duration_since(Instant::now()));
            if self.loaded.swap(false, Ordering::Relaxed)
                && let Some(view) = &self.view
            {
                self.filter.cosmetic(view);
            }
        }
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Close game").clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                if ui.button(if self.full { "Exit fullscreen" } else { "Fullscreen" }).clicked() {
                    self.full = !self.full;
                    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.full));
                }
                if ui.button("Reload").clicked() {
                    self.error = None;
                    self.failed.store(false, Ordering::Relaxed);
                    if let Some(view) = &self.view {
                        let _ = view.load_url(&self.info.url);
                    }
                }
                ui.label(theme::strong(&self.info.title));
                if self.info.block_ads && !self.full {
                    let mode = if self.filter.engine.borrow().is_some() { "Filter lists" } else { "Basic blocking" };
                    ui.label(theme::muted(format!("{mode}  ·  {} blocked", self.filter.blocked.get())));
                }
            });
            if !self.info.how.is_empty() && !self.full {
                ui.add(egui::Label::new(theme::muted(&self.info.how)).truncate()).on_hover_text(&self.info.how);
            }
            if self.failed.load(Ordering::Relaxed) {
                ui.colored_label(theme::pal().warn, "Game navigation failed or was blocked. Reload to try again.");
            }
            if let Some(e) = &self.error {
                ui.colored_label(theme::pal().bad, e);
                return;
            }
            let r = ui.available_rect_before_wrap();
            let rect = [r.left(), r.top(), r.width(), r.height()].map(|n| (n * ctx.pixels_per_point()).round() as i32);
            if let Some(view) = &self.view {
                if self.bounds != Some(rect) {
                    let _ = view.set_bounds(bounds(rect));
                }
            } else {
                match self.open(frame, rect, &ctx) {
                    Ok(view) => self.view = Some(view),
                    Err(e) => {
                        let _ = writeln!(std::io::stdout(), "WebView2 error {e}");
                        self.error = Some(format!("Could not start the WebView2 player. Check the Microsoft Edge WebView2 Runtime. {e}"));
                        ctx.request_repaint();
                    }
                }
            }
            self.bounds = Some(rect);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_windows_use_shared_lists_and_respect_exceptions() {
        let dir = std::env::temp_dir().join(format!("zu-game-lists-{:016x}", getrandom::u64().unwrap()));
        std::fs::create_dir(&dir).unwrap();
        let mut set = adblock::FilterSet::new(false);
        set.add_filter_list(
            "||example.org/banner.js$script\n@@||example.org/banner.js?pass$script\ncoolmathgames.com##.sponsor".to_owned(),
            Default::default(),
        );
        std::fs::write(dir.join(fmhy::CACHE), adblock::Engine::new_with_filter_set(set).serialize()).unwrap();
        let games = web_games::parse(include_bytes!("web_games/featured.json"), false).unwrap();
        for source in [COOLMATH, &games[0].url] {
            let filter = Filter::default();
            let request = "https://example.org/banner.js";
            filter.enabled.set(true);
            assert!(!filter.matches(request, source, "script", "GET"));
            filter.engine.replace(fmhy::read_engine(&dir));
            assert!(filter.matches(request, source, "script", "GET"));
            assert!(filter.engine.borrow().as_ref().unwrap().url_cosmetic_resources(COOLMATH).hide_selectors.contains(".sponsor"));
            assert!(!filter.matches(request, source, "image", "GET"));
            assert!(!filter.matches("https://example.org/banner.js?pass", source, "script", "GET"));
            filter.enabled.set(false);
            assert!(!filter.matches(request, source, "script", "GET"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
