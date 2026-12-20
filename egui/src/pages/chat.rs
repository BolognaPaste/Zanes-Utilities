//! Beta Chat/VoiceChat: the host's own chat server, or a friend's server joined from here.
//!
//! The chat itself (channels on the left, messages in the middle, members on the right) is one view used for both;
//! only the host gets the gear (server settings), the + (new channel) and the Remove buttons. The settings panel
//! starts and stops the server, the internet link and the Mumble voice server.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Local, TimeZone};
use eframe::egui::{
    self, Align, Button, CentralPanel, Checkbox, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Key, Label, Layout, Margin,
    Modifiers, Panel, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, pos2, vec2,
};
use zanes_utilities::chat::hub::{Channel, Event, HOST, HistoryPage, Me, Member, Message, Snapshot, TEXT_MAX};
use zanes_utilities::chat::remote::Remote;
use zanes_utilities::chat::voice::{self, Kind, Voice};
use zanes_utilities::chat::{Chat, Settings, tunnel};
use zanes_utilities::protect::Protection;

use super::Secret;
use super::dialog::Pending;
use crate::theme::{self, Toasts};

const CLOUDFLARED_RELEASES: &str = "https://github.com/cloudflare/cloudflared/releases/latest";
const MUMBLE_SITE: &str = "https://www.mumble.info";
const MUMBLE_DOWNLOADS: &str = "https://www.mumble.info/downloads/";
const CONFIRM_TIME: Duration = Duration::from_millis(2500);
const BANNER_TIME: Duration = Duration::from_secs(5);
const TYPING_SHOWN: Duration = Duration::from_secs(4);
const TYPING_EVERY: Duration = Duration::from_secs(3);
const REFRESH_EVERY: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------------------------------------------------
// Where a view's chat lives: this PC's hub, or a friend's server.

#[derive(Clone)]
enum Source {
    Host(Arc<Chat>),
    Remote(Remote),
}

impl Source {
    fn snapshot(&self) -> Result<Snapshot, String> {
        match self {
            Self::Host(chat) => chat.hub().snapshot(HOST).map_err(|e| e.message),
            Self::Remote(remote) => remote.snapshot().map_err(|e| e.message),
        }
    }

    fn history(&self, ch: &str, before: Option<i64>) -> Result<HistoryPage, String> {
        match self {
            Self::Host(chat) => chat.hub().history(ch, before, None).map_err(|e| e.message),
            Self::Remote(remote) => remote.history(ch, before).map_err(|e| e.message),
        }
    }

    fn send(&self, ch: &str, text: &str) -> Result<(), String> {
        match self {
            Self::Host(chat) => chat.hub().send(HOST, ch, text).map(drop).map_err(|e| e.message),
            Self::Remote(remote) => remote.send(ch, text).map_err(|e| e.message),
        }
    }

    fn typing(&self, ch: &str) -> Result<(), String> {
        match self {
            Self::Host(chat) => chat.hub().typing(HOST, ch).map_err(|e| e.message),
            Self::Remote(remote) => remote.typing(ch).map_err(|e| e.message),
        }
    }

    fn remove(&self, ch: &str, id: i64) -> Result<(), String> {
        match self {
            Self::Host(chat) => chat.hub().remove(HOST, ch, Some(id)).map_err(|e| e.message),
            Self::Remote(remote) => remote.remove(ch, id).map_err(|e| e.message),
        }
    }
}

/// An answer to something the view asked for.
enum Reply {
    Snapshot(Result<Snapshot, String>),
    History {
        ch: String,
        older: bool,
        result: Result<HistoryPage, String>,
    },
    Sent {
        text: String,
        result: Result<(), String>,
    },
    /// Something that only reports when it fails.
    Failed(String),
}

struct Banner {
    text: String,
    sticky: bool,
    until: Instant,
}

/// The chat: channels, messages and members, for the host's server or a friend's.
struct View {
    source: Source,
    host: bool,
    replies: (Sender<Reply>, Receiver<Reply>),
    ctx: egui::Context,
    me: Option<Me>,
    server_name: String,
    channels: Vec<Channel>,
    members: Vec<Member>,
    cur: Option<String>,
    msgs: HashMap<String, Vec<Message>>,
    more: HashMap<String, bool>,
    unread: HashMap<String, u32>,
    /// Per channel, who is typing and until when it shows.
    typing: HashMap<String, HashMap<String, (String, Instant)>>,
    /// Messages that came in while a channel was loading.
    pending: HashMap<String, Vec<Message>>,
    loading: HashSet<String>,
    failed: Option<String>,
    online: bool,
    gone: bool,
    /// A channel just added, to open once the channel list arrives.
    want: Option<String>,
    composer: String,
    last_typed: Option<Instant>,
    banner: Option<Banner>,
    /// The new-channel box, while open.
    adding: Option<String>,
    /// A button that was clicked once and waits for "Sure?".
    confirm: Option<(String, Instant)>,
    show_members: bool,
    /// Scroll the messages to the end on the next frame.
    to_bottom: bool,
    /// Frames left in which to keep scrolling to the end (the text settles over the first frames).
    bottom_frames: u8,
    /// How far the view was from the end of the messages on the last frame.
    from_end: f32,
    /// Keep this distance from the end after older messages were added at the top.
    keep_from_end: Option<f32>,
    /// Scroll the messages to this offset on the next frame.
    set_offset: Option<f32>,
    /// New messages arrived below while scrolled up.
    jump: bool,
    focus_composer: bool,
}

impl View {
    fn new(source: Source, host: bool, ctx: &egui::Context) -> Self {
        let mut view = Self {
            source,
            host,
            replies: channel(),
            ctx: ctx.clone(),
            me: None,
            server_name: String::new(),
            channels: Vec::new(),
            members: Vec::new(),
            cur: None,
            msgs: HashMap::new(),
            more: HashMap::new(),
            unread: HashMap::new(),
            typing: HashMap::new(),
            pending: HashMap::new(),
            loading: HashSet::new(),
            failed: None,
            online: true,
            gone: false,
            want: None,
            composer: String::new(),
            last_typed: None,
            banner: None,
            adding: None,
            confirm: None,
            show_members: true,
            to_bottom: false,
            bottom_frames: 0,
            from_end: 0.0,
            keep_from_end: None,
            set_offset: None,
            jump: false,
            focus_composer: true,
        };
        view.resync();
        view
    }

    /// Runs `work` against the source: right away for the host's own hub, on a thread for a friend's server.
    fn ask(&self, work: impl FnOnce(&Source) -> Option<Reply> + Send + 'static) {
        let (send, source, ctx) = (self.replies.0.clone(), self.source.clone(), self.ctx.clone());
        match &self.source {
            Source::Host(_) => {
                if let Some(reply) = work(&source) {
                    let _ = send.send(reply);
                }
            }
            Source::Remote(_) => {
                std::thread::spawn(move || {
                    if let Some(reply) = work(&source) {
                        let _ = send.send(reply);
                        ctx.request_repaint();
                    }
                });
            }
        }
    }

    fn say(&mut self, text: impl Into<String>, sticky: bool) {
        self.banner = Some(Banner { text: text.into(), sticky, until: Instant::now() + BANNER_TIME });
    }

    /// Loads everything again: names, channels, members, and the open channel's messages.
    fn resync(&mut self) {
        self.ask(|source| Some(Reply::Snapshot(source.snapshot())));
    }

    fn load(&mut self, id: &str) {
        if self.loading.contains(id) {
            return;
        }
        self.loading.insert(id.to_owned());
        self.pending.insert(id.to_owned(), Vec::new());
        self.failed = None;
        let ch = id.to_owned();
        self.ask(move |source| Some(Reply::History { result: source.history(&ch, None), ch, older: false }));
    }

    fn open(&mut self, id: Option<String>) {
        let id = id.filter(|id| self.channels.iter().any(|c| &c.id == id)).or_else(|| self.channels.first().map(|c| c.id.clone()));
        self.cur = id.clone();
        self.jump = false;
        self.focus_composer = true;
        if let Some(id) = id {
            self.unread.remove(&id);
            if self.msgs.contains_key(&id) {
                self.to_bottom = true;
            } else {
                self.load(&id);
            }
        }
    }

    fn older(&mut self) {
        let Some(ch) = self.cur.clone() else { return };
        let Some(first) = self.msgs.get(&ch).and_then(|list| list.first()).map(|m| m.id) else { return };
        self.ask(move |source| Some(Reply::History { result: source.history(&ch, Some(first)), ch, older: true }));
    }

    fn send(&mut self) {
        let text = self.composer.trim().to_owned();
        let Some(ch) = self.cur.clone() else { return };
        if text.is_empty() || !self.online || self.gone {
            return;
        }
        self.composer.clear();
        self.to_bottom = true;
        self.ask(move |source| Some(Reply::Sent { result: source.send(&ch, &text), text }));
    }

    fn typed(&mut self) {
        let Some(ch) = self.cur.clone() else { return };
        if self.composer.trim().is_empty() || self.last_typed.is_some_and(|t| t.elapsed() < TYPING_EVERY) {
            return;
        }
        self.last_typed = Some(Instant::now());
        self.ask(move |source| {
            let _ = source.typing(&ch);
            None
        });
    }

    fn remove(&mut self, id: i64) {
        let Some(ch) = self.cur.clone() else { return };
        self.ask(move |source| source.remove(&ch, id).err().map(Reply::Failed));
    }

    /// Takes in what came back and what changed.
    fn poll(&mut self, events: Vec<Event>) {
        while let Ok(reply) = self.replies.1.try_recv() {
            self.reply(reply);
        }
        for event in events {
            self.event(event);
        }
        if self.banner.as_ref().is_some_and(|b| !b.sticky && b.until <= Instant::now()) {
            self.banner = None;
        }
        if self.confirm.as_ref().is_some_and(|(_, at)| at.elapsed() > CONFIRM_TIME) {
            self.confirm = None;
        }
    }

    fn reply(&mut self, reply: Reply) {
        match reply {
            Reply::Snapshot(Ok(snap)) => {
                self.me = Some(snap.me);
                self.server_name = snap.server.name;
                self.channels = snap.channels;
                self.members = snap.members;
                self.online = true;
                self.gone = false;
                self.msgs.clear();
                self.more.clear();
                self.pending.clear();
                self.loading.clear();
                self.typing.clear();
                if self.banner.as_ref().is_some_and(|b| b.text.starts_with("Disconnected")) {
                    self.banner = None;
                }
                let cur = self.cur.clone();
                self.open(cur);
            }
            Reply::Snapshot(Err(err)) | Reply::Failed(err) => self.say(err, false),
            Reply::History { ch, older: false, result } => {
                let pending = self.pending.remove(&ch).unwrap_or_default();
                self.loading.remove(&ch);
                match result {
                    Ok(page) => {
                        let have: HashSet<i64> = page.messages.iter().map(|m| m.id).collect();
                        let mut list = page.messages;
                        list.extend(pending.into_iter().filter(|m| !have.contains(&m.id)));
                        self.msgs.insert(ch.clone(), list);
                        self.more.insert(ch.clone(), page.more);
                    }
                    Err(err) => {
                        self.failed = Some(ch.clone());
                        self.say(err, false);
                    }
                }
                if self.cur.as_deref() == Some(ch.as_str()) {
                    self.to_bottom = true;
                }
            }
            Reply::History { ch, older: true, result } => match result {
                Ok(page) => {
                    if let Some(list) = self.msgs.get_mut(&ch) {
                        let mut all = page.messages;
                        all.append(list);
                        *list = all;
                        self.more.insert(ch.clone(), page.more);
                        if self.cur.as_deref() == Some(ch.as_str()) {
                            self.keep_from_end = Some(self.from_end);
                        }
                    }
                }
                Err(err) => self.say(err, false),
            },
            Reply::Sent { text, result: Err(err) } => {
                self.say(err, false);
                if self.composer.is_empty() {
                    self.composer = text;
                }
            }
            Reply::Sent { result: Ok(()), .. } => {}
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Message { msg } => {
                let mine = self.me.as_ref().is_some_and(|me| me.id == msg.uid);
                let ch = msg.ch.clone();
                if self.loading.contains(&ch) {
                    self.pending.entry(ch.clone()).or_default().push(msg.clone());
                } else if let Some(list) = self.msgs.get_mut(&ch) {
                    if list.iter().any(|m| m.id == msg.id) {
                        return;
                    }
                    list.push(msg.clone());
                    if self.cur.as_deref() == Some(ch.as_str()) {
                        if mine {
                            self.to_bottom = true;
                        } else {
                            self.jump = true;
                        }
                    }
                }
                if let Some(typing) = self.typing.get_mut(&ch) {
                    typing.remove(&msg.uid);
                }
                if self.cur.as_deref() != Some(ch.as_str()) && !mine {
                    *self.unread.entry(ch).or_default() += 1;
                }
            }
            Event::Delete { ch, id } => {
                if let Some(list) = self.msgs.get_mut(&ch) {
                    list.retain(|m| m.id != id);
                }
            }
            Event::Channels { channels } => {
                self.channels = channels;
                let ids: HashSet<String> = self.channels.iter().map(|c| c.id.clone()).collect();
                self.msgs.retain(|id, _| ids.contains(id));
                self.unread.retain(|id, _| ids.contains(id));
                let want = self.want.take();
                if let Some(want) = want.filter(|w| ids.contains(w)) {
                    self.open(Some(want));
                } else if !self.cur.as_ref().is_some_and(|c| ids.contains(c)) {
                    self.open(None);
                }
            }
            Event::Members { members } => {
                self.members = members;
                if let Some(me) = &mut self.me
                    && let Some(now) = self.members.iter().find(|m| m.id == me.id)
                {
                    me.name = now.name.clone();
                    me.color = now.color.clone();
                }
            }
            Event::Typing { ch, uid, name } => {
                self.typing.entry(ch).or_default().insert(uid, (name, Instant::now() + TYPING_SHOWN));
            }
            Event::Server { name } => self.server_name = name,
            Event::Status { online } => {
                self.online = online;
                if !online {
                    self.say("Disconnected. Trying to reconnect\u{2026}", true);
                } else if !self.gone {
                    self.banner = None;
                }
            }
            Event::Resync => self.resync(),
            Event::Kicked => {
                self.gone = true;
                self.online = false;
                self.say("You were removed from this server.", true);
            }
            Event::Ended { .. } | Event::Other => {}
        }
    }

    fn channel_name(&self, id: &str) -> String {
        self.channels.iter().find(|c| c.id == id).map(|c| c.name.clone()).unwrap_or_default()
    }

    /// Who is typing in the open channel, as a line of text.
    fn typing_line(&self) -> String {
        let now = Instant::now();
        let me = self.me.as_ref().map(|m| m.id.as_str());
        let names: Vec<&str> = self
            .cur
            .as_ref()
            .and_then(|c| self.typing.get(c))
            .map(|t| {
                t.iter().filter(|(uid, (_, until))| *until > now && Some(uid.as_str()) != me).map(|(_, (name, _))| name.as_str()).collect()
            })
            .unwrap_or_default();
        match names.as_slice() {
            [] => String::new(),
            [one] => format!("{one} is typing\u{2026}"),
            [a, b] => format!("{a} and {b} are typing\u{2026}"),
            _ => "Several people are typing\u{2026}".to_owned(),
        }
    }

    /// True when `key` was clicked once already: the second click within a moment confirms.
    fn sure(&mut self, key: &str) -> bool {
        if self.confirm.as_ref().is_some_and(|(k, at)| k == key && at.elapsed() <= CONFIRM_TIME) {
            self.confirm = None;
            true
        } else {
            self.confirm = Some((key.to_owned(), Instant::now()));
            self.ctx.request_repaint_after(CONFIRM_TIME);
            false
        }
    }

    fn armed(&self, key: &str) -> bool {
        self.confirm.as_ref().is_some_and(|(k, at)| k == key && at.elapsed() <= CONFIRM_TIME)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Drawing the view

/// What the view asks of the page.
enum ViewAction {
    Settings,
    AddChannel(String),
    Kick(String),
}

fn hex_color(text: &str) -> Color32 {
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6);
    let parse = |i: usize| digits.and_then(|d| u8::from_str_radix(&d[i..i + 2], 16).ok());
    match (parse(0), parse(2), parse(4)) {
        (Some(r), Some(g), Some(b)) => Color32::from_rgb(r, g, b),
        _ => Color32::from_rgb(0xb5, 0x7b, 0xff),
    }
}

fn initial(name: &str) -> String {
    name.chars().next().map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect())
}

/// A round avatar with the name's first letter.
fn avatar(ui: &mut Ui, name: &str, color: &str, size: f32, online: Option<bool>) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let painter = ui.painter();
    painter.circle_filled(rect.center(), size / 2.0, hex_color(color));
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial(name),
        FontId::new(size * 0.45, theme::bold()),
        Color32::from_rgb(0x14, 0x0e, 0x20),
    );
    if let Some(online) = online {
        let dot = rect.right_bottom() - vec2(3.0, 3.0);
        painter.circle_filled(dot, 4.5, theme::pal().window);
        painter.circle_filled(dot, 3.0, if online { theme::pal().ok } else { theme::pal().muted });
    }
}

fn local(ts: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ts).single()
}

fn time_of(ts: i64) -> String {
    local(ts).map(|t| t.format("%-I:%M %p").to_string()).unwrap_or_default()
}

fn day_key(ts: i64) -> Option<(i32, u32)> {
    local(ts).map(|t| (t.year(), t.ordinal()))
}

fn day_label(ts: i64) -> String {
    let Some(t) = local(ts) else { return String::new() };
    let now = Local::now();
    let yesterday = now - chrono::Duration::days(1);
    if (t.year(), t.ordinal()) == (now.year(), now.ordinal()) {
        "Today".to_owned()
    } else if (t.year(), t.ordinal()) == (yesterday.year(), yesterday.ordinal()) {
        "Yesterday".to_owned()
    } else if t.year() == now.year() {
        t.format("%A, %B %-d").to_string()
    } else {
        t.format("%A, %B %-d, %Y").to_string()
    }
}

/// Splits text into plain parts and web links (`http://` or `https://`), the way the web client does.
fn linkify(text: &str) -> Vec<(bool, &str)> {
    let mut parts = Vec::new();
    let mut last = 0;
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let starts = rest.starts_with("http://") || rest.starts_with("https://");
        if !starts {
            i += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        }
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'')).unwrap_or(rest.len());
        let url = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
        let scheme = if url.starts_with("https://") { 8 } else { 7 };
        if url.len() <= scheme {
            i += end.max(1);
            continue;
        }
        if i > last {
            parts.push((false, &text[last..i]));
        }
        parts.push((true, url));
        i += url.len();
        last = i;
    }
    if last < text.len() {
        parts.push((false, &text[last..]));
    }
    parts
}

fn message_text(ui: &mut Ui, text: &str) {
    let parts = linkify(text);
    if parts.iter().all(|(link, _)| !link) {
        ui.add(Label::new(RichText::new(text).size(14.0).color(theme::pal().fg)).wrap());
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (link, part) in parts {
            if link {
                ui.hyperlink_to(RichText::new(part).size(14.0).color(theme::pal().accent), part);
            } else {
                ui.add(Label::new(RichText::new(part).size(14.0).color(theme::pal().fg)).wrap());
            }
        }
    });
}

impl View {
    fn show(&mut self, ui: &mut Ui, settings_open: bool, settings: impl FnOnce(&mut Ui)) -> Option<ViewAction> {
        let mut action = None;
        let p = theme::pal();
        Panel::left("chat-side")
            .exact_size(220.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(theme::card().inner_margin(Margin::same(12)))
            .show(ui, |ui| {
                if let Some(a) = self.side(ui, settings_open) {
                    action = Some(a);
                }
            });
        if self.show_members {
            Panel::right("chat-members")
                .exact_size(200.0)
                .resizable(false)
                .show_separator_line(false)
                .frame(theme::card().inner_margin(Margin::same(12)))
                .show(ui, |ui| {
                    if let Some(a) = self.members_list(ui) {
                        action = Some(a);
                    }
                });
        }
        CentralPanel::default().frame(Frame::new().inner_margin(Margin::symmetric(12, 0))).show(ui, |ui| {
            theme::card().inner_margin(Margin::same(0)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_height(ui.available_height());
                // Header: channel name and topic, and the members switch.
                Frame::new().inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                    theme::split_row(
                        ui,
                        |ui| {
                            let c = self.cur.as_ref().and_then(|id| self.channels.iter().find(|c| &c.id == id));
                            if let Some(c) = c {
                                ui.label(theme::strong(format!("# {}", c.name)).size(16.0));
                                if !c.topic.is_empty() {
                                    ui.add(Label::new(theme::muted(&c.topic).size(12.5)).truncate());
                                }
                            }
                        },
                        |ui| {
                            let text = if self.show_members { "Hide members" } else { "Show members" };
                            if ui.add(Button::new(RichText::new(text).size(12.0))).clicked() {
                                self.show_members = !self.show_members;
                            }
                        },
                    );
                });
                let rule = ui.available_rect_before_wrap();
                ui.painter().line_segment([rule.left_top(), rule.right_top()], Stroke::new(1.0, p.border));
                if let Some(banner) = &self.banner {
                    Frame::new().fill(p.warn.gamma_multiply(0.12)).inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(&banner.text).size(13.0).color(p.warn));
                    });
                }
                if settings_open {
                    ScrollArea::vertical().id_salt("chat-settings").auto_shrink(false).show(ui, |ui| {
                        Frame::new().inner_margin(Margin::symmetric(14, 10)).show(ui, settings);
                    });
                    return;
                }
                // The composer sits at the bottom; the messages fill what is left.
                Panel::bottom("chat-compose")
                    .show_separator_line(false)
                    .frame(Frame::new().inner_margin(Margin { left: 14, right: 14, top: 2, bottom: 12 }))
                    .show(ui, |ui| {
                        self.composer_box(ui);
                    });
                CentralPanel::default().frame(Frame::new().inner_margin(Margin::symmetric(4, 0))).show(ui, |ui| self.messages(ui));
            });
        });
        action
    }

    fn side(&mut self, ui: &mut Ui, settings_open: bool) -> Option<ViewAction> {
        let mut action = None;
        // The button goes first (from the right), so a long server name is cut short with "…" before it.
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.host {
                    let text = if settings_open { "Close" } else { "Settings" };
                    if ui.add(Button::new(RichText::new(text).size(12.0))).on_hover_text("Server settings").clicked() {
                        action = Some(ViewAction::Settings);
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let name = if self.server_name.is_empty() { "Chat" } else { &self.server_name };
                    ui.add(Label::new(theme::strong(name).size(15.0)).truncate());
                });
            });
        });
        ui.add_space(8.0);
        Panel::bottom("chat-me")
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin { left: 0, right: 0, top: 8, bottom: 0 }))
            .show(ui, |ui| {
                if let Some(me) = &self.me {
                    ui.horizontal(|ui| {
                        avatar(ui, &me.name, &me.color, 30.0, None);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add(Label::new(theme::strong(&me.name).size(13.5)).truncate());
                            ui.label(theme::muted(if me.host { "Hosting this server" } else { "Member" }).size(11.5));
                        });
                    });
                }
            });
        CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
            theme::split_row(
                ui,
                |ui| theme::section(ui, "Channels"),
                |ui| {
                    if self.host && ui.add(Button::new("+").small()).on_hover_text("New channel").clicked() {
                        self.adding = if self.adding.is_some() { None } else { Some(String::new()) };
                    }
                },
            );
            if let Some(name) = &mut self.adding {
                let mut go = false;
                let mut close = false;
                ui.horizontal(|ui| {
                    let field = ui
                        .add(TextEdit::singleline(name).hint_text("new-channel").char_limit(32).desired_width(ui.available_width() - 48.0));
                    if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        go = true;
                    }
                    if ui.input(|i| i.key_pressed(Key::Escape)) {
                        close = true;
                    }
                    if ui.add(Button::new("Add").small()).clicked() {
                        go = true;
                    }
                });
                if go && !name.trim().is_empty() {
                    action = Some(ViewAction::AddChannel(name.trim().to_owned()));
                }
                if close {
                    self.adding = None;
                }
            }
            ui.add_space(4.0);
            let mut open = None;
            ScrollArea::vertical().id_salt("chat-channels").auto_shrink(false).show(ui, |ui| {
                for c in &self.channels {
                    let current = self.cur.as_deref() == Some(c.id.as_str());
                    let unread = self.unread.get(&c.id).copied().unwrap_or(0);
                    if channel_row(ui, &c.name, current, unread) {
                        open = Some(c.id.clone());
                    }
                }
            });
            if let Some(id) = open {
                self.open(Some(id));
            }
        });
        action
    }

    fn members_list(&mut self, ui: &mut Ui) -> Option<ViewAction> {
        let mut action = None;
        let online: Vec<Member> = self.members.iter().filter(|m| m.online).cloned().collect();
        let offline: Vec<Member> = self.members.iter().filter(|m| !m.online).cloned().collect();
        ScrollArea::vertical().id_salt("chat-member-list").auto_shrink(false).show(ui, |ui| {
            for (title, list) in [("Online", online), ("Offline", offline)] {
                if list.is_empty() {
                    continue;
                }
                theme::section(ui, &format!("{title} \u{2014} {}", list.len()));
                ui.add_space(2.0);
                for m in list {
                    ui.horizontal(|ui| {
                        avatar(ui, &m.name, &m.color, 24.0, Some(m.online));
                        let color = if m.online { theme::pal().fg } else { theme::pal().muted };
                        ui.add(Label::new(RichText::new(&m.name).size(13.0).color(color)).truncate());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if m.host {
                                theme::tag(ui, "Host", theme::pal().alt);
                            } else if self.host {
                                let key = format!("kick:{}", m.id);
                                let text = if self.armed(&key) { "Sure?" } else { "Remove" };
                                if ui
                                    .add(Button::new(RichText::new(text).size(11.5)).small())
                                    .on_hover_text(format!("Remove {} from the server", m.name))
                                    .clicked()
                                    && self.sure(&key)
                                {
                                    action = Some(ViewAction::Kick(m.id.clone()));
                                }
                            }
                        });
                    });
                    ui.add_space(2.0);
                }
                ui.add_space(6.0);
            }
        });
        action
    }

    fn messages(&mut self, ui: &mut Ui) {
        let Some(cur) = self.cur.clone() else {
            empty_note(ui, "No channels yet", "The host has not made a channel.");
            return;
        };
        let Some(list) = self.msgs.get(&cur).cloned() else {
            if self.failed.as_deref() == Some(cur.as_str()) {
                empty_note(ui, "Could not load this channel", "Click the channel again to retry.");
            } else {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| ui.label(theme::muted("Loading\u{2026}")));
            }
            return;
        };
        let can_delete_all = self.me.as_ref().is_some_and(|m| m.host);
        let me = self.me.as_ref().map(|m| m.id.clone()).unwrap_or_default();
        let mut older = false;
        let mut delete = None;
        if std::mem::take(&mut self.to_bottom) {
            self.bottom_frames = 3;
        }
        let to_bottom = self.bottom_frames > 0;
        if to_bottom {
            self.bottom_frames -= 1;
            ui.ctx().request_repaint();
        }
        let mut area = ScrollArea::vertical().id_salt(("chat-messages", cur.as_str())).auto_shrink(false).stick_to_bottom(true);
        if let Some(offset) = self.set_offset.take().filter(|_| !to_bottom) {
            area = area.vertical_scroll_offset(offset);
        }
        let output = area.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add_space(8.0);
            if self.more.get(&cur).copied().unwrap_or(false) {
                ui.vertical_centered(|ui| {
                    if ui.button("Load older messages").clicked() {
                        older = true;
                    }
                });
            }
            if list.is_empty() {
                empty_note(ui, &format!("Welcome to #{}", self.channel_name(&cur)), "This is the start of the channel. Say something.");
            }
            let mut prev: Option<&Message> = None;
            for m in &list {
                let new_day = prev.is_none_or(|p| day_key(p.ts) != day_key(m.ts));
                if new_day {
                    day_rule(ui, &day_label(m.ts));
                }
                let grouped = !new_day && prev.is_some_and(|p| p.uid == m.uid && p.name == m.name && m.ts - p.ts < 300_000);
                let can_delete = can_delete_all || m.uid == me;
                let key = format!("del:{}", m.id);
                let armed = self.armed(&key);
                if message_row(ui, m, grouped, can_delete, armed) && self.sure(&key) {
                    delete = Some(m.id);
                }
                prev = Some(m);
            }
            ui.add_space(8.0);
            if to_bottom {
                ui.scroll_to_cursor_animation(Some(Align::BOTTOM), egui::style::ScrollAnimation::none());
            }
        });
        let offset = output.state.clamped_offset().y;
        let at_end = offset + output.inner_rect.height() >= output.content_size.y - 80.0;
        if at_end || to_bottom {
            self.jump = false;
        }
        match self.keep_from_end.take() {
            // Older messages were just added above: on the next frame, scroll to where the view was, measured from
            // the end.
            Some(keep) => {
                self.set_offset = Some((output.content_size.y - keep).max(0.0));
                ui.ctx().request_repaint();
            }
            None => self.from_end = output.content_size.y - offset,
        }
        if older {
            self.older();
        }
        if let Some(id) = delete {
            self.remove(id);
        }
        if self.jump {
            let rect = output.inner_rect;
            let at = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 22.0), vec2(150.0, 28.0));
            let jump =
                ui.put(at, Button::new(RichText::new("New messages \u{2193}").size(12.5)).fill(theme::pal().accent.gamma_multiply(0.25)));
            if jump.clicked() {
                self.to_bottom = true;
                self.jump = false;
                self.focus_composer = true;
            }
        }
    }

    fn composer_box(&mut self, ui: &mut Ui) {
        let typing = self.typing_line();
        let count = self.composer.chars().count();
        theme::split_row(
            ui,
            |ui| {
                ui.label(theme::muted(typing).size(12.0).italics());
            },
            |ui| {
                if count >= 1800 {
                    let color = if count >= TEXT_MAX { theme::pal().bad } else { theme::pal().muted };
                    ui.label(RichText::new(format!("{count} / {TEXT_MAX}")).size(11.5).color(color));
                }
            },
        );
        if self.typing.values().flat_map(|t| t.values()).any(|(_, until)| *until > Instant::now()) {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        let off = !self.online || self.gone || self.cur.is_none();
        let hint = if self.gone {
            "You are no longer on this server".to_owned()
        } else if !self.online {
            "Reconnecting\u{2026}".to_owned()
        } else {
            self.cur.as_ref().map_or_else(|| "Message".to_owned(), |c| format!("Message #{}", self.channel_name(c)))
        };
        let id = Id::unique("chat-composer");
        let focused = ui.memory(|m| m.has_focus(id));
        // Enter sends; Shift+Enter starts a new line.
        let enter = focused && !off && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter));
        ui.horizontal(|ui| {
            let width = ui.available_width() - 76.0;
            let field =
                TextEdit::multiline(&mut self.composer).id(id).desired_rows(1).desired_width(width).char_limit(TEXT_MAX).hint_text(hint);
            let response = ui.add_enabled(!off, field);
            if response.changed() {
                self.typed();
            }
            if std::mem::take(&mut self.focus_composer) && !off {
                response.request_focus();
            }
            let send = ui.add_enabled(!off, theme::primary_button("Send").min_size(vec2(68.0, 34.0)));
            if send.clicked() || enter {
                self.send();
                self.focus_composer = true;
            }
        });
    }
}

fn empty_note(ui: &mut Ui, title: &str, text: &str) {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        ui.label(theme::strong(title).size(16.0));
        ui.label(theme::muted(text));
    });
    ui.add_space(12.0);
}

fn day_rule(ui: &mut Ui, label: &str) {
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    let p = theme::pal();
    let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::new(11.5, theme::bold()), p.muted);
    let text = Rect::from_center_size(rect.center(), galley.size() + vec2(16.0, 0.0));
    ui.painter().line_segment([rect.left_center(), pos2(text.left(), rect.center().y)], Stroke::new(1.0, p.border));
    ui.painter().line_segment([pos2(text.right(), rect.center().y), rect.right_center()], Stroke::new(1.0, p.border));
    ui.painter().galley(text.min + vec2(8.0, (text.height() - galley.size().y) / 2.0), galley, p.muted);
    ui.add_space(4.0);
}

/// One message. Returns true when its Delete (or Sure?) was clicked.
fn message_row(ui: &mut Ui, m: &Message, grouped: bool, can_delete: bool, armed: bool) -> bool {
    let p = theme::pal();
    let top = ui.cursor().top();
    ui.add_space(if grouped { 0.0 } else { 6.0 });
    let row = ui.horizontal_top(|ui| {
        ui.add_space(10.0);
        if grouped {
            ui.allocate_exact_size(vec2(36.0, 4.0), Sense::hover());
        } else {
            avatar(ui, &m.name, &m.color, 36.0, None);
        }
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.set_max_width(ui.available_width() - 80.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            if !grouped {
                ui.horizontal(|ui| {
                    let name_color = theme::fx::mix(p.fg, hex_color(&m.color), 0.62);
                    ui.label(RichText::new(&m.name).font(FontId::new(14.0, theme::bold())).color(name_color));
                    if m.uid == HOST {
                        theme::tag(ui, "Host", p.alt);
                    }
                    ui.label(theme::muted(time_of(m.ts)).size(11.5));
                });
            }
            message_text(ui, &m.text);
        });
    });
    let rect = Rect::from_min_max(pos2(row.response.rect.left(), top), pos2(ui.max_rect().right(), row.response.rect.bottom()));
    let hovered = ui.rect_contains_pointer(rect);
    if hovered {
        ui.painter().rect_filled(rect, CornerRadius::same(p.radius_inset), Color32::from_white_alpha(6));
        if grouped {
            let at = pos2(rect.left() + 8.0, rect.top() + 9.0);
            ui.painter().text(at, egui::Align2::LEFT_CENTER, time_of(m.ts), FontId::new(9.5, egui::FontFamily::Proportional), p.muted);
        }
    }
    if !can_delete || !(hovered || armed) {
        return false;
    }
    let text = if armed { "Sure?" } else { "Delete" };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::new(11.5, theme::bold()), if armed { p.bad } else { p.muted });
    let button = Rect::from_min_size(pos2(rect.right() - galley.size().x - 22.0, rect.top() + 4.0), galley.size() + vec2(14.0, 6.0));
    let response = ui
        .interact(button, Id::unique(("chat-del", m.id)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Delete this message");
    let fill = if response.hovered() { p.widget_hover } else { p.widget };
    ui.painter().rect(button, CornerRadius::same(p.radius_widget), fill, Stroke::new(1.0, p.border), StrokeKind::Inside);
    ui.painter().galley(button.min + vec2(7.0, 3.0), galley, p.fg);
    response.clicked()
}

fn channel_row(ui: &mut Ui, name: &str, current: bool, unread: u32) -> bool {
    let p = theme::pal();
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(response.id.with("hover"), response.hovered() && !current, 0.12);
    if current {
        ui.painter().rect(
            rect,
            CornerRadius::same(p.radius_widget),
            p.accent.gamma_multiply(0.12),
            Stroke::new(1.0, theme::rim(0.4)),
            StrokeKind::Inside,
        );
    } else if hover > 0.0 {
        ui.painter().rect_filled(rect, CornerRadius::same(p.radius_widget), p.accent.gamma_multiply(0.06 * hover));
    }
    let color = if current || unread > 0 { Color32::WHITE } else { theme::fx::mix(p.muted, p.fg, hover) };
    let font = FontId::new(14.0, if unread > 0 || current { theme::bold() } else { egui::FontFamily::Proportional });
    let x = theme::paint_text(
        ui.painter(),
        rect.left_center() + vec2(10.0, 0.0),
        "#",
        FontId::new(14.0, egui::FontFamily::Proportional),
        p.muted,
    );
    theme::paint_text(ui.painter(), rect.left_center() + vec2(16.0 + x, 0.0), name, font, color);
    if unread > 0 {
        let text = if unread > 99 { "99+".to_owned() } else { unread.to_string() };
        let galley = ui.painter().layout_no_wrap(text, FontId::new(11.0, theme::bold()), p.on_accent);
        let badge = Rect::from_center_size(rect.right_center() - vec2(18.0, 0.0), vec2(galley.size().x.max(10.0) + 10.0, 16.0));
        ui.painter().rect_filled(badge, CornerRadius::same(8), p.bad);
        ui.painter().galley(badge.center() - galley.size() / 2.0, galley, p.on_accent);
    }
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

// ---------------------------------------------------------------------------------------------------------------------
// The host's settings panel

/// Slow work run off the window's thread, and what it reports.
enum Done {
    Server(Result<Settings, String>, bool),
    Link(Settings),
    Voice(Result<String, String>),
    Joined(Result<String, String>),
}

struct Fields {
    port: String,
    lan: bool,
    link: bool,
    password: Secret,
    server_name: String,
    host_name: String,
    /// Channel id to (name, topic) as typed.
    channels: HashMap<String, (String, String)>,
    voice_port: String,
    voice_lan: bool,
    voice_password: Secret,
    owner_password: Secret,
}

struct SettingsPanel {
    settings: Settings,
    voice: voice::Status,
    fields: Fields,
    refreshed: Instant,
    /// The host card's message, and whether it is a problem.
    note: Option<(String, bool)>,
    voice_note: Option<(String, bool)>,
    /// What is running in the background, shown on its button.
    busy_server: Option<&'static str>,
    busy_link: bool,
    busy_voice: Option<&'static str>,
    picking: Option<(Pick, Pending<PathBuf>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Tunnel,
    Mumble(Kind),
}

impl SettingsPanel {
    fn new(chat: &Chat, voice: &Voice) -> Self {
        let settings = chat.settings();
        let vs = voice.status();
        let fields = Fields {
            port: settings.port.to_string(),
            lan: settings.lan,
            link: settings.tunnel_wanted,
            password: Secret::default(),
            server_name: settings.server_name.clone(),
            host_name: settings.host_name.clone(),
            channels: HashMap::new(),
            voice_port: vs.port.to_string(),
            voice_lan: vs.lan,
            voice_password: Secret::default(),
            owner_password: Secret::default(),
        };
        Self {
            settings,
            voice: vs,
            fields,
            refreshed: Instant::now(),
            note: None,
            voice_note: None,
            busy_server: None,
            busy_link: false,
            busy_voice: None,
            picking: None,
        }
    }

    fn refresh(&mut self, chat: &Chat, voice: &Voice) {
        let was_running = self.settings.server.running;
        self.settings = chat.settings();
        if was_running != self.settings.server.running {
            self.fields.port = self.settings.port.to_string();
            self.fields.lan = self.settings.lan;
        }
        let voice_was = self.voice.running;
        self.voice = voice.status();
        if voice_was != self.voice.running {
            self.fields.voice_port = self.voice.port.to_string();
            self.fields.voice_lan = self.voice.lan;
        }
        self.refreshed = Instant::now();
    }
}

fn note(ui: &mut Ui, note: &Option<(String, bool)>) {
    if let Some((text, bad)) = note {
        ui.label(RichText::new(text).size(13.0).color(if *bad { theme::pal().bad } else { theme::pal().ok }));
    }
}

fn pill(ui: &mut Ui, text: &str, on: bool) {
    theme::status_line(ui, text, on);
}

/// An address with a Copy button. Returns true when it was copied.
fn url_row(ui: &mut Ui, url: &str) -> bool {
    let mut copied = false;
    theme::inset().inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        theme::split_row(
            ui,
            |ui| {
                ui.add(Label::new(RichText::new(url).monospace().size(13.0)).selectable(true));
            },
            |ui| {
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(url.to_owned());
                    copied = true;
                }
            },
        );
    });
    copied
}

fn card_title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(FontId::new(16.5, theme::display())).color(theme::pal().fg));
    ui.add_space(4.0);
}

fn field_label(ui: &mut Ui, title: &str, help: &str) {
    ui.add_space(6.0);
    ui.label(theme::strong(title).size(13.5));
    if !help.is_empty() {
        ui.label(theme::muted(help).size(12.5));
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The page

/// What the page shows under its title.
enum Mode {
    Mine,
    Join,
    Remote { server: String, address: String },
}

struct JoinForm {
    address: String,
    name: String,
    password: Secret,
    message: Option<(String, bool)>,
    busy: bool,
    focus: bool,
}

pub struct ChatPage {
    chat: Arc<Chat>,
    voice: Voice,
    remote: Remote,
    remote_events: Receiver<Event>,
    host_events: Receiver<Event>,
    mode: Mode,
    mine: View,
    theirs: Option<View>,
    panel: Option<SettingsPanel>,
    join: JoinForm,
    done: (Sender<Done>, Receiver<Done>),
    toasts: Toasts,
    ctx: egui::Context,
    was_locked: bool,
}

/// Folders next to the app where cloudflared or Mumble may have been put.
fn beside_app(name: &str) -> Vec<PathBuf> {
    std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| vec![dir.join(name)])).unwrap_or_default()
}

impl ChatPage {
    /// The chat kept in the data folder `dir`.
    pub fn new(ctx: &egui::Context, dir: &std::path::Path, protection: Protection) -> Self {
        let mut cloudflared = beside_app("cloudflared");
        cloudflared.push(dir.join("cloudflared"));
        let chat = Chat::open(dir.join("chat"), protection.clone(), cloudflared);
        let voice = Voice::new(dir.join("mumble"), protection.clone(), beside_app("mumble"));
        let (send, remote_events) = channel();
        let repaint = ctx.clone();
        let remote = Remote::new(dir.join("chat"), protection, move |event| {
            let _ = send.send(event);
            repaint.request_repaint();
        });
        let (send, host_events) = channel();
        let repaint = ctx.clone();
        chat.hub().subscribe(HOST, move |event| {
            let _ = send.send(event.clone());
            repaint.request_repaint();
        });
        let mine = View::new(Source::Host(chat.clone()), true, ctx);
        Self {
            chat,
            voice,
            remote,
            remote_events,
            host_events,
            mode: Mode::Mine,
            mine,
            theirs: None,
            panel: None,
            join: JoinForm {
                address: String::new(),
                name: String::new(),
                password: Secret::default(),
                message: None,
                busy: false,
                focus: false,
            },
            done: channel(),
            toasts: Toasts::default(),
            ctx: ctx.clone(),
            was_locked: false,
        }
    }

    /// Stops the servers and the internet link, and leaves a friend's server. Called when the app closes.
    pub fn shutdown(&self) {
        self.remote.leave();
        self.voice.stop();
        self.chat.shutdown();
    }

    /// True while something slow runs (for screenshots).
    pub fn busy(&self) -> bool {
        self.join.busy || self.panel.as_ref().is_some_and(|p| p.busy_server.is_some() || p.busy_link || p.busy_voice.is_some())
    }

    /// Opens the server settings (for `--chat settings`).
    pub fn open_settings(&mut self) {
        self.panel = Some(SettingsPanel::new(&self.chat, &self.voice));
    }

    /// Opens the join form (for `--chat join`).
    pub fn open_join(&mut self) {
        self.show_join(None);
    }

    /// Starts the server on its saved port, for this PC only, and opens the settings (for `--chat live`).
    pub fn start_for_test(&mut self) {
        let port = i64::from(self.chat.settings().port);
        if let Err(err) = self.chat.start_server(port, false, false) {
            eprintln!("could not start the chat server: {err}");
        }
        self.open_settings();
    }

    /// Takes in events and finished work. Called every frame, also while the app is locked; after unlocking, the
    /// chat loads everything again, as the original does.
    pub fn poll(&mut self, locked: bool) {
        let host: Vec<Event> = self.host_events.try_iter().collect();
        self.mine.poll(host);
        let mut theirs = Vec::new();
        for event in self.remote_events.try_iter().collect::<Vec<_>>() {
            match event {
                Event::Ended { notice } => {
                    if matches!(self.mode, Mode::Remote { .. }) {
                        self.back_to_mine();
                        self.toasts.add(notice, false);
                    }
                }
                other => theirs.push(other),
            }
        }
        if let Some(view) = &mut self.theirs {
            view.poll(theirs);
        }
        while let Ok(done) = self.done.1.try_recv() {
            self.finished(done);
        }
        if self.was_locked && !locked {
            self.mine.resync();
            if let Some(view) = &mut self.theirs {
                view.resync();
            }
        }
        self.was_locked = locked;
    }

    fn back_to_mine(&mut self) {
        self.theirs = None;
        self.mode = Mode::Mine;
        self.mine.to_bottom = true;
    }

    fn show_join(&mut self, notice: Option<String>) {
        let status = self.remote.status();
        self.theirs = None;
        self.mode = Mode::Join;
        self.join.address = status.address;
        self.join.name = status.name;
        self.join.password.clear();
        self.join.message = notice.map(|n| (n, true));
        self.join.busy = false;
        self.join.focus = true;
    }

    /// Runs slow work on a thread; its result comes back through `poll`.
    fn background(&self, work: impl FnOnce() -> Done + Send + 'static) {
        let (send, ctx) = (self.done.0.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = send.send(work());
            ctx.request_repaint();
        });
    }

    fn finished(&mut self, done: Done) {
        match done {
            Done::Joined(result) => {
                self.join.busy = false;
                match result {
                    Ok(server) => {
                        let address = self.remote.status().address;
                        self.mode = Mode::Remote { server, address };
                        self.theirs = Some(View::new(Source::Remote(self.remote.clone()), false, &self.ctx));
                        self.join.password.clear();
                    }
                    Err(err) => self.join.message = Some((err, true)),
                }
            }
            Done::Server(result, starting) => {
                let Some(panel) = &mut self.panel else { return };
                panel.busy_server = None;
                match result {
                    Ok(settings) => {
                        panel.settings = settings;
                        panel.note = Some((if starting { "Server started." } else { "Server stopped." }.to_owned(), false));
                    }
                    Err(err) => panel.note = Some((err, true)),
                }
                panel.refresh(&self.chat, &self.voice);
            }
            Done::Link(settings) => {
                if let Some(panel) = &mut self.panel {
                    panel.busy_link = false;
                    panel.settings = settings;
                }
            }
            Done::Voice(result) => {
                let Some(panel) = &mut self.panel else { return };
                panel.busy_voice = None;
                panel.voice_note = Some(match result {
                    Ok(text) => (text, false),
                    Err(err) => (err, true),
                });
                panel.refresh(&self.chat, &self.voice);
                panel.fields.owner_password.clear();
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.picked();
        theme::title(ui, "Beta Chat/VoiceChat");
        ui.label(theme::muted(
            "A chat server like Discord that runs from this PC. Start it from Settings, then friends can join from a web browser or from \
             their own copy of this app (Join a friend\u{2019}s server).",
        ));
        ui.add_space(8.0);
        // The bar above the chat: join someone else's server, or leave it.
        let mut leave = false;
        let mut join = false;
        ui.horizontal(|ui| match &self.mode {
            Mode::Remote { server, address } => {
                pill(ui, &format!("Connected to {server} \u{b7} {address}"), true);
                if ui.button("Leave server").clicked() {
                    leave = true;
                }
            }
            Mode::Join => {}
            Mode::Mine => {
                if ui.button("Join a friend\u{2019}s server").clicked() {
                    join = true;
                }
            }
        });
        if leave {
            self.remote.leave();
            self.back_to_mine();
        }
        if join {
            self.show_join(None);
        }
        ui.add_space(8.0);

        match self.mode {
            Mode::Join => self.join_form(ui),
            Mode::Remote { .. } => {
                if let Some(view) = &mut self.theirs {
                    view.show(ui, false, |_| {});
                }
            }
            Mode::Mine => {
                if ui.input(|i| i.key_pressed(Key::Escape)) && self.panel.is_some() {
                    self.panel = None;
                }
                if let Some(panel) = &mut self.panel
                    && panel.refreshed.elapsed() >= REFRESH_EVERY
                {
                    panel.refresh(&self.chat, &self.voice);
                }
                let open = self.panel.is_some();
                let (chat, voice, done, ctx) = (self.chat.clone(), self.voice.clone(), self.done.0.clone(), self.ctx.clone());
                let channels = self.mine.channels.clone();
                let mut toast = None;
                let panel = &mut self.panel;
                let action = self.mine.show(ui, open, |ui| {
                    if let Some(panel) = panel {
                        toast = settings_panel(ui, panel, &chat, &voice, &channels, &done, &ctx);
                    }
                });
                if let Some(text) = toast {
                    self.toasts.add(text.0, text.1);
                }
                if self.panel.is_some() {
                    self.ctx.request_repaint_after(REFRESH_EVERY);
                }
                match action {
                    Some(ViewAction::Settings) => {
                        self.panel = if self.panel.is_some() { None } else { Some(SettingsPanel::new(&self.chat, &self.voice)) };
                    }
                    Some(ViewAction::AddChannel(name)) => match self.chat.hub().add_channel(&name, "") {
                        Ok(id) => {
                            self.mine.adding = None;
                            self.mine.want = Some(id);
                        }
                        Err(err) => self.mine.say(err.message, false),
                    },
                    Some(ViewAction::Kick(uid)) => {
                        if let Err(err) = self.chat.hub().kick(&uid) {
                            self.mine.say(err.message, false);
                        }
                    }
                    None => {}
                }
            }
        }
        self.toasts.show(ui.ctx());
    }

    /// A file chosen in a picker opened from the settings panel.
    fn picked(&mut self) {
        let Some(panel) = &mut self.panel else { return };
        let Some((pick, pending)) = &panel.picking else { return };
        let Some(answer) = pending.poll() else { return };
        let pick = *pick;
        panel.picking = None;
        let Some(file) = answer else { return };
        match pick {
            Pick::Tunnel => match self.chat.pick_tunnel(&file) {
                Ok(settings) => {
                    panel.settings = settings;
                    panel.note = Some(("cloudflared found.".to_owned(), false));
                }
                Err(err) => panel.note = Some((err, true)),
            },
            Pick::Mumble(kind) => {
                panel.voice_note = self.voice.pick(kind, &file).err().map(|e| (e, true));
                panel.refresh(&self.chat, &self.voice);
            }
        }
    }

    fn join_form(&mut self, ui: &mut Ui) {
        let mut go = false;
        let mut cancel = false;
        theme::card().show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(520.0));
            card_title(ui, "Join a friend\u{2019}s server");
            ui.label(theme::muted(
                "Paste the address your friend copied from their chat\u{2019}s Server settings. It looks like http://192.168.1.5:7878 on the \
                 same network or a VPN, or https://\u{2026}.trycloudflare.com for their internet link.",
            ));
            let busy = self.join.busy;
            field_label(ui, "Server address", "");
            let address = ui.add_enabled(!busy, TextEdit::singleline(&mut self.join.address).char_limit(200).desired_width(f32::INFINITY));
            field_label(ui, "Your name in their chat", "");
            let name = ui.add_enabled(!busy, TextEdit::singleline(&mut self.join.name).char_limit(24).desired_width(f32::INFINITY));
            field_label(ui, "Server password (if they set one)", "");
            let password = self.join.password.edit(ui, "Password", !busy);
            if std::mem::take(&mut self.join.focus) {
                if self.join.address.is_empty() {
                    address.request_focus();
                } else if self.join.name.is_empty() {
                    name.request_focus();
                } else {
                    password.request_focus();
                }
            }
            let entered = [&address, &name, &password].iter().any(|r| r.lost_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = if busy { "Connecting\u{2026}" } else { "Join" };
                if ui.add_enabled(!busy, theme::primary_button(label)).clicked() || (entered && !busy) {
                    go = true;
                }
                if ui.add_enabled(!busy, Button::new("Cancel")).clicked() {
                    cancel = true;
                }
            });
            note(ui, &self.join.message);
        });
        if cancel {
            self.mode = Mode::Mine;
        }
        if go {
            self.join.busy = true;
            self.join.message = None;
            let (remote, address, name) = (self.remote.clone(), self.join.address.clone(), self.join.name.clone());
            let password = self.join.password.take();
            self.background(move || Done::Joined(remote.join(&address, &name, &password).map_err(|e| e.message)));
        }
    }
}

/// The host's settings: the server and its internet link, voice, names and channels. Returns a toast to show.
fn settings_panel(
    ui: &mut Ui,
    panel: &mut SettingsPanel,
    chat: &Arc<Chat>,
    voice: &Voice,
    channels: &[Channel],
    done: &Sender<Done>,
    ctx: &egui::Context,
) -> Option<(String, bool)> {
    let mut toast = None;
    let run = |work: Box<dyn FnOnce() -> Done + Send>| {
        let (send, ctx) = (done.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = send.send(work());
            ctx.request_repaint();
        });
    };
    ui.set_width(ui.available_width());
    card_title(ui, "Server settings");

    // --- Host this chat
    theme::inset().show(ui, |ui| {
        ui.set_width(ui.available_width());
        card_title(ui, "Host this chat");
        let s = panel.settings.clone();
        let running = s.server.running;
        let status = if running { format!("Running on port {} \u{b7} {} connected", s.server.port, s.server.connected) } else { "Stopped".to_owned() };
        pill(ui, &status, running);
        if running {
            match s.tunnel.state {
                tunnel::State::On => {
                    field_label(ui, "Internet link", "Send this address and the join password to friends anywhere. It changes the next time you open the link.");
                    if url_row(ui, &s.tunnel.url) {
                        panel.note = Some((format!("Copied {}", s.tunnel.url), false));
                    }
                    if ui.add_enabled(!panel.busy_link, Button::new("Close internet link")).clicked() {
                        panel.settings = chat.stop_link();
                        panel.note = Some(("Internet link closed.".to_owned(), false));
                    }
                }
                tunnel::State::Starting => {
                    ui.label(theme::muted("Creating the internet link\u{2026} this can take up to 30 seconds."));
                }
                tunnel::State::Off | tunnel::State::Error => {
                    if s.tunnel.state == tunnel::State::Error {
                        ui.label(RichText::new(&s.tunnel.error).size(13.0).color(theme::pal().warn));
                    }
                    let label = if panel.busy_link { "Creating\u{2026}" } else { "Create internet link" };
                    if ui.add_enabled(!panel.busy_link, Button::new(label)).clicked() {
                        panel.busy_link = true;
                        let chat = chat.clone();
                        run(Box::new(move || Done::Link(chat.start_link())));
                    }
                }
            }
            field_label(ui, "On this network", "");
            for url in &s.server.urls {
                if url_row(ui, url) {
                    panel.note = Some((format!("Copied {url}"), false));
                }
            }
            if !s.server.lan {
                ui.label(theme::muted(
                    "Only this PC can use these addresses right now. Tick \u{201c}Let other devices on my network connect\u{201d} and restart \
                     to let your home network in.",
                ));
            } else if !s.has_password {
                ui.label(RichText::new("Anyone on your network who opens an address above can join. Set a join password below.").color(theme::pal().warn));
            }
        }
        ui.add_space(6.0);
        let busy = panel.busy_server.is_some();
        ui.add_enabled_ui(!running && !busy, |ui| {
            ui.horizontal(|ui| {
                ui.label("Port");
                ui.add(TextEdit::singleline(&mut panel.fields.port).desired_width(70.0).char_limit(5));
                ui.add(Checkbox::new(&mut panel.fields.lan, "Let other devices on my network connect"));
            });
            ui.add(Checkbox::new(&mut panel.fields.link, "Let friends join over the internet (internet link)"));
        });
        let label = match panel.busy_server {
            Some(text) => text,
            None if running => "Stop server",
            None => "Start server",
        };
        let button = if running { theme::danger_button(label) } else { theme::primary_button(label) };
        if ui.add_enabled(!busy, button).clicked() {
            if running {
                panel.busy_server = Some("Stopping\u{2026}");
                let chat = chat.clone();
                run(Box::new(move || Done::Server(Ok(chat.stop_server()), false)));
            } else {
                let port = panel.fields.port.trim().parse::<i64>().unwrap_or(-1);
                let (lan, link) = (panel.fields.lan, panel.fields.link);
                panel.busy_server = Some(if link { "Starting (up to 45 s)\u{2026}" } else { "Starting\u{2026}" });
                let chat = chat.clone();
                run(Box::new(move || Done::Server(chat.start_server(port, lan, link), true)));
            }
        }
        note(ui, &panel.note);

        egui::CollapsingHeader::new("Set up the internet link (one time)").id_salt("chat-link-setup").default_open(s.tunnel_bin.is_none() && s.tunnel_wanted).show(ui, |ui| {
            ui.label(theme::muted(
                "The internet link needs no router settings. It uses Cloudflare\u{2019}s free tunnel program, cloudflared, which you provide \
                 (the app does not download anything itself).",
            ));
            ui.horizontal_wrapped(|ui| {
                ui.label("1. Download cloudflared-windows-amd64.exe from");
                ui.hyperlink_to("Cloudflare\u{2019}s releases page", CLOUDFLARED_RELEASES);
                ui.label(". No account is needed.");
            });
            ui.label("2. Press Choose cloudflared\u{2026} and pick that file. (Or put it in a folder named cloudflared next to the app.)");
            ui.label("3. Set a join password below, tick the internet link box and press Start server.");
            ui.horizontal(|ui| {
                if ui.add_enabled(panel.picking.is_none(), Button::new("Choose cloudflared\u{2026}")).clicked() {
                    let pending = Pending::open(ui.ctx(), |dialog| dialog.set_title("Choose cloudflared").add_filter("cloudflared", &["exe"]).pick_file());
                    panel.picking = Some((Pick::Tunnel, pending));
                }
                let found = s.tunnel_bin.as_ref().map_or_else(|| "Not found yet.".to_owned(), |b| format!("Found: {}", b.display()));
                ui.label(theme::muted(found).size(12.5));
            });
            ui.label(theme::muted(
                "Good to know: the link needs the join password, and its address is new each time. Messages travel through Cloudflare\u{2019}s \
                 network (encrypted to Cloudflare, but not end-to-end encrypted). Free quick links have no uptime guarantee, so close the \
                 link when you are done. Without the internet link the server is plain HTTP, so use it on your home network or a VPN such \
                 as Tailscale, and do not forward its port on your router.",
            ));
        });

        field_label(
            ui,
            "Join password",
            if s.has_password {
                "A password is set. People need it to join."
            } else {
                "No password is set. Anyone who can reach the address can join (the internet link needs one)."
            },
        );
        ui.horizontal(|ui| {
            ui.set_max_width(ui.available_width().min(520.0));
            panel.fields.password.edit(ui, if s.has_password { "New password" } else { "Choose a password" }, true);
        });
        ui.horizontal(|ui| {
            if ui.button("Save password").clicked() {
                let password = panel.fields.password.take();
                panel.note = Some(if password.is_empty() {
                    ("Type a password first.".to_owned(), true)
                } else {
                    match chat.set_password(&password) {
                        Ok(()) => ("Password saved. People who already joined stay signed in.".to_owned(), false),
                        Err(err) => (err.message, true),
                    }
                });
                panel.settings = chat.settings();
            }
            if s.has_password && ui.button("Remove").clicked() {
                panel.note = Some(match chat.set_password("") {
                    Ok(()) => ("Password removed.".to_owned(), false),
                    Err(err) => (err.message, true),
                });
                panel.settings = chat.settings();
            }
        });
    });
    ui.add_space(10.0);

    // --- Voice
    theme::inset().show(ui, |ui| {
        ui.set_width(ui.available_width());
        card_title(ui, "Voice chat (Mumble)");
        ui.horizontal_wrapped(|ui| {
            ui.hyperlink_to("Mumble", MUMBLE_SITE);
            ui.label(theme::muted("is a free voice chat program. It opens in its own window and talks to a voice server that this app can run on your PC."));
        });
        let vs = panel.voice.clone();
        let running = vs.running;
        pill(ui, &if running { format!("Voice server running on port {}", vs.port) } else { "Voice server stopped".to_owned() }, running);
        if !vs.error.is_empty() {
            ui.label(RichText::new(&vs.error).size(13.0).color(theme::pal().warn));
        }
        if running {
            field_label(ui, "Friends on your network join with", "");
            if vs.urls.is_empty() {
                ui.label(theme::muted(
                    "Only this PC can join right now. Tick \u{201c}Let other devices on my network connect\u{201d} below and restart the voice server.",
                ));
            }
            for url in &vs.urls {
                if url_row(ui, url) {
                    panel.voice_note = Some((format!("Copied {url}"), false));
                }
            }
            if vs.lan && !vs.has_password {
                ui.label(RichText::new("Anyone on your network can join. Set a voice password below.").color(theme::pal().warn));
            }
        }
        let busy = panel.busy_voice.is_some();
        ui.add_space(6.0);
        ui.add_enabled_ui(!running && !busy, |ui| {
            ui.horizontal(|ui| {
                ui.label("Port");
                ui.add(TextEdit::singleline(&mut panel.fields.voice_port).desired_width(70.0).char_limit(5));
                ui.add(Checkbox::new(&mut panel.fields.voice_lan, "Let other devices on my network connect"));
            });
        });
        ui.horizontal(|ui| {
            let label = match panel.busy_voice {
                Some(text) if text.starts_with("Start") || text.starts_with("Stop") => text,
                _ if running => "Stop voice server",
                _ => "Start voice server",
            };
            let button = if running { theme::danger_button(label) } else { theme::primary_button(label) };
            if ui.add_enabled(!busy && (running || vs.server.is_some()), button).clicked() {
                if running {
                    voice.stop();
                    panel.voice_note = Some(("Voice server stopped.".to_owned(), false));
                    panel.refresh(chat, voice);
                } else {
                    let port = panel.fields.voice_port.trim().parse::<i64>().unwrap_or(-1);
                    let lan = panel.fields.voice_lan;
                    let password = panel.fields.voice_password.take();
                    panel.busy_voice = Some("Starting\u{2026}");
                    let voice = voice.clone();
                    run(Box::new(move || Done::Voice(voice.start(port, lan, &password).map(|()| "Voice server started.".to_owned()))));
                }
            }
            let open = if running { "Open Mumble and join" } else { "Open Mumble" };
            if ui.add_enabled(!busy && vs.client.is_some(), Button::new(open)).clicked() {
                let name = panel.settings.host_name.clone();
                panel.voice_note = Some(match voice.open(&name) {
                    Ok(()) if running => ("Mumble is opening. If it asks, enter the voice password.".to_owned(), false),
                    Ok(()) => ("Mumble is opening.".to_owned(), false),
                    Err(err) => (err, true),
                });
            }
        });
        note(ui, &panel.voice_note);

        field_label(ui, "Voice password", if vs.has_password { "A password is set. People need it to join." } else { "No password is set." });
        ui.horizontal(|ui| {
            ui.set_max_width(ui.available_width().min(520.0));
            panel.fields.voice_password.edit(ui, if vs.has_password { "New password" } else { "Choose a password" }, !running);
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(!running, Button::new("Save voice password")).clicked() {
                let password = panel.fields.voice_password.take();
                panel.voice_note = Some(if password.is_empty() {
                    ("Type a password first.".to_owned(), true)
                } else {
                    match voice.set_password(&password) {
                        Ok(()) => ("Voice password saved.".to_owned(), false),
                        Err(err) => (err, true),
                    }
                });
                panel.refresh(chat, voice);
            }
            if vs.has_password && ui.add_enabled(!running, Button::new("Remove")).clicked() {
                panel.voice_note = Some(match voice.set_password("") {
                    Ok(()) => ("Voice password removed.".to_owned(), false),
                    Err(err) => (err, true),
                });
                panel.refresh(chat, voice);
            }
        });

        field_label(
            ui,
            "Owner password",
            "This is for Mumble\u{2019}s built-in owner account, named SuperUser. Set it once, then use \u{201c}Open as owner\u{201d} to add channels \
             and make your own account an admin. Stop the voice server first to set it.",
        );
        ui.horizontal(|ui| {
            ui.set_max_width(ui.available_width().min(520.0));
            panel.fields.owner_password.edit(ui, "Choose an owner password", !running && !busy);
        });
        ui.horizontal(|ui| {
            let label = if panel.busy_voice == Some("Setting\u{2026}") { "Setting\u{2026}" } else { "Set owner password" };
            if ui.add_enabled(!running && !busy && vs.server.is_some(), Button::new(label)).clicked() {
                let password = panel.fields.owner_password.take();
                if password.is_empty() {
                    panel.voice_note = Some(("Type an owner password first.".to_owned(), true));
                } else {
                    panel.busy_voice = Some("Setting\u{2026}");
                    let voice = voice.clone();
                    run(Box::new(move || {
                        Done::Voice(voice.set_owner_password(&password).map(|()| "Owner password set. Start the voice server, then press Open as owner.".to_owned()))
                    }));
                }
            }
            if ui.add_enabled(running && vs.client.is_some(), Button::new("Open as owner")).clicked() {
                panel.voice_note = Some(match voice.open("SuperUser") {
                    Ok(()) => ("Mumble is opening as SuperUser. Enter the owner password when it asks.".to_owned(), false),
                    Err(err) => (err, true),
                });
            }
        });

        egui::CollapsingHeader::new("Set up Mumble (one time)")
            .id_salt("chat-mumble-setup")
            .default_open(vs.client.is_none() || vs.server.is_none())
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::muted("The app does not download Mumble for you. Get the Windows installer from"));
                    ui.hyperlink_to("mumble.info/downloads", MUMBLE_DOWNLOADS);
                    ui.label(theme::muted("and install it. Make sure the server part (mumble-server) is included."));
                });
                ui.label(theme::muted(
                    "The app looks in Mumble\u{2019}s normal install folder and in a folder named mumble next to the app. If it cannot find a file, choose it here.",
                ));
                for kind in [Kind::Client, Kind::Server] {
                    ui.horizontal(|ui| {
                        let found = if kind == Kind::Client { &vs.client } else { &vs.server };
                        if ui.add_enabled(panel.picking.is_none(), Button::new(format!("Choose {}\u{2026}", kind.file_name()))).clicked() {
                            let title = format!("Choose {}", kind.file_name());
                            let pending = Pending::open(ui.ctx(), move |dialog| dialog.set_title(title).add_filter("Mumble", &["exe"]).pick_file());
                            panel.picking = Some((Pick::Mumble(kind), pending));
                        }
                        let text = found.as_ref().map_or_else(|| "Not found yet.".to_owned(), |f| format!("Found: {}", f.display()));
                        ui.label(theme::muted(text).size(12.5));
                    });
                }
                ui.label(theme::muted(
                    "Good to know: the chat\u{2019}s internet link cannot carry voice. Friends outside your home need a VPN such as Tailscale \
                     (everyone installs it, then joins using your Tailscale address), or you can forward the port (TCP and UDP) on your router \
                     with a voice password set. The first time the server starts, Windows may ask to allow it through the firewall. The \
                     password is saved on this PC in plain text, because Mumble\u{2019}s server needs it that way.",
                ));
            });
    });
    ui.add_space(10.0);

    // --- Names
    theme::inset().show(ui, |ui| {
        ui.set_width(ui.available_width());
        card_title(ui, "Names");
        field_label(ui, "Server name", "");
        ui.add(TextEdit::singleline(&mut panel.fields.server_name).char_limit(40).desired_width(320.0));
        field_label(ui, "Your name in chat", "");
        ui.add(TextEdit::singleline(&mut panel.fields.host_name).char_limit(24).desired_width(320.0));
        ui.add_space(6.0);
        if ui.add(theme::primary_button("Save names")).clicked() {
            toast = Some(match chat.set_names(&panel.fields.server_name, &panel.fields.host_name) {
                Ok(()) => ("Names saved".to_owned(), true),
                Err(err) => (err.message, false),
            });
            panel.settings = chat.settings();
            panel.fields.server_name = panel.settings.server_name.clone();
            panel.fields.host_name = panel.settings.host_name.clone();
        }
    });
    ui.add_space(10.0);

    // --- Channels
    theme::inset().show(ui, |ui| {
        ui.set_width(ui.available_width());
        card_title(ui, "Channels");
        panel.fields.channels.retain(|id, _| channels.iter().any(|c| &c.id == id));
        let only_one = channels.len() < 2;
        for c in channels {
            let entry = panel.fields.channels.entry(c.id.clone()).or_insert_with(|| (c.name.clone(), c.topic.clone()));
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut entry.0).char_limit(32).desired_width(150.0));
                ui.add(
                    TextEdit::singleline(&mut entry.1)
                        .char_limit(120)
                        .hint_text("Topic")
                        .desired_width((ui.available_width() - 150.0).max(80.0)),
                );
                if ui.button("Save").clicked() {
                    toast = Some(match chat.hub().edit_channel(&c.id, Some(&entry.0), Some(&entry.1)) {
                        Ok(()) => ("Channel saved".to_owned(), true),
                        Err(err) => (err.message, false),
                    });
                    // Show the name as it was saved (letters, digits and dashes).
                    if let Some(saved) = chat.hub().channels().iter().find(|x| x.id == c.id) {
                        *entry = (saved.name.clone(), saved.topic.clone());
                    }
                }
                let key = Id::unique(("chat-cdel", c.id.as_str()));
                let armed_at: Option<Instant> = ui.data(|d| d.get_temp(key));
                let armed = armed_at.is_some_and(|t| t.elapsed() <= CONFIRM_TIME);
                let label = if armed { "Sure?" } else { "Delete" };
                if ui.add_enabled(!only_one, theme::danger_button(label)).clicked() {
                    if armed {
                        ui.data_mut(|d| d.remove::<Instant>(key));
                        if let Err(err) = chat.hub().delete_channel(&c.id) {
                            toast = Some((err.message, false));
                        }
                    } else {
                        ui.data_mut(|d| d.insert_temp(key, Instant::now()));
                        ui.ctx().request_repaint_after(CONFIRM_TIME);
                    }
                }
            });
        }
        ui.label(theme::muted(
            "Deleting a channel also deletes its messages. Add channels with the + button above the channel list. The last 500 messages \
             of each channel are saved on this PC, so they are still here when you start the server again, even with a new internet link.",
        ));
    });
    toast
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn links_are_found_in_messages() {
        assert_eq!(linkify("see https://example.com/x. ok"), vec![(false, "see "), (true, "https://example.com/x"), (false, ". ok")]);
        assert_eq!(linkify("plain"), vec![(false, "plain")]);
        assert_eq!(linkify("http:// nothing"), vec![(false, "http:// nothing")]);
        assert_eq!(linkify("(https://a.b/c)"), vec![(false, "("), (true, "https://a.b/c"), (false, ")")]);
    }

    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("zu-chat-ui-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn harness_sized(dir: &std::path::Path, height: f32) -> Harness<'static, ChatPage> {
        let ctx = egui::Context::default();
        let page = ChatPage::new(&ctx, dir, Protection::none());
        let mut harness = Harness::builder()
            .with_size([1200.0, height])
            .with_accessibility_check(false)
            .with_context_setup(theme::install)
            .build_ui_state(
                |ui, page: &mut ChatPage| {
                    page.poll(false);
                    page.show(ui);
                },
                page,
            );
        harness.run_steps(4);
        harness
    }

    fn harness(dir: &std::path::Path) -> Harness<'static, ChatPage> {
        harness_sized(dir, 800.0)
    }

    #[test]
    fn the_host_sees_the_default_channels_and_can_send_a_message() {
        let sandbox = Sandbox::new("send");
        let mut harness = harness(&sandbox.0);
        harness.get_by_label("Hosting this server");
        harness.get_by_label("Welcome to #general");
        harness.get_by_role(egui::accesskit::Role::MultilineTextInput).type_text("hello from the test");
        harness.run_steps(2);
        harness.get_by_label("Send").click();
        harness.run_steps(4);
        harness.get_by_label("hello from the test");
        assert_eq!(harness.state().chat.hub().channel_messages("general")[0].text, "hello from the test");
        assert!(harness.state().mine.composer.is_empty());
    }

    #[test]
    fn messages_from_others_arrive_and_count_as_unread_in_other_channels() {
        let sandbox = Sandbox::new("unread");
        let mut harness = harness(&sandbox.0);
        let joined = harness
            .state()
            .chat
            .hub()
            .join(&zanes_utilities::chat::hub::JoinRequest { name: "Guest".to_owned(), ..Default::default() }, "x")
            .unwrap();
        harness.state().chat.hub().send(&joined.me.id, "general", "hi host").unwrap();
        harness.state().chat.hub().send(&joined.me.id, "off-topic", "over here").unwrap();
        harness.run_steps(4);
        harness.get_by_label("hi host");
        assert_eq!(harness.state().mine.unread.get("off-topic"), Some(&1));
        assert!(harness.state().mine.members.iter().any(|m| m.name == "Guest"));
    }

    #[test]
    fn the_settings_panel_opens_and_names_can_be_saved() {
        let sandbox = Sandbox::new("settings");
        let mut harness = harness_sized(&sandbox.0, 2600.0);
        harness.get_by_label("Settings").click();
        harness.run_steps(3);
        harness.get_by_label("Host this chat");
        harness.get_by_label("Voice chat (Mumble)");
        harness.state_mut().panel.as_mut().unwrap().fields.server_name = "Test Hall".to_owned();
        harness.get_by_label("Save names").click();
        harness.run_steps(3);
        assert_eq!(harness.state().chat.settings().server_name, "Test Hall");
        assert_eq!(harness.state().mine.server_name, "Test Hall", "the view heard the change");
    }

    #[test]
    fn joining_needs_an_address() {
        let sandbox = Sandbox::new("join");
        let mut harness = harness(&sandbox.0);
        harness.get_by_label("Join a friend\u{2019}s server").click();
        harness.run_steps(2);
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Join").click();
        // The click is handled on the next frame; the join then runs on its own thread.
        harness.run_steps(1);
        assert!(harness.state().join.busy);
        let deadline = Instant::now() + Duration::from_secs(5);
        while harness.state().join.busy && Instant::now() < deadline {
            harness.run_steps(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        harness.run_steps(2);
        harness.get_by_label("Type the server address first.");
        harness.get_by_label("Cancel").click();
        harness.run_steps(2);
        assert!(matches!(harness.state().mode, Mode::Mine));
    }
}
