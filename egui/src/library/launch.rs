//! What Play, "Open Steam store page" and "Uninstall…" open. Ported from app.js `lu()` and `go()`. Only a short
//! allow-list of links and full paths to .exe files can be started; `start` may block, so callers run it on its own
//! thread.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Game, Store};

const LINK_REFUSED: &str = "That link cannot be opened from the library.";
const EXE_REFUSED: &str = "Only a full path to a .exe file can be started.";
const EPIC_PREFIX: &str = "com.epicgames.launcher://apps/";
const EPIC_MAX: usize = 2048;
/// The Windows error for a program that needs administrator rights.
const ERROR_ELEVATION_REQUIRED: i32 = 740;

/// What to open for a game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// A steam://, Epic launcher or Steam store link, opened by Windows.
    Url(String),
    /// A game program, started directly from its own folder.
    Exe(PathBuf),
}

/// The link that runs a Steam game.
pub fn run_url(app: &str) -> String {
    format!("steam://run/{app}")
}

/// The link that asks Steam to uninstall a game.
pub fn uninstall_url(app: &str) -> String {
    format!("steam://uninstall/{app}")
}

/// The game's page in the Steam store.
pub fn store_page_url(app: &str) -> String {
    format!("https://store.steampowered.com/app/{app}")
}

/// What Play opens: the saved launch link, else the Steam run link, else a manually added program. Nothing is checked
/// here; `allowed` does that.
pub fn play_target(game: &Game) -> Option<Launch> {
    if !game.launch.is_empty() {
        Some(Launch::Url(game.launch.clone()))
    } else if !game.app.is_empty() {
        Some(Launch::Url(run_url(&game.app)))
    } else if game.store == Store::Custom && !game.path.is_empty() {
        Some(Launch::Exe(PathBuf::from(&game.path)))
    } else {
        None
    }
}

/// True when `rest` of `url` after `prefix` is only digits.
fn digits_after(url: &str, prefix: &str) -> bool {
    url.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Says whether `launch` is on the short list of things the library may start.
pub fn allowed(launch: &Launch) -> Result<(), String> {
    match launch {
        Launch::Url(url) => {
            let epic = url.strip_prefix(EPIC_PREFIX).is_some_and(|rest| {
                !rest.is_empty()
                    && rest.chars().count() < EPIC_MAX
                    && !rest.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '\'')
            });
            if digits_after(url, "steam://run/")
                || digits_after(url, "steam://uninstall/")
                || digits_after(url, "https://store.steampowered.com/app/")
                || epic
            {
                Ok(())
            } else {
                Err(LINK_REFUSED.to_string())
            }
        }
        Launch::Exe(path) => {
            if !path.is_absolute() || !path.extension().and_then(OsStr::to_str).is_some_and(|ext| ext.eq_ignore_ascii_case("exe")) {
                Err(EXE_REFUSED.to_string())
            } else if !path.is_file() {
                Err(format!("{} was not found.", path.display()))
            } else {
                Ok(())
            }
        }
    }
}

/// Opens the link or starts the program. It may block for a moment: run it on its own thread, never on the UI thread.
pub fn start(launch: &Launch) -> Result<(), String> {
    allowed(launch)?;
    match launch {
        Launch::Url(url) => shell_open(OsStr::new(url), None),
        Launch::Exe(path) => {
            let Some(dir) = path.parent() else { return Err(EXE_REFUSED.to_string()) };
            let mut command = Command::new(path);
            command.current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
                command.creation_flags(CREATE_NEW_PROCESS_GROUP);
            }
            match command.spawn() {
                // Dropping the child neither waits for it nor kills it, so the game keeps running on its own.
                Ok(_child) => Ok(()),
                // Windows then shows its administrator prompt.
                Err(err) if err.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED) => shell_open(path.as_os_str(), Some(dir)),
                Err(err) => Err(format!("Windows could not start it ({err}).")),
            }
        }
    }
}

/// Hands a link or program to Windows with the "open" verb.
#[cfg(windows)]
pub(crate) fn shell_open(target: &OsStr, dir: Option<&Path>) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    let target = wide(target);
    let verb = wide(OsStr::new("open"));
    let dir = dir.map(|d| wide(d.as_os_str()));
    // SAFETY: the reserved pointer must be null; this thread is ours and is uninitialised again below.
    let com = unsafe { CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) } >= 0;
    // SAFETY: every string is NUL-terminated UTF-16 that outlives the call; a null window, null parameters and a null folder are allowed.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    if com {
        // SAFETY: balances the successful CoInitializeEx above on the same thread.
        unsafe { CoUninitialize() };
    }
    let code = result as isize;
    if code > 32 {
        Ok(())
    } else if code == 31 {
        // SE_ERR_NOASSOC: Steam or the Epic launcher is not installed.
        Err("No program on this PC opens this kind of link.".to_string())
    } else {
        Err(format!("Windows could not open it (error {code})."))
    }
}

#[cfg(not(windows))]
pub(crate) fn shell_open(_target: &OsStr, _dir: Option<&Path>) -> Result<(), String> {
    Err("Only works on Windows.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn missing() -> PathBuf {
        std::env::temp_dir().join(format!("zu-launch-missing-{}", std::process::id())).join("Game.EXE")
    }

    #[test]
    fn links_and_play_targets_follow_the_electron_order() {
        assert_eq!(run_url("620"), "steam://run/620");
        assert_eq!(uninstall_url("620"), "steam://uninstall/620");
        assert_eq!(store_page_url("620"), "https://store.steampowered.com/app/620");

        let steam = Game { store: Store::Steam, app: "620".into(), ..Default::default() };
        assert_eq!(play_target(&steam), Some(Launch::Url("steam://run/620".into())));

        let link = "com.epicgames.launcher://apps/Swift?action=launch&silent=true";
        let epic = Game { store: Store::Epic, launch: link.into(), ..Default::default() };
        assert_eq!(play_target(&epic), Some(Launch::Url(link.into())));

        let both = Game { store: Store::Steam, launch: link.into(), app: "620".into(), ..Default::default() };
        assert_eq!(play_target(&both), Some(Launch::Url(link.into())));

        let custom = Game { store: Store::Custom, path: r"C:\Games\Game.exe".into(), ..Default::default() };
        assert_eq!(play_target(&custom), Some(Launch::Exe(PathBuf::from(r"C:\Games\Game.exe"))));

        let custom_empty = Game { store: Store::Custom, ..Default::default() };
        assert_eq!(play_target(&custom_empty), None);
        let epic_empty = Game { store: Store::Epic, ..Default::default() };
        assert_eq!(play_target(&epic_empty), None);
        let steam_path = Game { store: Store::Steam, path: r"C:\Games\Game.exe".into(), ..Default::default() };
        assert_eq!(play_target(&steam_path), None);
    }

    #[test]
    fn only_known_links_are_allowed() {
        let url = |text: &str| allowed(&Launch::Url(text.to_string()));
        for good in [
            "steam://run/620",
            "steam://uninstall/620",
            "https://store.steampowered.com/app/620",
            "com.epicgames.launcher://apps/91b9a3ac7cda40718addd961fddfadca%3A947174e4cc824f7aafaece1f54c033b9%3ASwift?action=launch&silent=true",
        ] {
            assert_eq!(url(good), Ok(()), "{good}");
        }
        let refused = [
            "file:///C:/Windows/notepad.exe",
            "cmd",
            "steam://run/",
            "steam://run/1 x",
            "steam://run/1/",
            "STEAM://run/620",
            "steam://open/console",
            "http://store.steampowered.com/app/620",
            "https://store.steampowered.com/app/620/extra",
            "com.epicgames.launcher://apps/",
            "com.epicgames.launcher://apps/a b",
            "com.epicgames.launcher://apps/a\"b",
            "com.epicgames.launcher://apps/a\nb",
        ];
        for bad in refused {
            assert_eq!(url(bad), Err(LINK_REFUSED.to_string()), "{bad:?}");
        }
        assert_eq!(url(&format!("{EPIC_PREFIX}{}", "a".repeat(2048))), Err(LINK_REFUSED.to_string()));
        assert_eq!(url(&format!("{EPIC_PREFIX}{}", "a".repeat(2047))), Ok(()));
    }

    #[test]
    fn only_full_paths_to_existing_exe_files_are_allowed() {
        let exe = |path: PathBuf| allowed(&Launch::Exe(path));
        assert_eq!(exe(PathBuf::from("game.exe")), Err(EXE_REFUSED.to_string()));
        assert_eq!(exe(std::env::temp_dir().join("notes.txt")), Err(EXE_REFUSED.to_string()));
        assert_eq!(exe(std::env::temp_dir().join("noext")), Err(EXE_REFUSED.to_string()));
        let missing = missing();
        assert_eq!(exe(missing.clone()), Err(format!("{} was not found.", missing.display())));
    }

    #[test]
    fn start_refuses_before_doing_anything() {
        assert_eq!(start(&Launch::Url("file:///C:/Windows/notepad.exe".into())), Err(LINK_REFUSED.to_string()));
        assert_eq!(start(&Launch::Exe(std::env::temp_dir().join("notes.txt"))), Err(EXE_REFUSED.to_string()));
        let missing = missing();
        assert_eq!(start(&Launch::Exe(missing.clone())), Err(format!("{} was not found.", missing.display())));
    }
}
