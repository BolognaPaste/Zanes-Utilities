//! Cyberdeck's animated harbor. All geometry is expressed in UI points.
mod city;
use super::{
    backdrop::{fade, glow},
    fx::{hash, mix},
    *,
};
use egui::{Pos2, Shape, Vec2};

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}
fn light(p: &Painter, at: Pos2, r: f32, c: Color32) {
    p.add(glow(at, Vec2::splat(r), c.gamma_multiply(0.6)));
    p.circle_filled(at, 1.25, c);
}

fn meteor(p: &Painter, origin: Pos2, age: f32, direction: f32) {
    if !(0.0..1.0).contains(&age) {
        return;
    }
    let delta = vec2(direction * 212., 64.);
    let head = origin + delta * age;
    let strength = (age * std::f32::consts::PI).sin();
    for i in 0..18 {
        let t = i as f32 / 18.;
        let a = head - delta * (0.42 * t);
        p.line_segment(
            [a, a - delta * 0.025],
            Stroke::new(1.7 - t, mix(Color32::WHITE, pal().accent, t).gamma_multiply(strength * (1. - t))),
        );
    }
    light(p, head, 9., Color32::WHITE.gamma_multiply(strength));
}

pub fn banner_height(r: Rect) -> f32 {
    (r.height() * 0.385).clamp(212., 460.)
}

/// Build the sky and waterfront directly at the viewport's scale. No bitmap is scaled up.
pub(super) fn scene(ui: &Ui, home: bool, expanded: bool) {
    let live = fx::live();
    let time = if live { fx::now(ui.ctx()) } else { 0. };
    let t = time as f32;
    let r = ui.ctx().content_rect();
    if r.width() < 2. || r.height() < 2. {
        return;
    }
    let p = ui.painter();
    let cursor = ui.ctx().pointer_hover_pos();
    let target = cursor.map_or(0., |pos| (pos.x - r.center().x) / r.width() * 2.);
    let pan = if live { ui.ctx().animate_value_with_time(egui::Id::unique("city pan"), target, 0.32) } else { 0. };
    let water = if home && !expanded { banner_height(r) * 0.85 } else { r.height() * 0.68 };
    let center = r.width() * if expanded { 0.62 } else { 0.769 };
    let radius = (water * 0.366).min(r.width() * 0.136);
    let sun = pos2(center + pan * 2., water * 0.53 + 1.8 * (t * 0.44).sin());
    let sky = Rect::from_min_max(r.min, pos2(r.right(), water));
    let sea = Rect::from_min_max(sky.left_bottom(), r.max);
    p.add(fade(sky, rgb(0x090f2a), rgb(0x964989)));
    p.add(glow(sun, vec2(r.width() * 0.55, water * 0.81), rgb(0xff6379).gamma_multiply(0.66)));
    p.add(glow(pos2(0.23 * r.width(), water * 0.49), vec2(0.43 * r.width(), water * 0.7), rgb(0x5957ff).gamma_multiply(0.4)));
    p.add(fade(sea, rgb(0x352657), rgb(0x040c20)));
    p.add(glow(pos2(center, water), vec2(radius * 2.8, sea.height() * 0.91), rgb(0xff5287).gamma_multiply(0.41)));
    let mut stars = egui::Mesh::default();
    for i in 0..((r.width() * water / 1750.) as i32).min(950) {
        let pos = pos2(r.width() * hash(i, 29), water * hash(i, 32) * 0.68);
        let strength = (0.64 + 0.35 * (t * 1.35 + i as f32).sin()) * (1. - pos.y / water);
        let c = Color32::WHITE.gamma_multiply(strength);
        let size = 0.6 + hash(i, 86) * 0.96;
        stars.add_colored_rect(Rect::from_center_size(pos, Vec2::splat(size)), c);
        if i % 21 == 0 {
            stars.add_colored_rect(Rect::from_center_size(pos, vec2(1., 6.)), c.gamma_multiply(0.6));
            stars.add_colored_rect(Rect::from_center_size(pos, vec2(5., 1.)), c.gamma_multiply(0.6));
        }
    }
    p.add(Shape::mesh(stars));
    // Curved edges sampled in physical pixels, with widening gaps towards the horizon.
    p.add(glow(sun, Vec2::splat(radius * 1.92), rgb(0xff9557).gamma_multiply(0.78)));
    let mut disk = egui::Mesh::default();
    let steps = (2. * radius * ui.ctx().pixels_per_point()).ceil().clamp(40., 2400.) as u32;
    for i in 0..=steps {
        let y = i as f32 / steps as f32;
        let half = radius * (1. - (2. * y - 1.).powi(2)).max(0.).sqrt();
        let c = mix(rgb(0xffefaa), rgb(0xff4484), y);
        for dx in [-half, half] {
            disk.colored_vertex(sun + vec2(dx, radius * (y * 2. - 1.)), c);
        }
        if i == 0 || (y > 0.46 && ((y - 0.46) * 12.).fract() < (y - 0.46) * 0.75) {
            continue;
        }
        let k = i * 2;
        disk.add_triangle(k - 2, k - 1, k);
        disk.add_triangle(k, k - 1, k + 1);
    }
    p.add(Shape::mesh(disk));
    let mut mist = egui::Mesh::default();
    for i in 0..88 {
        let f = hash(i, 11);
        let x = (r.width() + 140.) * (hash(i, 23) + t * 0.002 * (1. + f)).fract() - 140.;
        let a = pos2(x, water * (0.24 + f * 0.59));
        mist.add_colored_rect(
            Rect::from_min_size(a, vec2(16. + 110. * hash(i, 4), 1. + 2. * hash(i, 30))),
            rgb(0xffaaaa).gamma_multiply(0.09 + f * 0.13),
        );
    }
    for i in 0..740 {
        let depth = hash(i, 16).powi(2);
        let drift = (t * (1.4 + depth) + i as f32 * 1.5).sin();
        let span = if i % 3 == 0 { r.width() * 1.8 } else { radius * (1.3 + depth * 2.) };
        let x = sun.x + (hash(i, 57) - 0.5) * span + drift * (2. + depth * 10.);
        let a = pos2(x, water + depth * sea.height());
        let hue = if i % 3 == 0 { rgb(0x9381e9) } else { mix(rgb(0xffb471), rgb(0xe94294), depth.sqrt()) };
        let alpha = (1. - depth) * (0.52 + drift * 0.23) * if i % 3 == 0 { 0.44 } else { 1. };
        mist.add_colored_rect(
            Rect::from_min_size(a, vec2(3. + hash(i, 30) * (16. + depth * 33.), 1.2 + depth * 1.7)),
            hue.gamma_multiply(alpha),
        );
    }
    p.add(Shape::mesh(mist));
    meteor(p, pos2(r.width() * 0.62, water * 0.06), (t / 9.0 + 0.015).fract() * 7., -1.);
    city::paint(ui, p, r, center, water, t, pan);
    city::bridge(p, center + 5. * pan, water, (water * 1.38).min(r.width() * 0.44), t);
    if !expanded {
        let mut shade = egui::Mesh::default();
        for (i, (x, alpha)) in [(0., 221), (0.23, 204), (0.39, 128), (0.63, 0)].into_iter().enumerate() {
            let c = Color32::from_rgba_unmultiplied(7, 14, 32, alpha);
            shade.colored_vertex(pos2(x * r.width(), 0.), c);
            shade.colored_vertex(pos2(x * r.width(), r.height()), c);
            if i > 0 {
                let k = i as u32 * 2;
                shade.add_triangle(k - 2, k - 1, k);
                shade.add_triangle(k, k - 1, k + 1);
            }
        }
        p.add(Shape::mesh(shade));
        let night = rgb(0x080f20);
        if home {
            p.add(fade(
                Rect::from_min_max(pos2(0., water), pos2(r.width(), banner_height(r) + 30.)),
                Color32::TRANSPARENT,
                night.gamma_multiply(0.76),
            ));
            p.add(fade(
                Rect::from_min_max(pos2(0., banner_height(r) + 30.), r.max),
                night.gamma_multiply(0.76),
                night.gamma_multiply(0.28),
            ));
        } else {
            p.rect_filled(r, 0., night.gamma_multiply(0.61));
        }
    }
    if live {
        for ripple in fx::ripples(ui.ctx()) {
            let age = ripple.age(time);
            if expanded || home && ripple.at.y < banner_height(r) + 20. || ripple.big {
                let origin = if ripple.big { sun } else { ripple.at };
                let dir = if origin.x > r.width() * 0.64 { -1. } else { 1. };
                meteor(p, origin, age * 1.1, dir);
                sparks(p, origin, age);
            }
        }
    }
}
fn sparks(p: &Painter, origin: Pos2, age: f32) {
    for i in 0..44 {
        let life = 0.52 + hash(i, 3) * 0.56;
        if age >= life {
            continue;
        }
        let v = Vec2::angled(i as f32 * 2.4) * (54. + hash(i, 5) * 124.) - vec2(0., 35.);
        let path = |u: f32| origin + v * ((1. - (-1.6 * u).exp()) / 1.6) + vec2(0., 88. * u * u);
        let c = mix(pal().accent, rgb(0xffb17a), hash(i, 7)).gamma_multiply(1. - age / life);
        p.line_segment([path(age), path((age - 0.05).max(0.))], Stroke::new(1.8, c));
    }
}

pub fn harbor(ui: &mut Ui) {
    let h = banner_height(ui.ctx().content_rect()) - 20.;
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    if fx::live() {
        response.on_hover_cursor(CursorIcon::PointingHand);
    }
    let live = fx::live();
    let t = if live { fx::now(ui.ctx()) as f32 } else { 0. };
    let p = ui.painter().with_clip_rect(r);
    let now = chrono::Local::now();
    let left = r.left_top() + vec2(18., (h - 132.) * 0.48);
    for i in 0..6 {
        let h = if live { 6. + 8. * (t * 2.8 + i as f32 * 1.2).sin().abs() } else { [6., 10., 14., 9., 5., 8.][i] };
        p.rect_filled(Rect::from_center_size(left + vec2(2. + i as f32 * 4., 8.), vec2(2., h)), 1., pal().accent);
    }
    p.text(left + vec2(33., 8.), Align2::LEFT_CENTER, "CYBERDECK", FontId::monospace(13.), pal().accent);
    let clock =
        p.text(left + vec2(-2., 24.), Align2::LEFT_TOP, now.format("%H:%M").to_string(), FontId::new(59., display()), Color32::WHITE);
    p.text(clock.right_bottom() + vec2(6., -19.), Align2::LEFT_BOTTOM, now.format("%S").to_string(), FontId::monospace(22.), pal().accent);
    p.text(left + vec2(1., 92.), Align2::LEFT_TOP, now.format("%A, %B %-d").to_string(), FontId::new(16., bold()), rgb(0xd7deff));
}
