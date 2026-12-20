//! Windows tweaks and per-game graphics preferences.
use super::{GPU_HIGH, GPU_KEY, HIGH, Optimizer, ULTIMATE, is_exe_path};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const GAME_BAR: &str = r"Software\Microsoft\GameBar";
const GROUPS: [[(&str, &str, u32); 2]; 2] = [
    [(GAME_BAR, "AutoGameModeEnabled", 1), (GAME_BAR, "AllowAutoGameMode", 1)],
    [(r"System\GameConfigStore", "GameDVR_Enabled", 0), (r"Software\Microsoft\Windows\CurrentVersion\GameDVR", "AppCaptureEnabled", 0)],
];

pub(crate) fn valid_guid(s: &str) -> bool {
    s.len() == 36 && s.bytes().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == b'-' } else { c.is_ascii_hexdigit() })
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Backup {
    regs: BTreeMap<String, Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    power: Option<String>,
}

#[derive(Default, Debug)]
pub struct State {
    pub enabled: [bool; 3],
    pub plan: String,
    pub gpu: Vec<(String, u8)>,
    pub has_backup: bool,
}

impl Optimizer {
    pub fn state(&self) -> Result<State, String> {
        let b: Backup = self.load(&self.backup_path())?;
        let system = self.system();
        let scheme = system.active_scheme();
        let name = scheme.name.to_lowercase();
        let [mode, capture] = GROUPS.map(|group| group.iter().all(|&(k, n, v)| system.dword(k, n).unwrap_or(1) == v));
        let high = matches!(scheme.guid.as_str(), HIGH | ULTIMATE) || name.contains("high performance") || name.contains("ultimate");
        let gpu = system
            .strings(GPU_KEY)
            .into_iter()
            .filter(|(p, _)| is_exe_path(p))
            .map(|(p, data)| {
                let pref = data.split_once("GpuPreference=").and_then(|(_, s)| s.chars().next()?.to_digit(10)).unwrap_or(0);
                (p, pref as u8)
            })
            .collect();
        Ok(State { enabled: [mode, capture, high], plan: scheme.name, gpu, has_backup: b.power.is_some() || !b.regs.is_empty() })
    }

    pub fn apply_tweaks(&self, selected: [bool; 3]) -> Result<(), String> {
        self.writable()?;
        if !selected.contains(&true) {
            return Err("Nothing was selected.".into());
        }
        let sys = self.system();
        let mut b: Backup = self.load(&self.backup_path())?;
        let mut changes = Vec::new();
        for (i, group) in GROUPS.iter().enumerate() {
            if !selected[i] {
                continue;
            }
            for &(key, name, want) in group {
                let old = sys.original(key, name)?;
                b.regs.entry(format!(r"HKCU\{key}|{name}")).or_insert(old);
                changes.push((key, name, want));
            }
        }
        if selected[2] {
            let original = b.power.get_or_insert_with(|| sys.active_scheme().guid);
            if !valid_guid(original) {
                return Err("Cannot back up the active power plan.".into());
            }
        }
        self.save(&self.backup_path(), &b)?;
        let mut failed = Vec::new();
        for (key, name, want) in changes {
            if !sys.set_dword(key, name, want) {
                failed.push(name);
            }
        }
        if selected[2]
            && !sys.set_active_scheme(HIGH)
            && !sys.duplicate_scheme(HIGH).is_some_and(|g| valid_guid(&g) && sys.set_active_scheme(&g))
        {
            failed.push("power plan");
        }
        if failed.is_empty() { Ok(()) } else { Err(format!("Could not change {}.", failed.join(", "))) }
    }

    pub fn undo_tweaks(&self) -> Result<(), String> {
        self.writable()?;
        let sys = self.system();
        let mut b: Backup = self.load(&self.backup_path())?;
        for (key, name, _) in GROUPS.into_iter().flatten() {
            let id = format!(r"HKCU\{key}|{name}");
            let Some(old) = b.regs.get(&id) else { continue };
            let restored = match old {
                Some(value) => sys.set_dword(key, name, *value),
                None => sys.delete_value(key, name) || matches!(sys.original(key, name), Ok(None)),
            };
            if restored {
                b.regs.remove(&id);
            }
        }
        if let Some(g) = &b.power
            && valid_guid(g)
            && sys.set_active_scheme(g)
        {
            b.power = None;
        }
        self.save(&self.backup_path(), &b)?;
        if !b.regs.is_empty() || b.power.is_some() {
            return Err("Some Windows settings could not be restored. Try Undo again.".into());
        }
        Ok(())
    }

    pub fn set_gpu(&self, paths: &[String]) -> Result<(), String> {
        self.writable()?;
        let mut count = 0;
        let mut failed = 0;
        for path in paths.iter().filter(|p| is_exe_path(p) && !p.contains('\0')).take(50) {
            count += 1;
            if !self.system().set_string(GPU_KEY, path, GPU_HIGH) {
                failed += 1;
            }
        }
        if count == 0 {
            return Err("Choose game .exe files first.".into());
        }
        if failed > 0 {
            return Err(format!("{failed} of {count} preferences could not be saved."));
        }
        Ok(())
    }

    pub fn remove_gpu(&self, path: &str) -> Result<(), String> {
        self.writable()?;
        if !is_exe_path(path) || path.contains('\0') {
            return Err("That is not a game path.".into());
        }
        if !self.system().delete_value(GPU_KEY, path) {
            return Err("Could not remove this graphics preference.".into());
        }
        Ok(())
    }
}
