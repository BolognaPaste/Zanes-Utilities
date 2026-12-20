//! Paint the VT screen directly in egui. Only keyboard and paste events from the focused terminal go to the server.
use crate::theme;
use eframe::egui::{self, Align2, Color32, Event, FontId, Key, Rect, Sense, Stroke, Ui, vec2};
use tokio::sync::mpsc;
use zanes_utilities::ssh::Input;

pub(super) struct Terminal {
    parser: vt100::Parser,
    selection: Option<((u16, u16), (u16, u16))>,
    last_size: Option<(u16, u16)>,
    pub focus: bool,
}
impl Default for Terminal {
    fn default() -> Self {
        Self {
            parser: vt100::Parser::new(24.try_into().unwrap(), 80.try_into().unwrap(), 5000),
            selection: None,
            last_size: None,
            focus: false,
        }
    }
}
impl Terminal {
    // The initial PTY is 80 by 24, even if the connecting screen was already laid out.
    pub fn connected(&mut self) {
        self.last_size = None;
        self.focus = true;
    }
    pub fn write(&mut self, bytes: &[u8]) {
        self.parser.process(bytes)
    }
    pub fn clear(&mut self) {
        *self = Self::default();
        self.focus = true
    }
    fn copy(&self, ui: &Ui) {
        let text = match self.selected() {
            Some(((r, c), (y, x))) => self.parser.screen().contents_between(r, c, y, x + 1),
            None => self.parser.screen().contents(),
        };
        if !text.is_empty() {
            ui.ctx().copy_text(text)
        }
    }
    fn selected(&self) -> Option<((u16, u16), (u16, u16))> {
        self.selection.map(|(a, b)| (a.min(b), a.max(b)))
    }
    fn scroll(&mut self, amount: isize) {
        let n = self.parser.screen().scrollback().saturating_add_signed(amount);
        self.parser.screen_mut().set_scrollback(n);
        self.selection = None;
    }
    pub fn show(&mut self, ui: &mut Ui, size: &mut u8, tx: Option<&mpsc::Sender<Input>>) -> bool {
        *size = (*size).clamp(9, 24);
        ui.horizontal_wrapped(|ui| {
            if ui.small_button("−").clicked() {
                *size = size.saturating_sub(1).max(9)
            }
            ui.label(theme::muted(format!("{size} px")));
            if ui.small_button("+").clicked() {
                *size = (*size + 1).min(24)
            }
            ui.separator();
            if ui.button(if self.selection.is_some() { "Copy selection" } else { "Copy screen" }).clicked() {
                self.copy(ui);
                self.focus = true
            }
            if ui.button("Clear").clicked() {
                self.clear()
            }
            if self.parser.screen().scrollback() != 0 && ui.button("Latest output").clicked() {
                self.scroll(isize::MIN);
                self.focus = true
            }
        });
        let font = FontId::monospace(*size as f32);
        let cw = ui.painter().layout_no_wrap("M".into(), font.clone(), Color32::WHITE).size().x;
        let ch = (*size as f32 * 1.32).ceil();
        let (rect, response) = ui.allocate_exact_size(ui.available_size().max(vec2(100., 70.)), Sense::click_and_drag());
        let area = rect.shrink(9.);
        let cols = ((area.width() / cw) as u16).clamp(10, 500);
        let rows = ((area.height() / ch) as u16).clamp(2, 300);
        if self.last_size != Some((cols, rows)) {
            self.parser.set_size(rows.try_into().unwrap(), cols.try_into().unwrap());
            self.selection = None;
            if tx.is_none_or(|tx| tx.try_send(Input::Resize(cols, rows)).is_ok()) {
                self.last_size = Some((cols, rows))
            }
        }
        if self.focus || response.clicked() || response.drag_started() {
            response.request_focus();
            self.focus = false;
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            let dy = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
            if dy.abs() > 0.2 {
                self.scroll((dy / ch).abs().ceil() as isize * dy.signum() as isize)
            }
        }
        let position = |point: egui::Pos2| {
            let v = point - area.min;
            (((v.y / ch) as u16).min(rows - 1), ((v.x / cw) as u16).min(cols - 1))
        };
        if response.clicked() {
            self.selection = None
        }
        if response.drag_started()
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            self.selection = Some((position(origin), position(origin)));
        }
        if response.dragged()
            && let (Some((_, end)), Some(point)) = (&mut self.selection, response.interact_pointer_pos())
        {
            *end = position(point)
        }
        let mut overflow = false;
        if response.has_focus() {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
                )
            });
            for event in ui.input(|i| i.events.clone()) {
                match &event {
                    Event::Copy if self.selection.is_some() => {
                        self.copy(ui);
                        continue;
                    }
                    Event::Key { key: Key::C, pressed: true, modifiers, .. } if modifiers.ctrl && modifiers.shift => {
                        self.copy(ui);
                        continue;
                    }
                    Event::Key { key: Key::PageUp | Key::PageDown, pressed: true, modifiers, .. } if modifiers.shift => {
                        self.scroll(if matches!(event, Event::Key { key: Key::PageUp, .. }) { rows as isize } else { -(rows as isize) });
                        continue;
                    }
                    _ => {}
                }
                if let Some(tx) = tx
                    && let Some(data) = encode(event, self.parser.screen())
                {
                    self.scroll(isize::MIN);
                    if data.len() > 1024 * 1024 || tx.try_send(Input::Data(data)).is_err() {
                        overflow = true
                    }
                }
            }
        }
        let painter = ui.painter_at(rect);
        let bg = Color32::from_rgb(4, 9, 19);
        let fg = Color32::from_rgb(219, 234, 255);
        painter.rect_filled(rect, 5., bg);
        painter.rect_stroke(
            rect,
            5.,
            Stroke::new(1., if response.has_focus() { theme::pal().accent } else { theme::pal().border }),
            egui::StrokeKind::Inside,
        );
        let s = self.parser.screen();
        let selection = self.selected();
        let cursor = s.cursor_position();
        for row in 0..rows {
            for col in 0..cols {
                let Some(cell) = s.cell(row, col) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                let at = area.min + vec2(cw * col as f32, ch * row as f32);
                let r = Rect::from_min_size(at, vec2(if cell.is_wide() { 2. * cw } else { cw }, ch));
                let mut ink = color(cell.fgcolor(), fg, cell.bold());
                let mut paper = color(cell.bgcolor(), bg, false);
                if cell.inverse() {
                    std::mem::swap(&mut ink, &mut paper)
                }
                if selection.is_some_and(|(a, b)| a <= (row, col) && (row, col) <= b) {
                    paper = Color32::from_rgb(29, 74, 107)
                }
                if paper != bg {
                    painter.rect_filled(r, 0., paper);
                }
                if cell.has_contents() {
                    painter.text(r.left_center(), Align2::LEFT_CENTER, cell.contents(), font.clone(), ink);
                }
                if cell.underline() {
                    painter.hline(r.x_range(), r.bottom() - 2., Stroke::new(1., ink));
                }
                if tx.is_some() && !s.hide_cursor() && s.scrollback() == 0 && cursor == (row, col) {
                    painter.hline(
                        r.x_range(),
                        r.bottom() - 1.,
                        Stroke::new(if response.has_focus() { 3. } else { 1. }, theme::pal().accent),
                    );
                }
            }
        }
        overflow
    }
}

fn encode(event: Event, screen: &vt100::Screen) -> Option<Vec<u8>> {
    let text = match event {
        Event::Copy => "\x03".into(),
        Event::Cut => "\x18".into(),
        Event::Paste(s) => {
            let clean = s.replace(['\x1b', '\0'], "").replace("\r\n", "\n");
            if screen.bracketed_paste() { format!("\x1b[200~{clean}\x1b[201~") } else { clean.replace('\n', "\r") }
        }
        Event::Text(s) => s,
        Event::Key { key, pressed: true, modifiers: m, .. } => {
            if m.ctrl && !m.alt {
                let name = key.name();
                if name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic() {
                    if matches!(key, Key::C | Key::V | Key::X) {
                        return None;
                    }
                    return Some(vec![name.as_bytes()[0] & 0x1f]);
                }
                if key == Key::Space {
                    return Some(vec![0]);
                }
            }
            let app = screen.application_cursor();
            let key = match key {
                Key::Enter => "\r",
                Key::Escape => "\x1b",
                Key::Backspace => "\x7f",
                Key::Tab if m.shift => "\x1b[Z",
                Key::Tab => "\t",
                Key::ArrowUp => {
                    if app {
                        "\x1bOA"
                    } else {
                        "\x1b[A"
                    }
                }
                Key::ArrowDown => {
                    if app {
                        "\x1bOB"
                    } else {
                        "\x1b[B"
                    }
                }
                Key::ArrowRight => {
                    if app {
                        "\x1bOC"
                    } else {
                        "\x1b[C"
                    }
                }
                Key::ArrowLeft => {
                    if app {
                        "\x1bOD"
                    } else {
                        "\x1b[D"
                    }
                }
                Key::Home => "\x1b[H",
                Key::End => "\x1b[F",
                Key::Insert => "\x1b[2~",
                Key::Delete => "\x1b[3~",
                Key::PageUp => "\x1b[5~",
                Key::PageDown => "\x1b[6~",
                Key::F1 => "\x1bOP",
                Key::F2 => "\x1bOQ",
                Key::F3 => "\x1bOR",
                Key::F4 => "\x1bOS",
                Key::F5 => "\x1b[15~",
                Key::F6 => "\x1b[17~",
                Key::F7 => "\x1b[18~",
                Key::F8 => "\x1b[19~",
                Key::F9 => "\x1b[20~",
                Key::F10 => "\x1b[21~",
                Key::F11 => "\x1b[23~",
                Key::F12 => "\x1b[24~",
                _ => return None,
            };
            key.into()
        }
        _ => return None,
    };
    Some(text.into_bytes())
}
fn color(v: vt100::Color, default: Color32, bold: bool) -> Color32 {
    let colors = [
        0x172033, 0xff637f, 0x51daaa, 0xeac36a, 0x639dfa, 0xbb8afa, 0x42d9e6, 0xdbeaff, 0x758298, 0xff91a6, 0x88ffcc, 0xffe398, 0x97bfff,
        0xe0b5ff, 0x97faff, 0xffffff,
    ];
    match v {
        vt100::Color::Default => {
            if bold && default.r() > 100 {
                Color32::WHITE
            } else {
                default
            }
        }
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(n) if n < 16 => {
            let x = colors[if bold && n < 8 { n + 8 } else { n } as usize];
            Color32::from_rgb((x >> 16) as u8, (x >> 8) as u8, x as u8)
        }
        vt100::Color::Idx(n) if n >= 232 => Color32::from_gray(8 + 10 * (n - 232)),
        vt100::Color::Idx(n) => {
            let c = |i: u8| if i == 0 { 0 } else { 55 + i * 40 };
            Color32::from_rgb(c((n - 16) / 36), c((n - 16) / 6 % 6), c((n - 16) % 6))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_modes_and_paste() {
        let mut t = Terminal::default();
        t.write(b"\x1b[31mhello\r\nworld\x1b[?2004h");
        let s = t.parser.screen();
        assert_eq!(s.cell(0, 0).unwrap().fgcolor(), vt100::Color::Idx(1));
        assert_eq!(s.cursor_position(), (1, 5));
        assert_eq!(encode(Event::Copy, s), Some(vec![3]));
        assert_eq!(encode(Event::Paste("A\r\nB".into()), s).unwrap(), b"\x1b[200~A\nB\x1b[201~");
        t.clear();
        assert_eq!(t.parser.screen().contents(), "");
    }
}
