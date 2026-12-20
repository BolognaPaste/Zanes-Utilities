//! Four depth planes. Cache the static facade geometry and only move the planes,
//! signals and reflections when the mouse or animation clock changes.
use super::*;
use egui::Mesh;
use std::sync::Arc;

#[derive(Default)]
struct Layer {
    blocks: Mesh,
    beacons: Vec<Pos2>,
    signs: Vec<(Rect, Color32)>,
    shore: Vec<(Pos2, f32, Color32)>,
}
fn block(m: &mut Mesh, x: f32, y: f32, w: f32, h: f32, c: Color32) {
    m.add_colored_rect(Rect::from_min_size(pos2(x, y), vec2(w, h)), c);
}

fn district(width: f32, water: f32, sun: f32, z: usize) -> Layer {
    let mut layer = Layer::default();
    let m = &mut layer.blocks;
    let scale = (water / 288.).clamp(0.86, 2.5);
    let pitch = [10., 18., 30., 46.][z] * scale.sqrt();
    let dark = rgb([0x904779, 0x502e70, 0x231f50, 0x090f28][z]);
    let side = rgb([0xbc567f, 0x793e88, 0x422b6d, 0x222046][z]);
    let glow = [0xffad78, 0xff71bb, 0x53dcff, 0xa38cff, 0x6dfbe6];
    for i in -3..(width / pitch) as i32 + 4 {
        let key = i * 7919 + z as i32 * 137;
        let rnd = |n| hash(key, n);
        let w = pitch * (0.76 + 0.52 * rnd(1));
        let x = pitch * i as f32;
        let center = x + w * 0.5;
        let d = (center - sun).abs();
        let bank = (water * 0.46).min(width * 0.16);
        if d < [0., 0.43, 0.94, 1.27][z] * bank {
            continue;
        }
        let rise = (d / (bank * 1.6)).min(1.);
        let landmark = z >= 2 && rnd(2) > 0.76;
        let peak = [0.21, 0.39, 0.64, 0.71][z];
        let height = water * (0.04 + rise * peak * (0.29 + 0.71 * rnd(2).powi(2)));
        let y = water - height;
        let color = mix(dark, rgb(0x030a20), rnd(4) * 0.29);
        let tint = rgb(glow[(rnd(7) * 5.) as usize % 5]);
        let lit = if center < sun { x + w * 0.72 } else { x };
        let face = if center < sun { x } else { x + w * 0.28 };
        block(m, x, y, w, height, color);
        block(m, lit, y, w * 0.28, height, side);
        block(m, x, y, w, 1., rgb(0xff96a6).gamma_multiply(0.48));
        let ledge = if center < sun { x + w - 1. } else { x };
        block(m, ledge, y, 1., height * 0.86, rgb(0xff7797).gamma_multiply(0.65));
        let roof = (3. + rnd(8) * 9.) * scale;
        block(m, x + w * 0.15, y - roof, w * 0.68, roof, color);
        block(m, x + w * 0.23, y - roof - 3., w * 0.32, 3., color);
        if z == 0 {
            continue;
        }
        // Antenna spires, rooftop equipment and stepped crowns.
        if landmark {
            let spire = (height * 0.29).min(45. * scale);
            block(m, x + w * 0.29, y - roof - spire * 0.32, w * 0.4, spire * 0.34, color);
            block(m, center - 2., y - roof - spire * 0.65, 4., spire * 0.65, color);
            block(m, center - 0.7, y - roof - spire, 1.4, spire, color);
            block(m, center - w * 0.28, y - roof - spire * 0.44, 1., spire * 0.5, color);
            layer.beacons.push(pos2(center, y - roof - spire));
            for k in 0..3 {
                block(m, x + w * 0.16, y - roof + 2. + 2.5 * k as f32, w * 0.66, 0.9, tint.gamma_multiply(0.76));
            }
        } else {
            for k in 0..3 {
                let h = 2. + rnd(20 + k) * 9.;
                block(m, x + w * (0.15 + k as f32 * 0.25), y - roof - h, 1. + rnd(24 + k) * 3., h, color);
            }
        }
        // Curtain walls. Facades facing the sun catch a warm rim, while floors
        // and window occupancy vary independently of the tower's silhouette.
        let floor = (3.1 + 1.35 * z as f32) * scale.sqrt();
        let cols = (w * 0.64 / (3.7 * scale.sqrt())).floor().max(2.) as i32;
        let cell = w * 0.62 / cols as f32;
        for j in 0..((height - 3.) / floor) as i32 {
            let fy = y + 3. + floor * j as f32;
            let warm = rnd(100 + j);
            let c = if warm > 0.81 { rgb(0xffbd90) } else { tint };
            if j % 5 == 0 {
                block(m, x, fy - 1.5, w, 1., rgb(0x060c24).gamma_multiply(0.56));
            }
            if warm < 0.16 {
                continue;
            }
            for k in 0..cols {
                let lamp = rnd(800 + j * 37 + k);
                if lamp > 0.53 {
                    block(m, face + w * 0.048 + cell * k as f32, fy, cell * 0.66, floor * 0.37, c.gamma_multiply(lamp * warm * 0.92));
                }
            }
            if warm > 0.5 {
                block(m, lit + w * 0.035, fy, w * 0.20, floor * 0.25, rgb(0xff9dae).gamma_multiply(warm * 0.65));
            }
        }
        if z >= 2 {
            if rnd(10) > 0.35 {
                let h = height * (0.28 + rnd(21) * 0.51);
                let at = pos2(face + w * 0.03, y + 2.);
                let strip = Rect::from_min_size(at, vec2(1.7 * scale, h));
                m.add_colored_rect(strip, tint);
                layer.signs.push((strip, tint));
                if landmark {
                    block(m, face + w * 0.64, y + 2., scale, h * 0.77, tint);
                }
            }
            if z == 3 && height > 62. {
                let sign = Rect::from_min_size(pos2(lit + 1., y + height * 0.24), vec2(w * 0.23, height * 0.4));
                m.add_colored_rect(sign, tint.gamma_multiply(0.48));
                for k in 0..6 {
                    let span = sign.width() * (0.3 + rnd(45 + k) * 0.48);
                    let a = sign.center_top() + vec2(-span * 0.5, (k as f32 + 0.55) * sign.height() / 6.);
                    block(m, a.x, a.y, span, 1.5, tint);
                    block(m, a.x, a.y, 1., 3., tint);
                }
                layer.signs.push((sign, tint));
            }
            layer.shore.push((pos2(center, water), w, tint));
        }
    }
    layer
}

pub(super) fn paint(ui: &Ui, p: &Painter, r: Rect, sun_x: f32, water: f32, t: f32, pan: f32) {
    let id = egui::Id::unique("harbor geometry");
    type Cache = ([i32; 3], Arc<[Layer; 4]>);
    let key = [r.width().round() as i32, water.round() as i32, sun_x.round() as i32];
    let cached = ui.ctx().data(|d| d.get_temp::<Cache>(id));
    let layers = match cached {
        Some((old, layers)) if key == old => layers,
        _ => {
            let layers = Arc::new(std::array::from_fn(|z| district(r.width(), water, sun_x, z)));
            ui.ctx().data_mut(|d| d.insert_temp(id, (key, layers.clone())));
            layers
        }
    };
    for (z, layer) in layers.iter().enumerate() {
        let offset = vec2(pan * [1., 3., 7., 13.][z], 0.);
        let mut mesh = layer.blocks.clone();
        mesh.translate(offset);
        p.add(Shape::mesh(mesh));
        for (i, &pos) in layer.beacons.iter().enumerate() {
            let c = rgb(0xff618c).gamma_multiply(0.45 + 0.55 * (t * 2.5 + i as f32).sin().powi(4));
            light(p, pos + offset, 8., c);
        }
        for &(sign, c) in &layer.signs {
            let center = sign.center() + offset;
            p.add(glow(center, vec2(sign.width() + 9., sign.height() * 0.90), c.gamma_multiply(0.30)));
        }
        let mut reflections = Mesh::default();
        for (i, &(pos, width, c)) in layer.shore.iter().enumerate() {
            let depth = (r.bottom() - water) * if z == 2 { 0.34 } else { 0.86 };
            for k in 0..48 {
                let f = k as f32 / 48.;
                let phase = t * 1.7 + f * 22. + i as f32;
                let x = pos.x + offset.x + (hash(i as i32, k) - 0.5) * width * 0.75 + phase.sin() * f * 13.;
                let w = width * (0.07 + 0.46 * hash(k, i as i32));
                block(
                    &mut reflections,
                    x - w * 0.5,
                    water + f * f * depth,
                    w,
                    1.2 + f * 1.5,
                    c.gamma_multiply((1. - f).powi(2) * (0.24 + 0.15 * phase.sin())),
                );
            }
        }
        p.add(Shape::mesh(reflections));
    }
}

// A suspension bridge over the inlet. Lights move on opposing lanes.
pub(super) fn bridge(p: &Painter, center: f32, water: f32, span: f32, t: f32) {
    let road = water - span * 0.062;
    let start = center - span * 0.5;
    let color = rgb(0x171531);
    for sign in [-1., 1.] {
        let x = center + sign * span * 0.29;
        let tip = road - span * 0.125;
        p.rect_filled(Rect::from_min_max(pos2(x - 2., tip), pos2(x + 2., water)), 0., color);
        p.line_segment([pos2(x, tip), pos2(center + sign * span * 0.5, road)], Stroke::new(1.4, color));
        light(p, pos2(x, tip), 6., rgb(0xff8398));
    }
    let mut cable = Vec::new();
    for i in 0..=32 {
        let u = i as f32 / 16. - 1.;
        let pos = pos2(center + span * 0.29 * u, road - span * (0.024 + 0.101 * u * u));
        cable.push(pos);
        if i % 2 == 0 {
            p.line_segment([pos, pos2(pos.x, road)], Stroke::new(1., color));
        }
    }
    p.add(Shape::line(cable, Stroke::new(1.5, color)));
    p.rect_filled(Rect::from_min_size(pos2(start, road), vec2(span, 4.)), 0., color);
    for i in 0..27 {
        let dir = if i % 2 == 0 { 1. } else { -1. };
        let x = start + span * (hash(i, 67) + dir * t * 0.065).rem_euclid(1.);
        let c = if dir > 0. { rgb(0xff5789) } else { rgb(0xffeda9) };
        p.line_segment([pos2(x, road - 1.), pos2(x + 3., road - 1.)], Stroke::new(1.4, c));
    }
}
