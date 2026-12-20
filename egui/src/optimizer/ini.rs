//! Unreal project discovery and GameUserSettings.ini updates.
use super::GameCfg;
use regex::Regex;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const PLATFORMS: [&str; 4] = ["WindowsNoEditor", "Windows", "WindowsClient", "WinGDK"];
const FILE: &str = "GameUserSettings.ini";

fn project_name(name: &str) -> bool {
    !name.is_empty() && !name.ends_with(['.', ' ']) && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|', '\0'])
}

/// A restore may refer to a game removed from the list. Check its exact relative layout and
/// reject junctions or symlinks that would redirect a write outside the project's config folder.
pub(super) fn target(root: &Path, file: &Path) -> bool {
    let Ok(relative) = file.strip_prefix(root) else { return false };
    let parts: Vec<_> = relative.iter().collect();
    if parts.len() != 5
        || !parts[0].to_str().is_some_and(project_name)
        || parts[1] != "Saved"
        || parts[2] != "Config"
        || !PLATFORMS.iter().any(|p| parts[3] == *p)
        || parts[4] != FILE
    {
        return false;
    }
    let mut path = root.to_owned();
    for part in parts {
        path.push(part);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            // The game may have deleted its settings since apply. Restore can recreate
            // the file if every parent passed validation and the file really is absent.
            Err(e) => return path == file && e.kind() == std::io::ErrorKind::NotFound,
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
        if meta.is_symlink() {
            return false;
        }
    }
    path == file && path.is_file()
}

pub fn files(root: &Path, exe: &Path) -> Vec<PathBuf> {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:-win\w*)?-shipping$").unwrap());
    let Some(dir) = exe.parent() else { return vec![] };
    let mut projects = Vec::new();
    if let Some(stem) = exe.file_stem().and_then(|s| s.to_str()) {
        projects.push(SUFFIX.replace(stem, "").into_owned());
    }
    if let Some(bin) = dir.ancestors().find(|d| d.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Binaries"))) {
        if let Some(parent) = bin.parent().and_then(Path::file_name) {
            projects.push(parent.to_string_lossy().into_owned());
        }
    } else if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.take(80).flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) && entry.path().join("Binaries").is_dir() {
                projects.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    let mut out = Vec::new();
    for project in projects.into_iter().filter(|n| project_name(n)) {
        for platform in PLATFORMS {
            let file = root.join(&project).join("Saved").join("Config").join(platform).join(FILE);
            if file.is_file() && target(root, &file) && !out.iter().any(|p: &PathBuf| p.as_os_str().eq_ignore_ascii_case(file.as_os_str()))
            {
                out.push(file);
            }
        }
    }
    out
}

fn set(lines: &mut Vec<String>, section: &str, key: &str, value: String) {
    let header = format!("[{section}]");
    let line = format!("{key}={value}");
    let Some(at) = lines.iter().position(|l| l.trim().eq_ignore_ascii_case(&header)) else {
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        lines.extend([String::new(), header, line, String::new()]);
        return;
    };
    for existing in &mut lines[at + 1..] {
        if existing.trim_start().starts_with('[') {
            break;
        }
        if existing.split('=').next().unwrap_or_default().trim().eq_ignore_ascii_case(key) {
            *existing = line;
            return;
        }
    }
    lines.insert(at + 1, line);
}

pub fn edit(input: &str, c: GameCfg) -> String {
    let eol = if input.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> =
        input.strip_prefix('\u{feff}').unwrap_or(input).replace("\r\n", "\n").split('\n').map(str::to_owned).collect();
    let bounded = |v: f64, lo: f64, hi: f64, default: f64| if v.is_finite() { v.round().clamp(lo, hi) } else { default };
    let q = |v| bounded(v, 0., 4., 2.);
    for (key, value) in [
        ("Resolution", bounded(c.scale, 50., 100., 100.)),
        ("ViewDistance", q(c.fx)),
        ("AntiAliasing", q(c.aa)),
        ("Shadow", q(c.shadow)),
        ("GlobalIllumination", q(c.fx)),
        ("Reflection", q(c.fx)),
        ("PostProcess", q(c.fx)),
        ("Texture", q(c.tex)),
        ("Effects", q(c.fx)),
        ("Foliage", q(c.fx)),
        ("Shading", q(c.fx)),
    ] {
        set(&mut lines, "ScalabilityGroups", &format!("sg.{key}Quality"), value.to_string());
    }
    set(&mut lines, "/Script/Engine.GameUserSettings", "FrameRateLimit", format!("{:.6}", bounded(c.fps, 30., 360., 60.)));
    lines.join(eol)
}
