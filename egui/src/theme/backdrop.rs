//! What is painted behind everything: the Bridge starfield, or the moving Cyberdeck scene.

use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Ui, Vec2, pos2, vec2};
use zanes_utilities::settings::Skin;

use super::fx::{self, RIPPLE_LIFE, Ripple, hash, mix};
use super::{pal, skin};

/// A soft glow: full colour at the centre fading to nothing at the edge.
pub fn glow(center: Pos2, radius: Vec2, color: Color32) -> Shape {
    const SEGMENTS: u32 = 48;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, color);
    for i in 0..=SEGMENTS {
        let angle = i as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(center + vec2(angle.cos() * radius.x, angle.sin() * radius.y), Color32::TRANSPARENT);
    }
    for i in 1..=SEGMENTS {
        mesh.add_triangle(0, i, i + 1);
    }
    Shape::mesh(mesh)
}

/// A rectangle that fades from one colour at the top to another at the bottom.
pub(super) fn fade(rect: Rect, top: Color32, bottom: Color32) -> Shape {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    Shape::mesh(mesh)
}

/// Paints the backdrop of the current skin behind everything.
pub fn paint_backdrop(ui: &Ui, home: bool, expanded: bool) {
    match skin() {
        Skin::Bridge => bridge(ui),
        Skin::Cyberdeck => cyberdeck(ui, home, expanded),
    }
}

/// Space: two nebula glows and a fixed field of stars.
fn bridge(ui: &Ui) {
    let rect = ui.ctx().content_rect();
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, pal().bg);
    let at = |x: f32, y: f32| pos2(rect.left() + rect.width() * x, rect.top() + rect.height() * y);
    painter.add(glow(at(0.14, 0.08), rect.size() * vec2(0.48, 0.38), Color32::from_rgba_unmultiplied(122, 92, 255, 44)));
    painter.add(glow(at(0.90, 0.18), rect.size() * vec2(0.42, 0.34), Color32::from_rgba_unmultiplied(40, 170, 255, 32)));
    painter.add(glow(at(0.55, 1.05), rect.size() * vec2(0.60, 0.40), Color32::from_rgba_unmultiplied(124, 232, 255, 18)));

    // The same stars every frame: a small generator seeded with a constant.
    let mut seed: u32 = 0x5EED_1234;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    for _ in 0..170 {
        let (x, y, size, bright) = (next(), next(), next(), next());
        let color = if bright > 0.85 { Color32::from_rgb(200, 235, 255) } else { Color32::WHITE };
        painter.circle_filled(at(x, y), 0.45 + size * 0.75, color.gamma_multiply(0.18 + bright * 0.55));
    }
}

/// The distance between lattice points, in points.
const STEP: f32 = 38.0;
/// How far from the pointer the lattice reacts.
const REACH: f32 = 150.0;
/// How fast a click's wave spreads through the lattice, in points per second.
const WAVE_SPEED: f32 = 520.0;

/// Cyberspace: a lattice that reacts to the pointer and to clicks, circuit traces carrying data, and a grid floor
/// sliding toward the viewer. With animation off it is the same scene standing still.
fn cyberdeck(ui: &Ui, home: bool, expanded: bool) {
    let ctx = ui.ctx();
    let rect = ctx.content_rect();
    let painter = ui.painter();
    let palette = pal();
    let live = fx::live();
    let now = if live { fx::now(ctx) } else { 0.0 };
    let t = now as f32;
    let pointer = if live { ctx.input(|i| i.pointer.hover_pos()) } else { None };
    let ripples = fx::ripples(ctx);
    let horizon = rect.top() + rect.height() * 0.77;
    super::skyline::scene(ui, home, expanded);
    if expanded {
        return;
    }
    if let Some(pointer) = pointer {
        painter.add(glow(pointer, Vec2::splat(180.0), palette.accent.gamma_multiply(0.07)));
    }

    let sky = Rect::from_min_max(rect.min, pos2(rect.right(), horizon));
    if !home {
        traces(painter, sky, t);
    }
    lattice(painter, sky, t, now, pointer, &ripples);
    floor(painter, Rect::from_min_max(pos2(rect.left(), horizon), rect.max), t);

    // A scan line drifting down the screen, as on an old monitor.
    if live {
        let y = rect.top() + (t / 11.0).fract() * rect.height();
        let band = Rect::from_min_max(pos2(rect.left(), y - 70.0), pos2(rect.right(), y));
        painter.add(fade(band, Color32::TRANSPARENT, palette.accent.gamma_multiply(0.035)));
        painter.line_segment([band.left_bottom(), band.right_bottom()], Stroke::new(1.0, palette.accent.gamma_multiply(0.09)));
    }
}

/// The lattice of small squares. Points near the pointer light up and lean away from it; a click sends a wave through.
fn lattice(painter: &Painter, area: Rect, t: f32, now: f64, pointer: Option<Pos2>, ripples: &[Ripple]) {
    let palette = pal();
    let resting = Color32::from_rgb(0x6a, 0x62, 0xc8);
    let columns = (area.width() / STEP) as i32 + 1;
    let rows = (area.height() / STEP) as i32 + 1;
    for iy in 0..rows {
        for ix in 0..columns {
            let home = area.min + vec2((ix as f32 + 0.5) * STEP, (iy as f32 + 0.5) * STEP);
            let mut pos = home;
            let mut lit = 0.0f32;
            if let Some(pointer) = pointer {
                let distance = home.distance(pointer);
                if distance < REACH {
                    let near = 1.0 - distance / REACH;
                    lit += near;
                    pos += (home - pointer).normalized() * near * near * 9.0;
                    if distance < 95.0 {
                        painter.line_segment([pos, pointer], Stroke::new(1.0, palette.accent.gamma_multiply(near * near * 0.28)));
                    }
                }
            }
            for ripple in ripples {
                let age = ripple.age(now);
                let from_centre = home - ripple.at;
                // How close this point is to the wave front, from 0 (far) to 1 (on it).
                let on_front = 1.0 - (from_centre.length() - age * WAVE_SPEED).abs() / 48.0;
                if on_front > 0.0 {
                    let strength = on_front * (1.0 - age / RIPPLE_LIFE).max(0.0) * if ripple.big { 1.5 } else { 1.0 };
                    lit += strength;
                    pos += from_centre.normalized() * strength * 6.0;
                }
            }
            let seed = hash(ix, iy);
            let twinkle = 0.5 + 0.5 * (t * (0.5 + seed) + seed * 40.0).sin();
            let lit = lit.min(1.0);
            let color = mix(resting, palette.accent, lit).gamma_multiply((0.10 + 0.07 * twinkle + lit * 0.8).min(1.0));
            painter.rect_filled(Rect::from_center_size(pos, Vec2::splat(2.0 + lit * 3.4)), 0.0, color);
        }
    }
}

/// Circuit traces between lattice points, each with a packet of light running along it.
fn traces(painter: &Painter, area: Rect, t: f32) {
    let palette = pal();
    let columns = ((area.width() / STEP) as i32).max(4);
    let rows = ((area.height() / STEP) as i32).max(4);
    // The same traces every frame for a given window size.
    let mut seed: u32 = 0xC0DE_D00D;
    let mut next = |below: i32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((seed >> 8) as f32 / (1u32 << 24) as f32 * below as f32) as i32
    };
    let corner = |x: i32, y: i32| area.min + vec2(x as f32 * STEP, y as f32 * STEP);
    for index in 0..11 {
        let (mut x, mut y) = (next(columns), next(rows));
        let mut points = vec![corner(x, y)];
        let mut sideways = index % 2 == 0;
        for _ in 0..4 {
            let step = (2 + next(6)) * if next(2) == 0 { 1 } else { -1 };
            if sideways {
                x = (x + step).clamp(0, columns);
            } else {
                y = (y + step).clamp(0, rows);
            }
            points.push(corner(x, y));
            sideways = !sideways;
        }
        let color = if index % 3 == 0 { palette.alt } else { palette.accent };
        painter.add(Shape::line(points.clone(), Stroke::new(1.0, color.gamma_multiply(0.13))));
        for end in [points[0], points[points.len() - 1]] {
            painter.rect_stroke(
                Rect::from_center_size(end, Vec2::splat(6.0)),
                0.0,
                Stroke::new(1.0, color.gamma_multiply(0.4)),
                eframe::egui::StrokeKind::Middle,
            );
        }

        let length: f32 = points.windows(2).map(|pair| pair[0].distance(pair[1])).sum();
        if length < 1.0 {
            continue;
        }
        let speed = 60.0 + hash(index, 7) * 90.0;
        let head = ((t * speed / length + hash(index, 3)).fract()) * length;
        // The packet and the fading tail behind it.
        for tail in 0..7 {
            let along = head - tail as f32 * 7.0;
            if along < 0.0 {
                break;
            }
            let strength = 1.0 - tail as f32 / 7.0;
            let size = if tail == 0 { 4.0 } else { 2.5 };
            painter.rect_filled(
                Rect::from_center_size(point_along(&points, along), Vec2::splat(size)),
                0.0,
                color.gamma_multiply(strength * 0.58),
            );
        }
        painter.add(glow(point_along(&points, head), Vec2::splat(14.0), color.gamma_multiply(0.35)));
    }
}

/// The point `distance` along a path of straight pieces.
fn point_along(points: &[Pos2], mut distance: f32) -> Pos2 {
    for pair in points.windows(2) {
        let piece = pair[0].distance(pair[1]);
        if distance <= piece && piece > 0.0 {
            return pair[0] + (pair[1] - pair[0]) * (distance / piece);
        }
        distance -= piece;
    }
    points.last().copied().unwrap_or_default()
}

/// The grid floor: lines running to a vanishing point, and cross lines sliding toward the viewer.
fn floor(painter: &Painter, area: Rect, t: f32) {
    let palette = pal();
    let centre = area.center().x;
    let painter = painter.with_clip_rect(area);
    for i in -18..=18 {
        let i = i as f32;
        let far = pos2(centre + i * area.width() * 0.028, area.top());
        let near = pos2(centre + i * area.width() * 0.16, area.bottom());
        painter.line_segment([far, near], Stroke::new(1.0, palette.alt.gamma_multiply(0.11)));
    }
    const LINES: i32 = 12;
    let slide = (t * 0.22).fract();
    for k in 0..LINES {
        let depth = (k as f32 + slide) / LINES as f32;
        let y = area.top() + area.height() * depth.powf(2.6);
        let stroke = Stroke::new(1.0 + depth, mix(palette.alt, palette.accent, depth).gamma_multiply(0.035 + 0.18 * depth));
        painter.line_segment([pos2(area.left(), y), pos2(area.right(), y)], stroke);
    }
    // Haze where the floor meets the horizon, then the horizon itself.
    let haze = Rect::from_min_max(area.min, pos2(area.right(), area.top() + area.height() * 0.5));
    painter.add(fade(haze, Color32::from_rgba_unmultiplied(0x0a, 0x12, 0x25, 235), Color32::TRANSPARENT));
    painter.add(glow(pos2(centre, area.top()), vec2(area.width() * 0.7, area.height() * 0.42), palette.alt.gamma_multiply(0.085)));
    painter.line_segment([area.left_top(), area.right_top()], Stroke::new(1.5, palette.accent.gamma_multiply(0.24)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_along_a_path_follows_its_corners() {
        let path = [pos2(0.0, 0.0), pos2(10.0, 0.0), pos2(10.0, 20.0)];
        assert_eq!(point_along(&path, 0.0), pos2(0.0, 0.0));
        assert_eq!(point_along(&path, 4.0), pos2(4.0, 0.0));
        assert_eq!(point_along(&path, 15.0), pos2(10.0, 5.0));
        // Past the end it stays on the last point.
        assert_eq!(point_along(&path, 99.0), pos2(10.0, 20.0));
        assert_eq!(point_along(&[], 1.0), Pos2::default());
    }
}
