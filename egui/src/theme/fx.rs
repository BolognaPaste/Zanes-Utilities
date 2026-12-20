//! The interactive effects: click ripples, text that decodes into place, and the clock the animations run on.

use eframe::egui::{self, Color32, Id, LayerId, Order, Pos2, Stroke, Ui, vec2};
use zanes_utilities::settings::Skin;

use super::{animated, pal, skin};

/// How long a ripple lives, in seconds. The lattice wave uses all of it; the ring on top of the page fades sooner.
pub const RIPPLE_LIFE: f32 = 1.1;
/// How long a title takes to decode, in seconds.
const DECODE_TIME: f64 = 0.45;

/// A wave started by a click.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ripple {
    pub at: Pos2,
    /// When it started, on the animation clock.
    pub born: f64,
    /// A stronger wave, as from clicking the logo.
    pub big: bool,
}

impl Ripple {
    /// Seconds since the ripple started.
    pub fn age(&self, now: f64) -> f32 {
        (now - self.born) as f32
    }
}

fn ripple_id() -> Id {
    Id::unique("zu-fx-ripples")
}

/// Seconds since the app started. The animations run on this.
pub fn now(ctx: &egui::Context) -> f64 {
    ctx.input(|i| i.time)
}

/// True when the moving effects should run: the Cyberdeck skin with animation switched on.
pub fn live() -> bool {
    animated() && skin() == Skin::Cyberdeck
}

/// The ripples that are still spreading.
pub fn ripples(ctx: &egui::Context) -> Vec<Ripple> {
    ctx.data(|data| data.get_temp(ripple_id())).unwrap_or_default()
}

/// Starts a ripple at `at`.
pub fn pulse(ctx: &egui::Context, at: Pos2, big: bool) {
    if !live() {
        return;
    }
    let born = now(ctx);
    ctx.data_mut(|data| {
        let ripples: &mut Vec<Ripple> = data.get_temp_mut_or_default(ripple_id());
        // A few at most, so fast clicking cannot pile up work.
        if ripples.len() >= 8 {
            ripples.remove(0);
        }
        ripples.push(Ripple { at, born, big });
    });
}

/// Once per frame: starts a ripple on a click, forgets finished ones, draws the rings and keeps the animation going.
pub fn frame(ui: &Ui) {
    let ctx = ui.ctx();
    if !live() {
        ctx.data_mut(|data| data.remove_temp::<Vec<Ripple>>(ripple_id()));
        return;
    }
    let time = now(ctx);
    let (clicked, focused) = ctx.input(|i| (i.pointer.primary_pressed().then(|| i.pointer.interact_pos()).flatten(), i.focused));
    if let Some(at) = clicked {
        pulse(ctx, at, false);
    }
    let active = ctx.data_mut(|data| {
        let ripples: &mut Vec<Ripple> = data.get_temp_mut_or_default(ripple_id());
        ripples.retain(|ripple| ripple.age(time) < RIPPLE_LIFE);
        ripples.clone()
    });

    // The rings are drawn above the page so a click is felt everywhere; the wave through the lattice is in the backdrop.
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("zu-fx-rings")));
    let palette = pal();
    for ripple in &active {
        let progress = ripple.age(time) / 0.5;
        if progress >= 1.0 {
            continue;
        }
        let eased = 1.0 - (1.0 - progress).powi(3);
        let radius = 5.0 + eased * if ripple.big { 96.0 } else { 30.0 };
        let fade = (1.0 - progress).powf(1.5);
        painter.circle_stroke(ripple.at, radius, Stroke::new(1.5, palette.accent.gamma_multiply(fade * 0.8)));
        painter.circle_stroke(ripple.at, radius * 0.55, Stroke::new(1.0, palette.alt.gamma_multiply(fade * 0.6)));
        for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let dir = vec2(dx, dy);
            painter.line_segment(
                [ripple.at + dir * (radius + 3.0), ripple.at + dir * (radius + 8.0)],
                Stroke::new(1.5, palette.warn.gamma_multiply(fade * 0.7)),
            );
        }
    }

    // The backdrop moves slowly, so 30 frames a second is plenty; ripples get every frame. Nothing runs in the background.
    if !active.is_empty() {
        ctx.request_repaint();
    } else if focused {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }
}

/// A small repeatable hash giving a number from 0 up to (not including) 1.
pub fn hash(x: i32, y: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// `text` part-way through decoding: the first `progress` share of it is readable, the rest is random symbols.
/// `tick` picks the symbols, so they change as it counts up. Spaces stay spaces so the words keep their shape.
pub fn scramble(text: &str, progress: f32, tick: u32) -> String {
    const SYMBOLS: &[u8] = b"01<>/[]{}#$%&*+=?ABCDEF23456789";
    let total = text.chars().count();
    let readable = (progress.clamp(0.0, 1.0) * total as f32).ceil() as usize;
    text.chars()
        .enumerate()
        .map(|(i, c)| {
            if i < readable || c.is_whitespace() {
                c
            } else {
                char::from(SYMBOLS[(hash(i as i32, tick as i32) * SYMBOLS.len() as f32) as usize % SYMBOLS.len()])
            }
        })
        .collect()
}

/// Returns `text`, decoding into place over a moment whenever the text shown in `slot` changes.
pub fn decode(ui: &Ui, slot: &str, text: &str) -> String {
    if !live() {
        return text.to_owned();
    }
    let ctx = ui.ctx();
    let id = Id::unique(("zu-fx-decode", slot));
    let time = now(ctx);
    let started = ctx.data_mut(|data| {
        let state: &mut (String, f64) = data.get_temp_mut_or_default(id);
        if state.0 != text {
            *state = (text.to_owned(), time);
        }
        state.1
    });
    let progress = (time - started) / DECODE_TIME;
    if progress >= 1.0 {
        return text.to_owned();
    }
    ctx.request_repaint();
    scramble(text, progress as f32, (time * 30.0) as u32)
}

/// A number that swings between 0 and 1, `period` seconds per swing. It stays at 1 when animation is off.
pub fn wave(ui: &Ui, period: f32) -> f32 {
    if !live() {
        return 1.0;
    }
    0.5 + 0.5 * ((now(ui.ctx()) as f32) * std::f32::consts::TAU / period).sin()
}

/// A soft spot of light filling `rect`, brightest in the middle.
pub fn spot(rect: egui::Rect, color: Color32) -> egui::Shape {
    super::backdrop::glow(rect.center(), rect.size() / 2.0 + vec2(7.0, 0.0), color.gamma_multiply(0.45))
}

/// Mixes two colours: 0 gives `a`, 1 gives `b`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrambled_text_decodes_from_the_left_and_keeps_its_shape() {
        let text = "File shredder";
        assert_eq!(scramble(text, 1.0, 7), text);
        assert_eq!(scramble(text, 5.0, 7), text);
        let half = scramble(text, 0.5, 7);
        assert_eq!(half.chars().count(), text.chars().count());
        assert!(half.starts_with("File sh"), "{half}");
        assert_ne!(half, text);
        let none = scramble(text, 0.0, 7);
        assert_eq!(none.chars().nth(4), Some(' '), "spaces stay where they are");
        assert!(none.chars().filter(|c| !c.is_whitespace()).all(|c| c.is_ascii_graphic()));
        // The symbols change from tick to tick, and are the same for the same tick.
        assert_ne!(scramble(text, 0.0, 1), scramble(text, 0.0, 2));
        assert_eq!(scramble(text, 0.0, 3), scramble(text, 0.0, 3));
        assert_eq!(scramble("", 0.3, 1), "");
    }

    #[test]
    fn the_hash_is_repeatable_and_stays_in_range() {
        for (x, y) in [(0, 0), (1, 0), (0, 1), (-5, 99), (i32::MAX, i32::MIN)] {
            let value = hash(x, y);
            assert!((0.0..1.0).contains(&value));
            assert_eq!(value, hash(x, y));
        }
        assert_ne!(hash(1, 2), hash(2, 1));
    }
}
