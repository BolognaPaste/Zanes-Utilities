//! How the app looks. Two skins share the same building blocks (cards, tags, code blocks, buttons):
//!
//! - **Cyberdeck**: mint and violet on midnight blue, a twilight city, an animated backdrop that reacts to the
//!   pointer and to clicks, titles that decode into place.
//! - **Bridge**: the starship look of the Electron app (cyber.css): ice blue on navy with a still starfield.

mod backdrop;
pub mod icons;
mod skyline;
pub use skyline::harbor;
pub mod fx;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub use backdrop::paint_backdrop;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Frame, Layout, Margin, Painter,
    Rect, Response, RichText, Sense, Shadow, Stroke, StrokeKind, TextStyle, Ui, pos2, vec2,
};
use zanes_utilities::settings::{Appearance, Skin};

/// The colours and corner sizes of one skin.
pub struct Palette {
    pub bg: Color32,
    pub fg: Color32,
    pub muted: Color32,
    pub border: Color32,
    pub code_bg: Color32,
    pub code_fg: Color32,
    /// The main highlight: links, selection, the active page.
    pub accent: Color32,
    /// The second highlight.
    pub alt: Color32,
    pub warn: Color32,
    pub ok: Color32,
    pub bad: Color32,
    /// Text on a button filled with the accent or the bad colour.
    pub on_accent: Color32,
    /// Card fill, slightly see-through so the backdrop shows.
    pub glass: Color32,
    pub glass_hi: Color32,
    /// Nested boxes inside a card.
    pub inset: Color32,
    /// The navigation rail.
    pub rail: Color32,
    /// Dialogs.
    pub window: Color32,
    pub widget: Color32,
    pub widget_hover: Color32,
    pub widget_active: Color32,
    pub radius_card: u8,
    pub radius_inset: u8,
    pub radius_widget: u8,
    pub radius_tag: u8,
}

const BRIDGE: Palette = Palette {
    bg: Color32::from_rgb(0x06, 0x0b, 0x18),
    fg: Color32::from_rgb(0xe4, 0xef, 0xff),
    muted: Color32::from_rgb(0x8b, 0x9d, 0xbc),
    border: Color32::from_rgb(0x1c, 0x2c, 0x4c),
    code_bg: Color32::from_rgb(0x07, 0x0e, 0x1e),
    code_fg: Color32::from_rgb(0xc9, 0xdc, 0xf8),
    accent: Color32::from_rgb(0x7c, 0xe8, 0xff),
    alt: Color32::from_rgb(0x9d, 0x8b, 0xff),
    warn: Color32::from_rgb(0xff, 0xb5, 0x47),
    ok: Color32::from_rgb(0x5c, 0xff, 0xb0),
    bad: Color32::from_rgb(0xff, 0x5c, 0x7a),
    on_accent: Color32::from_rgb(0x04, 0x12, 0x20),
    glass: Color32::from_rgba_premultiplied(11, 20, 40, 232),
    glass_hi: Color32::from_rgba_premultiplied(20, 36, 70, 238),
    inset: Color32::from_rgba_premultiplied(8, 15, 31, 215),
    rail: Color32::from_rgba_premultiplied(5, 9, 20, 205),
    window: Color32::from_rgb(0x0b, 0x14, 0x28),
    widget: Color32::from_rgb(0x12, 0x20, 0x3e),
    widget_hover: Color32::from_rgb(0x1a, 0x30, 0x5c),
    widget_active: Color32::from_rgb(0x20, 0x3c, 0x72),
    radius_card: 14,
    radius_inset: 10,
    radius_widget: 9,
    radius_tag: 255,
};

const CYBERDECK: Palette = Palette {
    bg: Color32::from_rgb(0x09, 0x0f, 0x1d),
    fg: Color32::from_rgb(0xed, 0xf3, 0xff),
    muted: Color32::from_rgb(0xa2, 0xb1, 0xcd),
    border: Color32::from_rgb(0x27, 0x36, 0x50),
    code_bg: Color32::from_rgb(0x08, 0x0f, 0x1b),
    code_fg: Color32::from_rgb(0xbd, 0xee, 0xf4),
    accent: Color32::from_rgb(0x50, 0xf1, 0xdb),
    alt: Color32::from_rgb(0xb5, 0x9a, 0xff),
    warn: Color32::from_rgb(0xff, 0xcb, 0x73),
    ok: Color32::from_rgb(0x63, 0xef, 0xac),
    bad: Color32::from_rgb(0xff, 0x71, 0x8a),
    on_accent: Color32::from_rgb(0x07, 0x17, 0x1e),
    glass: Color32::from_rgba_premultiplied(13, 23, 40, 212),
    glass_hi: Color32::from_rgba_premultiplied(23, 39, 62, 233),
    inset: Color32::from_rgb(0x0c, 0x15, 0x26),
    rail: Color32::from_rgba_premultiplied(8, 15, 30, 211),
    window: Color32::from_rgb(0x11, 0x1c, 0x30),
    widget: Color32::from_rgb(0x19, 0x29, 0x42),
    widget_hover: Color32::from_rgb(0x24, 0x39, 0x56),
    widget_active: Color32::from_rgb(0x2b, 0x43, 0x61),
    radius_card: 12,
    radius_inset: 8,
    radius_widget: 7,
    radius_tag: 5,
};

/// Which entry of `Skin::ALL` is showing.
static SKIN: AtomicU8 = AtomicU8::new(0);
static ANIMATE: AtomicBool = AtomicBool::new(true);

pub fn skin() -> Skin {
    Skin::ALL[usize::from(SKIN.load(Ordering::Relaxed)) % Skin::ALL.len()]
}

/// True unless moving effects were switched off.
pub fn animated() -> bool {
    ANIMATE.load(Ordering::Relaxed)
}

fn deck() -> bool {
    skin() == Skin::Cyberdeck
}

/// The colours of the skin that is showing.
pub fn pal() -> &'static Palette {
    match skin() {
        Skin::Cyberdeck => &CYBERDECK,
        Skin::Bridge => &BRIDGE,
    }
}

/// Switches the skin and the animation setting. Takes effect from the next frame.
pub fn apply(ctx: &egui::Context, appearance: Appearance) {
    let index = Skin::ALL.iter().position(|skin| *skin == appearance.skin).unwrap_or(0);
    SKIN.store(index as u8, Ordering::Relaxed);
    ANIMATE.store(appearance.animate, Ordering::Relaxed);
    style(ctx);
    ctx.request_repaint();
}

/// The current skin and animation setting.
pub fn appearance() -> Appearance {
    Appearance { skin: skin(), animate: animated() }
}

/// The accent colour at a given strength (the Bridge theme uses 0.1, 0.22 and 0.45 for its rims).
pub fn rim(strength: f32) -> Color32 {
    pal().accent.gamma_multiply(strength)
}

/// The heading font (Bahnschrift, as in the Electron theme).
pub fn display() -> FontFamily {
    FontFamily::Name("display".into())
}

/// A semibold text font for titles inside cards.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

fn system_font(files: &[&str]) -> Option<Vec<u8>> {
    let dir = std::path::PathBuf::from(std::env::var_os("WINDIR")?).join("Fonts");
    files.iter().find_map(|f| std::fs::read(dir.join(f)).ok())
}

/// Installs the fonts and the style of the current skin. Missing system fonts fall back to egui's built-in ones.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut add = |key: &str, files: &[&str]| {
        let bytes = system_font(files)?;
        fonts.font_data.insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
        Some(key.to_owned())
    };
    let text = add("segoe", &["segoeui.ttf"]);
    let semibold = add("segoe-semibold", &["seguisb.ttf", "segoeuib.ttf"]);
    let heading = add("bahnschrift", &["bahnschrift.ttf"]);
    let mono = add("mono", &["CascadiaMono.ttf", "consola.ttf"]);

    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let with_fallback =
        |first: &[&Option<String>]| -> Vec<String> { first.iter().filter_map(|f| (*f).clone()).chain(fallback.iter().cloned()).collect() };
    fonts.families.insert(FontFamily::Proportional, with_fallback(&[&text]));
    fonts.families.insert(bold(), with_fallback(&[&semibold, &text]));
    fonts.families.insert(display(), with_fallback(&[&heading, &semibold, &text]));
    if let Some(mono) = mono {
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, mono);
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    style(ctx);
}

/// Sets egui's widget colours and sizes for the current skin.
fn style(ctx: &egui::Context) {
    let p = pal();
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(26.0, display())),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(14.0, 7.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.scroll.bar_width = 9.0;
        // Text is for reading, not selecting, unless a widget opts in (evidence and code blocks do).
        style.interaction.selectable_labels = false;

        let v = &mut style.visuals;
        v.dark_mode = true;
        v.override_text_color = Some(p.fg);
        v.panel_fill = p.bg;
        v.window_fill = p.window;
        v.window_stroke = Stroke::new(1.0, rim(0.3));
        v.window_corner_radius = CornerRadius::same(p.radius_card);
        v.extreme_bg_color = p.code_bg;
        v.faint_bg_color = p.widget.gamma_multiply(0.5);
        v.code_bg_color = p.code_bg;
        v.hyperlink_color = p.accent;
        v.selection.bg_fill = p.accent.gamma_multiply(0.28);
        v.selection.stroke = Stroke::new(1.0, p.accent);
        let radius = CornerRadius::same(p.radius_widget);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
        w.noninteractive.fg_stroke = Stroke::new(1.0, p.fg);
        w.noninteractive.corner_radius = radius;
        for (state, fill, rim_strength, text) in [
            (&mut w.inactive, p.widget, 0.25, p.fg),
            (&mut w.hovered, p.widget_hover, 0.65, Color32::WHITE),
            (&mut w.active, p.widget_active, 1.0, Color32::WHITE),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, rim(rim_strength));
            state.fg_stroke = Stroke::new(1.0, text);
            state.corner_radius = radius;
        }
        w.open = w.hovered;
    });
}

// ---------------------------------------------------------------------------------------------------------------------
// Building blocks

/// A glass card with an accent rim. On the Cyberdeck it also glows faintly.
pub fn card() -> Frame {
    let p = pal();
    let frame = Frame::new()
        .fill(p.glass)
        .stroke(Stroke::new(1.0, if deck() { p.border } else { rim(0.22) }))
        .corner_radius(CornerRadius::same(p.radius_card))
        .inner_margin(Margin::same(18));
    if deck() { frame.shadow(Shadow { offset: [0, 5], blur: 14, spread: 0, color: Color32::from_black_alpha(42) }) } else { frame }
}

/// A quieter card for content nested inside a page.
pub fn inset() -> Frame {
    let p = pal();
    Frame::new()
        .fill(p.inset)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(p.radius_inset))
        .inner_margin(Margin::same(12))
}

/// Page title in the display font. On the Cyberdeck it decodes into place and has a blinking cursor.
pub fn title(ui: &mut Ui, text: &str) {
    let p = pal();
    let shown = fx::decode(ui, "page-title", text);
    ui.horizontal(|ui| {
        ui.label(RichText::new(shown).font(FontId::new(28.0, display())).color(p.fg));
        if deck() {
            let (rect, _) = ui.allocate_exact_size(vec2(14.0, 30.0), Sense::hover());
            let intensity = 0.38 + 0.6 * fx::wave(ui, 2.1);
            let block = Rect::from_min_size(rect.left_top() + vec2(0.0, 6.0), vec2(4.0, 20.0));
            ui.painter().rect_filled(block, 2.0, p.accent.gamma_multiply(intensity));
        }
    });
}

/// Section heading inside a page.
pub fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).font(FontId::new(18.0, display())).color(pal().fg));
}

/// Small upper-case label above a group. On the Cyberdeck it reads like a code comment.
pub fn section(ui: &mut Ui, text: &str) {
    let p = pal();
    if deck() {
        ui.label(
            RichText::new(text.to_uppercase()).font(FontId::new(11.0, FontFamily::Monospace)).color(p.muted).extra_letter_spacing(1.4),
        );
    } else {
        ui.label(RichText::new(text.to_uppercase()).font(FontId::new(11.0, bold())).color(p.muted).extra_letter_spacing(1.4));
    }
}

pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).color(pal().muted)
}

pub fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text).font(FontId::new(14.5, bold())).color(pal().fg)
}

/// A small coloured label, e.g. "Most likely". A pill on the Bridge, a chip on the Cyberdeck.
pub fn tag(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let p = pal();
    let (text, font) =
        if deck() { (text.to_uppercase(), FontId::new(10.5, FontFamily::Monospace)) } else { (text.to_owned(), FontId::new(11.5, bold())) };
    let galley = ui.painter().layout_no_wrap(text, font, color);
    let (rect, response) = ui.allocate_exact_size(galley.size() + vec2(16.0, 6.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(p.radius_tag),
        color.gamma_multiply(0.14),
        Stroke::new(1.0, color.gamma_multiply(if deck() { 0.24 } else { 0.5 })),
        StrokeKind::Inside,
    );
    ui.painter().galley(rect.min + vec2(8.0, 3.0), galley, color);
    response
}

/// Monospace text in a dark box. The text can be selected and copied.
pub fn code_block(ui: &mut Ui, text: &str) {
    let p = pal();
    Frame::new()
        .fill(p.code_bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(p.radius_inset.min(8)))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(text).monospace().color(p.code_fg)).selectable(true).wrap());
        });
}

/// The main action button, filled with the accent.
pub fn primary_button(text: &str) -> egui::Button<'static> {
    let p = pal();
    egui::Button::new(RichText::new(text.to_owned()).font(FontId::new(14.5, bold())).color(p.on_accent))
        .fill(p.accent)
        .stroke(Stroke::new(1.0, p.accent))
        .corner_radius(CornerRadius::same(p.radius_widget))
}

/// A status line with a coloured dot, shown at the bottom of a tool page. On the Cyberdeck the dot pulses.
pub fn status_line(ui: &mut Ui, text: &str, on: bool) {
    let p = pal();
    // On the Cyberdeck the line gets a backing, because the grid floor moves behind it.
    let backing = if deck() {
        Frame::new().fill(p.rail).corner_radius(CornerRadius::same(p.radius_widget)).inner_margin(Margin::symmetric(8, 3))
    } else {
        Frame::new()
    };
    backing.show(ui, |ui| status_line_content(ui, text, on));
}

fn status_line_content(ui: &mut Ui, text: &str, on: bool) {
    let p = pal();
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
        let color = if on { p.ok } else { p.muted };
        ui.painter().circle_filled(rect.center(), 3.5, color);
        if on && fx::live() {
            let beat = (fx::now(ui.ctx()) as f32 / 1.8).fract();
            ui.painter().circle_stroke(rect.center(), 3.5 + beat * 7.0, Stroke::new(1.0, color.gamma_multiply((1.0 - beat) * 0.6)));
        } else {
            ui.painter().circle_stroke(rect.center(), 6.0, Stroke::new(1.0, color.gamma_multiply(0.3)));
        }
        ui.label(muted(text).size(12.5));
    });
}

/// Paints a coloured bar down the left edge of a frame that was just shown.
pub fn accent_bar(ui: &Ui, rect: Rect, color: Color32) {
    let bar = Rect::from_min_max(rect.left_top() + vec2(0.0, 6.0), pos2(rect.left() + 3.0, rect.bottom() - 6.0));
    ui.painter().rect_filled(bar, CornerRadius::same(if deck() { 0 } else { 2 }), color);
}

/// Lays out `left` then `right` on one line, with `right` pushed to the far edge.
pub fn split_row(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        left(ui);
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
}

/// Corner brackets around a rectangle, like a targeting frame.
pub fn brackets(painter: &Painter, rect: Rect, length: f32, stroke: Stroke) {
    for (corner, dx, dy) in
        [(rect.left_top(), 1.0, 1.0), (rect.right_top(), -1.0, 1.0), (rect.left_bottom(), 1.0, -1.0), (rect.right_bottom(), -1.0, -1.0)]
    {
        painter.line_segment([corner, corner + vec2(dx * length, 0.0)], stroke);
        painter.line_segment([corner, corner + vec2(0.0, dy * length)], stroke);
    }
}

/// A line of monospace text scrolling past, as on a status display. It stands still when animation is off.
pub fn ticker(ui: &mut Ui, text: &str) {
    let p = pal();
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::drag());
    let painter = ui.painter().with_clip_rect(rect);
    painter.line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0, rim(0.18)));
    let galley =
        painter.layout_no_wrap(format!("{text}   ///   "), FontId::new(11.5, FontFamily::Monospace), fx::mix(p.muted, p.accent, 0.25));
    let width = galley.size().x.max(1.0);
    let delta = if response.dragged() {
        -response.drag_delta().x
    } else if fx::live() && !response.hovered() {
        ui.input(|i| i.stable_dt.min(0.1)) * 36.
    } else {
        0.
    };
    let offset = ui.ctx().data_mut(|data| {
        let x = data.get_temp_mut_or_default::<f32>(response.id.with("ticker"));
        *x = (*x + delta).rem_euclid(width);
        *x
    });
    let cursor = if response.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab };
    response.on_hover_cursor(cursor);
    let mut x = rect.left() - offset;
    while x < rect.right() {
        painter.galley(pos2(x, rect.top() + 4.0), galley.clone(), p.muted);
        x += width;
    }
}

/// The app's name at the top of the navigation rail. On the Cyberdeck it glitches now and then, and more when
/// hovered; clicking it sends a big ripple across the screen.
pub fn logo(ui: &mut Ui, text: &str) -> Response {
    let p = pal();
    let font = FontId::new(if deck() { 17.5 } else { 19.0 }, display());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, p.fg);
    let (mut rect, response) = ui.allocate_exact_size(galley.size() + vec2(if deck() { 34. } else { 0. }, 0.), Sense::click());
    if deck() {
        let a = rect.left_center();
        for (i, c) in [p.accent, p.alt].iter().enumerate() {
            let at = a + vec2(i as f32 * 9., 0.);
            ui.painter().add(egui::Shape::line(vec![at + vec2(2., -8.), at + vec2(11., 0.), at + vec2(2., 8.)], Stroke::new(3.4, *c)));
        }
        rect.min.x += 34.;
    }
    let painter = ui.painter();
    if fx::live() {
        let time = fx::now(ui.ctx());
        let tick = (time * 24.0) as i32;
        let burst = response.hovered() && fx::hash(tick, 9) < 0.30;
        if burst {
            let dx = 1.5 + fx::hash(tick, 1) * 3.0;
            painter.galley_with_override_text_color(rect.min - vec2(dx, 0.0), galley.clone(), p.alt.gamma_multiply(0.8));
            painter.galley_with_override_text_color(rect.min + vec2(dx, 0.0), galley.clone(), p.accent.gamma_multiply(0.8));
            // A torn slice: one band of the text drawn shifted sideways.
            let band = rect.top() + fx::hash(tick, 2) * rect.height();
            let slice = Rect::from_min_max(pos2(rect.left() - 8.0, band - 2.5), pos2(rect.right() + 8.0, band + 2.5));
            painter.with_clip_rect(slice).galley_with_override_text_color(rect.min + vec2(dx * 2.5, 0.0), galley.clone(), p.accent);
        }
    }
    painter.galley(rect.min, galley, p.fg);
    if response.clicked() {
        fx::pulse(ui.ctx(), rect.center(), true);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Draws `text` in the given font, left-aligned at `at`, and returns its width. A shorthand for the rail and the cards.
pub fn paint_text(painter: &Painter, at: egui::Pos2, text: &str, font: FontId, color: Color32) -> f32 {
    painter.text(at, Align2::LEFT_CENTER, text, font, color).width()
}

/// A button for an action that destroys something, filled with the warning red.
pub fn danger_button(text: &str) -> egui::Button<'static> {
    let p = pal();
    egui::Button::new(RichText::new(text.to_owned()).font(FontId::new(14.5, bold())).color(p.on_accent))
        .fill(p.bad)
        .stroke(Stroke::new(1.0, p.bad))
        .corner_radius(CornerRadius::same(p.radius_widget))
}

/// A short message that appears in a corner for a few seconds.
pub struct Toast {
    pub text: String,
    /// Good news (green) or a problem (red).
    pub good: bool,
    pub until: std::time::Instant,
}

/// Messages shown in the bottom-right corner of the window, newest at the bottom, each for four seconds.
#[derive(Default)]
pub struct Toasts(Vec<Toast>);

impl Toasts {
    pub fn add(&mut self, text: impl Into<String>, good: bool) {
        self.0.push(Toast { text: text.into(), good, until: std::time::Instant::now() + std::time::Duration::from_secs(4) });
    }

    /// The messages still showing.
    #[cfg(test)]
    pub fn texts(&self) -> Vec<&str> {
        self.0.iter().map(|toast| toast.text.as_str()).collect()
    }

    /// Draws the messages and forgets the ones whose time is up.
    pub fn show(&mut self, ctx: &egui::Context) {
        let now = std::time::Instant::now();
        self.0.retain(|toast| toast.until > now);
        let Some(next) = self.0.iter().map(|toast| toast.until).min() else { return };
        ctx.request_repaint_after(next - now);
        let p = pal();
        egui::Area::new(egui::Id::unique("zu-toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.with_layout(Layout::top_down(Align::Max), |ui| {
                    for toast in &self.0 {
                        let shown = Frame::new()
                            .fill(p.window)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(p.radius_inset))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_max_width(340.0);
                                ui.add(egui::Label::new(RichText::new(&toast.text).size(13.5)).wrap());
                            });
                        accent_bar(ui, shown.response.rect, if toast.good { p.ok } else { p.bad });
                    }
                });
            });
    }
}
