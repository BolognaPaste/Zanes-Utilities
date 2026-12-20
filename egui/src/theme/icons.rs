//! Shared vector symbols for the rail and the launcher. Coordinates use a 24-unit square.
use super::*;
use crate::app::Page;

pub fn tint(page: Page) -> Color32 {
    match page {
        Page::Crash | Page::Shredder => Color32::from_rgb(255, 139, 114),
        Page::History | Page::WebGames => Color32::from_rgb(185, 156, 255),
        Page::Vault | Page::Chat => Color32::from_rgb(109, 192, 255),
        Page::Optimizer => Color32::from_rgb(255, 201, 106),
        _ => pal().accent,
    }
}

pub fn icon(p: &Painter, page: Page, center: egui::Pos2, side: f32, color: Color32) {
    let s = side / 24.;
    let at = |x: f32, y: f32| center + vec2(x - 12., y - 12.) * s;
    let stroke = Stroke::new((s * 1.8).max(1.3), color);
    let line = |v: &[(f32, f32)]| {
        p.add(egui::Shape::line(v.iter().map(|&(x, y)| at(x, y)).collect(), stroke));
    };
    let circle = |x, y, r: f32| {
        p.circle_stroke(at(x, y), r * s, stroke);
    };
    let dot = |x, y| {
        p.circle_filled(at(x, y), s * 1.5, color);
    };
    let outline = |x, y, w, h, r: f32| {
        p.rect_stroke(Rect::from_min_max(at(x, y), at(w, h)), s * r, stroke, StrokeKind::Middle);
    };
    match page {
        Page::Home => {
            for x in [3., 14.] {
                for y in [3., 14.] {
                    outline(x, y, x + 7., y + 7., 1.5);
                }
            }
        }
        Page::Chat => {
            line(&[
                (4., 4.),
                (20., 4.),
                (22., 6.),
                (22., 16.),
                (20., 18.),
                (10., 18.),
                (4., 22.),
                (4., 18.),
                (2., 16.),
                (2., 6.),
                (4., 4.),
            ]);
            for x in [7., 12., 17.] {
                dot(x, 11.);
            }
        }
        Page::Library => {
            line(&[
                (7., 5.),
                (17., 5.),
                (20., 7.),
                (22., 17.),
                (21., 19.),
                (19., 20.),
                (15., 16.),
                (9., 16.),
                (5., 20.),
                (3., 19.),
                (2., 17.),
                (4., 7.),
                (7., 5.),
            ]);
            line(&[(5., 11.), (11., 11.)]);
            line(&[(8., 8.), (8., 14.)]);
            dot(15., 12.);
            dot(18., 9.);
        }
        Page::Crash => {
            line(&[(1., 12.), (6., 12.), (10., 3.), (14., 21.), (18., 12.), (23., 12.)]);
        }
        Page::History => {
            line(&[(2., 4.), (2., 10.), (8., 10.)]);
            line(&[(12., 6.), (12., 12.), (16., 14.)]);
            let arc = (0..=28).map(|i| center + egui::Vec2::angled(3.45 + 5.45 * i as f32 / 28.) * 9.5 * s).collect();
            p.add(egui::Shape::line(arc, stroke));
        }
        Page::Optimizer => {
            line(&[(14., 2.), (3., 14.), (11., 14.), (9., 22.), (21., 9.), (13., 9.), (14., 2.)]);
        }
        Page::Media => {
            circle(12., 12., 10.);
            line(&[(10., 8.), (16., 12.), (10., 16.), (10., 8.)]);
        }
        Page::WebGames => {
            circle(12., 12., 10.);
            line(&[(2., 12.), (22., 12.)]);
            p.add(egui::Shape::ellipse_stroke(center, vec2(4.5, 10.) * s, stroke));
        }
        Page::Fmhy => {
            line(&[(4., 4.), (10., 4.), (12., 7.), (22., 7.), (22., 19.), (2., 19.), (2., 4.), (4., 4.)]);
        }
        Page::Drivers => {
            outline(5., 5., 19., 19., 2.);
            outline(9., 9., 15., 15., 1.);
            for a in [8., 12., 16.] {
                for (b, c) in [(2., 5.), (19., 22.)] {
                    line(&[(a, b), (a, c)]);
                    line(&[(b, a), (c, a)]);
                }
            }
        }
        Page::Phone => {
            outline(6., 2., 18., 22., 3.);
            line(&[(10., 18.), (14., 18.)]);
        }
        Page::Shredder => {
            outline(6., 2., 18., 11., 1.);
            line(&[(2., 11.), (22., 11.)]);
            for x in [6., 10., 14., 18.] {
                line(&[(x, 14.), (x, if x == 10. || x == 18. { 22. } else { 19. })]);
            }
        }
        Page::Vault => {
            outline(2., 3., 22., 21., 3.);
            circle(11., 12., 4.);
            dot(11., 12.);
            line(&[(18., 9.), (18., 15.)]);
        }
        Page::Ssh => {
            outline(2., 4., 22., 20., 2.);
            line(&[(6., 9.), (9., 12.), (6., 15.)]);
            line(&[(12., 15.), (18., 15.)]);
        }
        Page::Settings => {
            for (x, y) in [(5., 9.), (12., 16.), (19., 7.)] {
                line(&[(x, 2.), (x, y - 2.5)]);
                circle(x, y, 2.5);
                line(&[(x, y + 2.5), (x, 22.)]);
            }
        }
    }
}
