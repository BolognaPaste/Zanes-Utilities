//! The directory and pop-outs use different WebView2 profiles. Only pop-outs
//! install request filters. Web content has no IPC bridge to the application.
use eframe::egui::{self, Ui};
use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    sync::mpsc::{Receiver, channel},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, NavigationCompletedEventHandler, WebResourceRequestedEventHandler, take_pwstr};
use windows::core::{PWSTR, w};
use wry::{WebView, WebViewBuilder, WebViewExtWindows};
use zanes_utilities::{
    fmhy::{inside, web},
    web_games::ad_url,
};

#[derive(Default)]
pub struct Filter {
    pub enabled: Cell<bool>,
    pub engine: RefCell<Option<adblock::Engine>>,
    pub blocked: Cell<u64>,
}
impl Filter {
    pub fn attach(self: Rc<Self>, view: &WebView) -> windows::core::Result<()> {
        let f = self;
        let core = view.webview();
        let mut token = 0;
        // SAFETY: the view owns the handler on its UI thread. take_pwstr frees each returned string.
        unsafe {
            let env = view.environment();
            core.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
            core.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |sender, args| {
                    if let (Some(sender), Some(a)) = (sender, args)
                        && f.enabled.get()
                    {
                        let req = a.Request()?;
                        let mut ptr = PWSTR::null();
                        req.Uri(&mut ptr)?;
                        let url = take_pwstr(ptr);
                        req.Method(&mut ptr)?;
                        let method = take_pwstr(ptr);
                        sender.Source(&mut ptr)?;
                        let source = take_pwstr(ptr);
                        let mut c = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                        a.ResourceContext(&mut c)?;
                        if f.matches(&url, &source, kind(c), &method) {
                            f.blocked.set(f.blocked.get() + 1);
                            let response = env.CreateWebResourceResponse(None, 403, w!("Blocked"), w!("Content-Length: 0"))?;
                            a.SetResponse(&response)?;
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        Ok(())
    }
    pub fn cosmetic(&self, view: &WebView) {
        if self.enabled.get()
            && let Some(engine) = self.engine.borrow().as_ref()
            && let Ok(url) = view.url()
        {
            // Restrict cosmetic filters to selectors. Never run scripts from a list.
            let rules = engine.url_cosmetic_resources(&url);
            let selectors: Vec<_> = rules.hide_selectors.iter().filter(|s| !s.contains(['{', '}', '@'])).collect();
            if !selectors.is_empty() {
                let json = serde_json::to_string(&selectors).unwrap();
                let _ = view.evaluate_script(&format!(
                    r#"(()=>{{
                                const style=document.createElement('style');
                                document.head.append(style);
                                for(const s of {json}){{
                                    try{{style.sheet.insertRule(s+'{{display:none!important}}')}}catch{{}}
                                }}
                            }})()"#
                ));
            }
        }
    }
    pub(crate) fn matches(&self, url: &str, source: &str, kind: &str, method: &str) -> bool {
        if !self.enabled.get() {
            return false;
        }
        let engine = self.engine.borrow();
        let Some(engine) = engine.as_ref() else { return ad_url(url) };
        adblock::request::Request::new(url, source, kind, method).is_ok_and(|req| engine.check_network_request(&req).should_block())
    }
}
enum Event {
    Link(String),
    Loaded(bool),
}
pub struct Browser {
    pub view: WebView,
    rx: Receiver<Event>,
    bounds: [i32; 4],
    filter: Option<Rc<Filter>>,
    pub error: bool,
    pub loaded: bool,
}
fn kind(c: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match c {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "document",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "xmlhttprequest",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        _ => "other",
    }
}
impl Browser {
    pub fn open(
        frame: &eframe::Frame,
        ui: &Ui,
        dir: &Path,
        url: &str,
        filter: Option<Rc<Filter>>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let popup = filter.is_some();
        if web(url).is_none() || !popup && !inside(url) {
            return Err("Invalid web address".into());
        }
        let bounds = rect(ui);
        let mut context = wry::WebContext::new(Some(dir.join(if popup { "Sites" } else { "Directory" })));
        let (tx, rx) = channel();
        let ctx = ui.ctx().clone();
        let send = move |event| {
            let _ = tx.send(event);
            ctx.request_repaint();
        };
        let nav = send.clone();
        let new = send.clone();
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_bounds(crate::player::bounds(bounds))
            .with_devtools(false)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_navigation_handler(move |u| {
                if web(&u).is_none() {
                    return false;
                }
                if popup || inside(&u) {
                    return true;
                }
                nav(Event::Link(u));
                false
            })
            .with_new_window_req_handler(move |u, _| {
                if web(&u).is_some() {
                    new(Event::Link(u))
                }
                wry::NewWindowResponse::Deny
            })
            .build_as_child(frame)?;
        // SAFETY: all COM objects stay on the creating UI thread. The view owns
        // these callbacks. Every WebView2 output string is freed via take_pwstr.
        unsafe {
            let core = view.webview();
            let settings = core.Settings()?;
            settings.SetIsWebMessageEnabled(false)?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetAreDefaultContextMenusEnabled(false)?;
            let mut token = 0;
            core.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    if let Some(a) = args {
                        let mut ok = windows::core::BOOL::default();
                        a.IsSuccess(&mut ok)?;
                        send(Event::Loaded(ok.as_bool()));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            if let Some(f) = filter.clone() {
                f.attach(&view)?;
            }
        }
        view.load_url(url)?;
        Ok(Self { view, rx, bounds, filter, error: false, loaded: false })
    }
    pub fn layout(&mut self, ui: &Ui) {
        let next = rect(ui);
        if next != self.bounds && self.view.set_bounds(crate::player::bounds(next)).is_ok() {
            self.bounds = next
        }
    }
    pub fn poll(&mut self) -> Option<String> {
        let mut outside = None;
        for e in self.rx.try_iter() {
            match e {
                Event::Loaded(ok) => {
                    self.loaded = true;
                    use std::io::Write;
                    let _ = writeln!(std::io::stdout(), "FMHY navigation {ok}");
                    self.error = !ok;
                    if ok && let Some(f) = &self.filter {
                        f.cosmetic(&self.view);
                    }
                }
                Event::Link(u) => {
                    if self.filter.is_some() || inside(&u) {
                        let _ = self.view.load_url(&u);
                    } else {
                        outside = Some(u)
                    }
                }
            }
        }
        outside
    }
    pub fn controls(&self, ui: &mut Ui, home: &str) {
        // SAFETY: navigation is invoked on the owning UI thread.
        unsafe {
            let core = self.view.webview();
            let mut back = windows::core::BOOL::default();
            let mut forward = windows::core::BOOL::default();
            let _ = core.CanGoBack(&mut back);
            let _ = core.CanGoForward(&mut forward);
            if ui.add_enabled(back.as_bool(), egui::Button::new("Back")).clicked() {
                let _ = core.GoBack();
            }
            if ui.add_enabled(forward.as_bool(), egui::Button::new("Forward")).clicked() {
                let _ = core.GoForward();
            }
        }
        if ui.button("Home").clicked() {
            let _ = self.view.load_url(home);
        }
        if ui.button("Reload").clicked() {
            let _ = self.view.reload();
        }
        if let Ok(url) = self.view.url()
            && web(&url).is_some()
            && (self.filter.is_some() || inside(&url))
        {
            ui.hyperlink_to("Open in browser", url);
        }
        if self.error {
            ui.colored_label(crate::theme::pal().warn, "Page unavailable. Try Reload.");
        }
    }
}
fn rect(ui: &Ui) -> [i32; 4] {
    let r = ui.available_rect_before_wrap();
    [r.left(), r.top(), r.width(), r.height()].map(|v| (v * ui.ctx().pixels_per_point()).round() as i32)
}
