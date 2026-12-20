//! Hardware tiers and in-game recommendations from optimizer-ui.js.
use super::{GameCfg, Goal, Specs, specs::Gpu};
use regex::Regex;
use std::sync::LazyLock;

pub const TIERS: [&str; 5] = ["Entry", "Budget", "Mid-range", "High-end", "Enthusiast"];
pub const SUMMARY: [&str; 5] = [
    "Plays older and lightweight games well. Expect low settings in new games.",
    "Handles most games at 1080p on medium settings.",
    "Runs current games at 1080p on high settings, and 1440p with upscaling.",
    "Strong at 1440p on high settings. 4K works with upscaling.",
    "Handles nearly anything at very high settings, including 4K.",
];

#[derive(Debug)]
pub struct Rating {
    pub tier: usize,
    pub graphics: usize,
    pub processor: usize,
    pub memory: usize,
    pub weak: Option<&'static str>,
    pub cards: Vec<Gpu>,
    pub screen: Gpu,
    pub shared: bool,
    pub ray_tracing: bool,
    pub generation: bool,
    pub upscaler: &'static str,
}

macro_rules! pattern {
    ($s:literal) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).unwrap());
        &*RE
    }};
}

struct Chip {
    tier: usize,
    shared: bool,
    rt: bool,
    generation: bool,
    upscaler: &'static str,
}

fn chip(g: &Gpu) -> Chip {
    let n = g.name.to_ascii_lowercase();
    let number = |re: &Regex| re.captures(&n).and_then(|c| c[1].parse::<usize>().ok());
    let nv = pattern!("nvidia|geforce|rtx|gtx").is_match(&n);
    let amd = !nv && pattern!("amd|radeon").is_match(&n);
    let mut intel = !nv && !amd && n.contains("intel");
    let mut rt = false;
    let mut series = 0;
    let mut shared = false;
    let mut tier = if let Some(x) = number(pattern!(r"rtx\s*(?:pro\s*)?([0-9]{4})")) {
        series = x / 1000;
        rt = true;
        let model = x % 100;
        let base = match model {
            80.. if series == 2 => 4,
            80.. => 5,
            70.. => 4,
            60.. => 3,
            50.. => 2,
            _ => 1,
        };
        base + usize::from(
            (series >= 3 && matches!(model, 60 | 70) && pattern!(r"\bti\b").is_match(&n))
                || (series >= 4 && model == 70 && n.contains("super")),
        )
    } else if let Some(x) = number(pattern!(r"gtx\s*([0-9]{3,4})")) {
        match (x, x % 100) {
            (1650..1700, _) => 2,
            (1000.., 70..) => 3,
            (1000.., 60) | (900.., 70..) => 2,
            _ => 1,
        }
    } else if let Some(x) = number(pattern!(r"rx\s*([0-9]{3,4})")) {
        series = x / 1000;
        rt = series >= 6;
        match series {
            0 => 1 + usize::from(x % 100 >= 70),
            9 => {
                if x % 100 >= 70 {
                    4 + usize::from(n.contains("xt"))
                } else {
                    3
                }
            }
            _ => match x / 100 % 10 {
                0..=4 => 1,
                5 => 2,
                6 => 3,
                7 if series == 5 => 3,
                7 | 8 => 4,
                _ => 5,
            },
        }
    } else if n.contains("arc")
        && let Some(x) = number(pattern!(r"\b[ab]([0-9]{3})\b"))
    {
        intel = true;
        rt = true;
        if x >= 570 { 3 } else { 1 }
    } else if n.contains("arc") || pattern!(r"radeon.*[0-9]{3}m\b").is_match(&n) {
        shared = true;
        if number(pattern!(r"([0-9]{3})m\b")).is_some_and(|x| x < 740) { 1 } else { 2 }
    } else if pattern!(r"uhd|iris|hd graphics|radeon\(tm\) graphics|radeon graphics|vega [0-9]+ graphics").is_match(&n) {
        shared = true;
        1
    } else {
        shared = g.vram < 1.;
        1 + [2., 4., 6., 10.].iter().filter(|&&v| g.vram > v).count()
    };
    if tier >= 4 && pattern!("laptop|mobile|max-q|notebook").is_match(&n) {
        tier -= 1;
    }
    Chip {
        tier,
        shared,
        rt,
        generation: (nv && series >= 4) || (amd && rt),
        upscaler: if nv && rt {
            "DLSS"
        } else if intel && !shared {
            "XeSS"
        } else {
            "FSR"
        },
    }
}

pub fn analyze(s: &Specs) -> Rating {
    let exclude = pattern!("(?i)virtual|basic display|remote|parsec|spacedesk|mirage|indirect");
    let mut cards: Vec<_> = s.gpus.iter().filter(|g| !exclude.is_match(&g.name)).cloned().collect();
    if cards.is_empty() {
        cards = s.gpus.clone();
    }
    if cards.is_empty() {
        cards.push(Gpu { name: "Unknown graphics".into(), ..Default::default() });
    }
    cards.sort_by(|a, b| chip(b).tier.cmp(&chip(a).tier).then_with(|| b.vram.total_cmp(&a.vram)));
    let gpu = chip(&cards[0]);
    let screen = s.gpus.iter().find(|g| g.w > 0. && g.h > 0.).cloned().unwrap_or_default();
    let cores = if s.cpu.cores == 0. { 1. } else { s.cpu.cores };
    let score = if s.cpu.threads == 0. { cores } else { (cores + s.cpu.threads) / 2. };
    let processor = 1 + [4., 7., 10., 14.].iter().filter(|&&v| score > v).count();
    let memory = 1 + [6., 12., 24., 48.].iter().filter(|&&v| s.ram.gb >= v).count();
    let tier = gpu.tier.min(processor + 1).min(memory + 1);
    let weak = (tier < gpu.tier).then_some(if tier == processor + 1 { "processor" } else { "memory" });
    Rating {
        tier,
        graphics: gpu.tier,
        processor,
        memory,
        weak,
        cards,
        screen,
        shared: gpu.shared,
        ray_tracing: gpu.rt,
        generation: gpu.generation && tier >= 3,
        upscaler: gpu.upscaler,
    }
}

pub struct Plan {
    pub rows: Vec<(&'static str, String)>,
    pub cfg: GameCfg,
    pub explanation: String,
}

impl Rating {
    pub fn recommend(&self, goal: Goal) -> Plan {
        let t = self.tier - 1;
        let (i, factor, limits) = match goal {
            Goal::Quality => ((t + 1).min(4), 1.15, [30, 45, 60, 60, 90]),
            Goal::Balanced => (t, 1., [45, 60, 75, 90, 120]),
            Goal::Fps => (t.saturating_sub(1), 0.8, [60, 75, 100, 144, 165]),
        };
        let hz = if self.screen.hz > 0. { self.screen.hz } else { 60. };
        let (w, h) = if self.screen.h > 0. { (self.screen.w, self.screen.h) } else { (1920., 1080.) };
        let need = [1080., 1080., 1080., 1440., 2160.][self.graphics - 1] * factor / h;
        let up = self.upscaler;
        let (resolution, scale, explanation) = if need >= 0.95 {
            (
                format!("Native {w}×{h}"),
                100.,
                if need > 1.5 { "Try 125–150% render scale for a sharper image." } else { "Use the display’s native resolution." }
                    .to_owned(),
            )
        } else {
            let mode = if need >= 0.64 {
                "Quality"
            } else if need >= 0.55 {
                "Balanced"
            } else {
                "Performance"
            };
            let percent = (need * 100.).round();
            (
                format!("{h}p output with {up} {mode}"),
                percent.clamp(50., 100.),
                format!("If the game has no upscaler, try {percent}% render scale."),
            )
        };
        let v = self.cards[0].vram;
        let textures = if self.shared { 0 } else { [2., 4., 8., 12.].iter().filter(|&&x| v > x).count() };
        let cfg = GameCfg {
            scale,
            fps: hz.min(limits[t] as f64),
            shadow: [0., 0., 1., 1., 2.][i],
            aa: [0., 1., 2., 2., 2.][i],
            fx: [0., 0., 1., 2., 2.][i],
            tex: textures.min(3) as f64,
        };
        let preset = ["Low", "Medium", "High", "Very High", "Ultra"];
        let ray = if !self.ray_tracing {
            "Not supported – leave off".into()
        } else if goal == Goal::Fps || self.tier < 4 {
            "Off".into()
        } else if self.tier == 5 {
            format!("On (medium–high) with {up}")
        } else {
            format!("Low, only with {up}")
        };
        let mut rows = vec![
            ("Overall preset", preset[i].into()),
            ("Resolution", resolution),
            ("Texture quality", if self.shared { "Low–Medium" } else { preset[textures] }.into()),
            ("Shadows", preset[cfg.shadow as usize].into()),
            ("Anti-aliasing", ["FXAA or off", "SMAA or FXAA", "TAA"][cfg.aa as usize].into()),
            ("Ambient occlusion", ["Off", "Low (SSAO)", "Medium", "High", "High"][i].into()),
            ("Effects, view distance, post-processing", preset[cfg.fx as usize].into()),
            ("Ray tracing", ray),
        ];
        if self.generation {
            rows.push(("Frame generation", "Optional".into()));
        }
        rows.push(("Motion blur, film grain, depth of field", "Off".into()));
        rows.push(("Frame limit", format!("{} fps", cfg.fps)));
        Plan { rows, cfg, explanation }
    }
}
