//! The Game optimizer: rates this PC for gaming, recommends in-game settings, applies a few Windows tweaks with undo,
//! sets games to the high-performance graphics chip, and writes the recommended settings into Unreal Engine games.
//!
//! Ported from optimizer-ipc.js and the rating code of optimizer-ui.js. `optimizer-backup.json` and
//! `optimizer-games.json` keep the Electron shapes and go through data protection.
//!
//! Modules: [`specs`] hardware details, [`rating`] rating and texts, [`ini`] Unreal settings files, [`system`] the
//! access trait, [`this_pc`] the real PC, [`fake`] a made-up PC, [`tweaks`] Windows tweaks and undo, [`games`] My games.

pub mod fake;
pub mod games;
pub mod ini;
pub mod rating;
pub mod specs;
pub mod system;
pub mod this_pc;
pub mod tweaks;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::protect::Protection;

pub use specs::Specs;
pub use system::{ReadOnly, Scheme, System};

/// The tweak backup in the data folder.
pub const BACKUP_FILE: &str = "optimizer-backup.json";
/// The games list and the game-file backups.
pub const GAMES_FILE: &str = "optimizer-games.json";
/// The folder for the plain `.bak` copies of game settings files.
pub const GAMES_DIR: &str = "optimizer-games";
/// The High performance power plan.
pub const HIGH: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
/// The Ultimate Performance power plan.
pub const ULTIMATE: &str = "e9a42b02-d5df-448d-aa00-03f14749eb61";
/// Per-game GPU choices, under HKEY_CURRENT_USER.
pub const GPU_KEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
/// The value that picks the high-performance GPU.
pub const GPU_HIGH: &str = "GpuPreference=2;";
/// The answer to every change when the system is read-only (`--screenshot`).
pub const READ_ONLY: &str = "Nothing can be changed in this run.";

/// The middle part of a game path; its length is checked in UTF-16 units, as JavaScript counts.
static EXE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^[A-Za-z]:\\([^"<>|*?\r\n]+)\.[eE][xX][eE]$"#).expect("pattern"));

/// True for a full path to an .exe file, as optimizer-ipc.js checks it (`EXE`): a drive letter, `:\`, 1 to 400
/// allowed characters, then `.exe` in any case.
pub fn is_exe_path(path: &str) -> bool {
    EXE.captures(path).and_then(|caps| caps.get(1)).is_some_and(|middle| middle.as_str().encode_utf16().count() <= 400)
}

/// What the recommended settings aim for (optimizer-ui.js `goal`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Goal {
    /// Best looks.
    Quality,
    /// The default.
    #[default]
    Balanced,
    /// Smoothest play.
    Fps,
}

impl Goal {
    /// All goals, in the order the page shows them.
    pub const ALL: [Goal; 3] = [Goal::Quality, Goal::Balanced, Goal::Fps];

    /// The name used in the Electron app and in settings.
    pub fn key(self) -> &'static str {
        match self {
            Goal::Quality => "quality",
            Goal::Balanced => "balanced",
            Goal::Fps => "fps",
        }
    }

    /// The name shown on the page.
    pub fn label(self) -> &'static str {
        match self {
            Goal::Quality => "Best looks",
            Goal::Balanced => "Balanced",
            Goal::Fps => "Smoothest play",
        }
    }

    /// The goal with this exact (case-sensitive) key.
    pub fn from_key(key: &str) -> Option<Goal> {
        Self::ALL.into_iter().find(|goal| goal.key() == key)
    }
}

/// The numbers written into a game's settings file: optimizer-ui.js `R.cfg`, with `q.shadow` and the rest flattened.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GameCfg {
    /// Render scale in percent.
    pub scale: f64,
    /// The frame limit.
    pub fps: f64,
    /// Shadow quality, an Unreal level from 0 to 4.
    pub shadow: f64,
    /// Anti-aliasing quality, an Unreal level from 0 to 4.
    pub aa: f64,
    /// Effects quality, an Unreal level from 0 to 4.
    pub fx: f64,
    /// Texture quality, an Unreal level from 0 to 4.
    pub tex: f64,
}

/// The answer of a task, like the Electron handlers' `{ ok, error, data }`: `data` may come with an error too.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply<T> {
    /// What the task produced, if anything.
    pub data: Option<T>,
    /// Why the task failed, if it did.
    pub error: Option<String>,
}

impl<T> Reply<T> {
    /// A task that worked.
    pub fn done(data: T) -> Self {
        Self { data: Some(data), error: None }
    }

    /// A task that failed, perhaps with partial data.
    pub fn failed(error: impl Into<String>, data: Option<T>) -> Self {
        Self { data, error: Some(error.into()) }
    }

    /// True when there is no error.
    pub fn ok(&self) -> bool {
        self.error.is_none()
    }
}

/// The optimizer's work for one data folder. Cheap to clone. Every call reads its files again, as the Electron
/// handlers do. The methods block; the page runs them on background threads.
#[derive(Clone)]
pub struct Optimizer {
    dir: PathBuf,
    protection: Protection,
    system: Arc<dyn System>,
}

impl Optimizer {
    /// An optimizer for this data folder, using this system.
    pub fn new(dir: impl Into<PathBuf>, protection: Protection, system: Arc<dyn System>) -> Self {
        Self { dir: dir.into(), protection, system }
    }

    /// The data folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The data protection the files go through.
    pub fn protection(&self) -> &Protection {
        &self.protection
    }

    /// The system this optimizer reads and changes.
    pub fn system(&self) -> &Arc<dyn System> {
        &self.system
    }

    /// False when the system is read-only.
    pub fn can_change(&self) -> bool {
        self.system.can_change()
    }

    /// Reads the hardware details.
    pub fn specs(&self) -> Result<Specs, String> {
        self.system.specs()
    }

    /// The tweak backup file.
    pub fn backup_path(&self) -> PathBuf {
        self.dir.join(BACKUP_FILE)
    }

    /// The games list file.
    pub fn games_path(&self) -> PathBuf {
        self.dir.join(GAMES_FILE)
    }

    /// The folder for the game-file backups.
    pub fn games_dir(&self) -> PathBuf {
        self.dir.join(GAMES_DIR)
    }

    fn load<T: serde::de::DeserializeOwned + Default>(&self, path: &Path) -> Result<T, String> {
        match self.protection.read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("Could not read {}. {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(format!("Could not read {}. {e}", path.display())),
        }
    }
    fn save(&self, path: &Path, data: &impl Serialize) -> Result<(), String> {
        self.writable()?;
        let bytes = serde_json::to_vec(data).map_err(|e| e.to_string())?;
        self.protection.write(path, &bytes).map_err(|e| format!("Could not save {}. {e}", path.display()))
    }
    fn writable(&self) -> Result<(), String> {
        if self.can_change() { Ok(()) } else { Err(READ_ONLY.into()) }
    }
}

impl fmt::Debug for Optimizer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Optimizer").field("dir", &self.dir).finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::system::probe::Probe;
    use super::*;

    #[test]
    fn exe_paths_match_electron() {
        let long = |fill: &str, n: usize| format!(r"C:\{}.exe", fill.repeat(n));
        let yes = [
            r"C:\Games\Game.exe".to_owned(),
            r"c:\g.EXE".to_owned(),
            r"C:\x.exe".to_owned(),
            "C:\\a\tb.exe".to_owned(),
            r"C:\\g.exe".to_owned(),
            long("a", 400),
            long("\u{1F600}", 200),
        ];
        for path in &yes {
            assert!(is_exe_path(path), "should match: {path:?}");
        }
        let no = [
            r"C:\.exe".to_owned(),
            "C:/Games/Game.exe".to_owned(),
            r"Games\Game.exe".to_owned(),
            "C:\\Game.exe\n".to_owned(),
            r"C:\Ga|me.exe".to_owned(),
            r#"C:\Ga"me.exe"#.to_owned(),
            r"C:\Game.exe.txt".to_owned(),
            r"\\server\g.exe".to_owned(),
            r"CC:\g.exe".to_owned(),
            r"C:\g.exe ".to_owned(),
            long("a", 401),
            long("\u{1F600}", 201),
            "\u{17F}:\\g.exe".to_owned(),
            "C:\\g.\u{212A}xe".to_owned(),
            String::new(),
        ];
        for path in &no {
            assert!(!is_exe_path(path), "should not match: {path:?}");
        }
    }

    #[test]
    fn goals() {
        assert_eq!(Goal::ALL, [Goal::Quality, Goal::Balanced, Goal::Fps]);
        assert_eq!((Goal::Quality.key(), Goal::Quality.label()), ("quality", "Best looks"));
        assert_eq!((Goal::Balanced.key(), Goal::Balanced.label()), ("balanced", "Balanced"));
        assert_eq!((Goal::Fps.key(), Goal::Fps.label()), ("fps", "Smoothest play"));
        assert_eq!(Goal::from_key("fps"), Some(Goal::Fps));
        assert_eq!(Goal::from_key("Fps"), None);
        assert_eq!(Goal::from_key(""), None);
        assert_eq!(Goal::from_key("turbo"), None);
        assert_eq!(Goal::default(), Goal::Balanced);
        assert_eq!(serde_json::to_string(&Goal::Quality).unwrap(), "\"quality\"");
        assert_eq!(serde_json::from_str::<Goal>("\"fps\"").unwrap(), Goal::Fps);
    }

    #[test]
    fn replies() {
        let done = Reply::done(5);
        assert!(done.ok());
        assert_eq!(done.data, Some(5));
        let failed = Reply::<i32>::failed("x", None);
        assert!(!failed.ok());
        assert_eq!(failed.error, Some("x".to_owned()));
        assert_eq!(Reply::failed(String::from("y"), Some(1)).data, Some(1));
    }

    #[test]
    fn optimizer_paths_and_system() {
        let opt = Optimizer::new(r"C:\Data", Protection::none(), Arc::new(Probe::default()));
        assert_eq!(opt.dir(), Path::new(r"C:\Data"));
        assert_eq!(opt.backup_path(), Path::new(r"C:\Data").join(BACKUP_FILE));
        assert_eq!(opt.games_path(), Path::new(r"C:\Data").join(GAMES_FILE));
        assert_eq!(opt.games_dir(), Path::new(r"C:\Data").join(GAMES_DIR));
        assert!(opt.can_change());
        assert_eq!(opt.specs().unwrap().os, "Probe");
        let text = format!("{opt:?}");
        assert!(text.contains("Optimizer") && text.contains("Data"), "{text}");
        let _ = opt.protection();
        let _ = opt.system();
        let read_only = Optimizer::new(r"C:\Data", Protection::none(), Arc::new(ReadOnly(Arc::new(Probe::default()))));
        assert!(!read_only.can_change());
        assert_eq!(opt.clone().dir(), opt.dir());
    }
}
