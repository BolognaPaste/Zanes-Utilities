//! Data protection: the sealed file format, where the keys live and how they move, the three ways of protecting
//! them, the app lock rules that come with a data password, and swapping files and keys with the Electron app's own
//! code in both directions.

use std::fs;
use std::path::{Path, PathBuf};

use zanes_utilities::history::History;
use zanes_utilities::keystore::{Keystore, LOC, Mode};
use zanes_utilities::lock::{AppLock, FILE};
use zanes_utilities::protect::{Method, Protection, is_sealed};
use zanes_utilities::settings::{Appearance, Settings, Skin};
use zanes_utilities::shred::Stats;

const PW: &str = "correct horse";

/// A throwaway folder under the temp folder, removed when the test ends.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("zu-protect-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Protection as the app starts it, but with the keys kept plain (no Windows), like a PC without DPAPI.
    fn plain(&self) -> Protection {
        Protection::start_with(Keystore::without_windows(&self.0))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Every file under `dir` except the locator and the data files, i.e. the key file and its decoys.
fn key_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, top: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, top, out);
            } else if path.parent() != Some(top) {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn files_are_sealed_twice_padded_and_read_back() {
    let sandbox = Sandbox::new("seal");
    let protection = sandbox.plain();
    let status = protection.status();
    assert!(status.on && !status.pending);
    assert_eq!(status.method, Method::Plain);

    let file = sandbox.file("history.json");
    protection.write(&file, b"[\"secret scan\"]").unwrap();
    let bytes = fs::read(&file).unwrap();
    assert!(bytes.starts_with(b"ZUE2"), "the outer layer is on the outside");
    assert!(is_sealed(&bytes));
    assert_eq!(bytes.len(), 32 + 4096, "the size is padded up to 4096 bytes");
    assert!(!bytes.windows(6).any(|w| w == b"secret"), "nothing readable is left");
    assert_eq!(protection.read(&file).unwrap(), b"[\"secret scan\"]");

    // A small and a larger file are the same size on disk.
    protection.write(&file, &[b'x'; 3000]).unwrap();
    assert_eq!(fs::read(&file).unwrap().len(), 32 + 4096);
    protection.write(&file, &[b'x'; 5000]).unwrap();
    assert_eq!(fs::read(&file).unwrap().len(), 32 + 8192);

    // Two writes of the same text differ (fresh nonces).
    protection.write(&file, b"same").unwrap();
    let first = fs::read(&file).unwrap();
    protection.write(&file, b"same").unwrap();
    assert_ne!(first, fs::read(&file).unwrap());
}

#[test]
fn keys_move_every_start_and_the_data_still_opens() {
    let sandbox = Sandbox::new("move");
    let protection = sandbox.plain();
    let keys = key_files(&sandbox.0);
    assert_eq!(keys.len(), 4, "one key file and three decoys: {keys:?}");
    assert!(sandbox.file(LOC).exists());
    protection.write(&sandbox.file("settings.json"), br#"{"skin":"bridge"}"#).unwrap();
    drop(protection);

    let again = sandbox.plain();
    let moved = key_files(&sandbox.0);
    assert_eq!(moved.len(), 4, "the old key files were removed: {moved:?}");
    assert!(moved.iter().all(|path| !keys.contains(path)), "every key file is in a new place");
    assert_eq!(again.read(&sandbox.file("settings.json")).unwrap(), br#"{"skin":"bridge"}"#);
}

#[test]
fn plain_files_from_before_are_encrypted_at_start() {
    let sandbox = Sandbox::new("upgrade");
    let mut settings = Settings::load(sandbox.file("settings.json"));
    settings.appearance = Appearance { skin: Skin::Bridge, animate: false };
    settings.save();
    fs::write(sandbox.file("shred-stats.json"), br#"{"bytes":10,"files":1,"folders":0,"last":5}"#).unwrap();
    assert!(!is_sealed(&fs::read(sandbox.file("settings.json")).unwrap()));

    let protection = sandbox.plain();
    for name in ["settings.json", "shred-stats.json"] {
        assert!(fs::read(sandbox.file(name)).unwrap().starts_with(b"ZUE2"), "{name} is sealed now");
    }
    let settings = Settings::load_with(sandbox.file("settings.json"), protection.clone());
    assert_eq!(settings.appearance, Appearance { skin: Skin::Bridge, animate: false });
    assert_eq!(Stats::load_with(sandbox.file("shred-stats.json"), protection).totals.files, 1);
}

#[test]
fn files_sealed_with_other_keys_do_not_open() {
    let one = Sandbox::new("other-a");
    let two = Sandbox::new("other-b");
    let first = one.plain();
    first.write(&one.file("history.json"), b"[]").unwrap();
    fs::copy(one.file("history.json"), two.file("history.json")).unwrap();
    let second = two.plain();
    assert!(second.read(&two.file("history.json")).is_err());
    // The history then reads as empty rather than failing.
    assert!(History::load_with(two.file("history.json"), second).scans.is_empty());
}

#[test]
fn a_damaged_locator_is_set_aside_and_new_keys_are_made() {
    let sandbox = Sandbox::new("damaged");
    drop(sandbox.plain());
    // A locator that points nowhere is kept as zu-loc.bin.old.
    fs::write(sandbox.file(LOC), br#"{"v":2,"m":"plain","p":"AAAA"}"#).unwrap();
    let protection = sandbox.plain();
    assert!(protection.status().on);
    assert!(sandbox.0.join(format!("{LOC}.old")).exists());
    drop(protection);
    // One that is not even JSON is simply replaced, as in the original.
    fs::write(sandbox.file(LOC), b"{not json").unwrap();
    assert!(sandbox.plain().status().on);
    assert_eq!(Keystore::without_windows(&sandbox.0).peek_mode(), Some(Mode::Plain));
}

#[cfg(windows)]
#[test]
fn windows_protects_the_keys_where_it_can() {
    let sandbox = Sandbox::new("dpapi");
    let protection = Protection::start(&sandbox.0);
    assert_eq!(protection.status().method, Method::Windows);
    assert_eq!(Keystore::new(&sandbox.0).peek_mode(), Some(Mode::Windows));
    protection.write(&sandbox.file("history.json"), b"[]").unwrap();
    let locator = fs::read_to_string(sandbox.file(LOC)).unwrap();
    assert!(locator.starts_with(r#"{"v":2,"m":"dpapi","p":""#), "{locator}");
    drop(protection);
    assert_eq!(Protection::start(&sandbox.0).read(&sandbox.file("history.json")).unwrap(), b"[]");
}

#[test]
fn a_data_password_locks_everything_until_it_is_given() {
    let sandbox = Sandbox::new("password");
    let protection = sandbox.plain();
    protection.write(&sandbox.file("history.json"), b"[1]").unwrap();
    assert_eq!(protection.change_password(PW, "whatever1").unwrap_err(), "Not available right now.");
    protection.use_password(PW).unwrap();
    assert!(protection.password_mode());
    assert_eq!(protection.use_password(PW).unwrap_err(), "Not available right now.", "already in use");
    assert!(protection.unlock_with_password(PW), "a right password checks out while open");
    assert!(!protection.unlock_with_password("wrong one"));
    assert!(!protection.take_unlocked(), "it was open all along");
    drop(protection);

    let locked = sandbox.plain();
    let status = locked.status();
    assert!(status.pending && !status.on);
    assert_eq!(status.method, Method::Password);
    assert!(locked.read(&sandbox.file("history.json")).is_err(), "nothing opens before the password");
    let before = fs::read(sandbox.file("history.json")).unwrap();
    assert!(locked.write(&sandbox.file("history.json"), b"[]").is_err(), "and nothing is written");
    assert_eq!(fs::read(sandbox.file("history.json")).unwrap(), before);
    assert!(locked.write(&sandbox.file("settings.json"), b"{}").is_err());
    assert!(!sandbox.file("settings.json").exists(), "no plain copy appears");

    assert!(!locked.unlock_with_password("wrong one"));
    assert!(!locked.unlock_with_password(""));
    assert!(locked.unlock_with_password(PW));
    assert!(locked.take_unlocked());
    assert!(!locked.take_unlocked(), "only once");
    assert_eq!(locked.read(&sandbox.file("history.json")).unwrap(), b"[1]");

    assert_eq!(locked.change_password("wrong one", "battery staple").unwrap_err(), "Wrong password.");
    locked.change_password(PW, "battery staple").unwrap();
    drop(locked);
    let changed = sandbox.plain();
    assert!(!changed.unlock_with_password(PW));
    assert!(changed.unlock_with_password("battery staple"));

    assert_eq!(changed.use_windows(PW).unwrap_err(), "Wrong password.");
    changed.use_windows("battery staple").unwrap();
    assert_eq!(changed.status().method, Method::Plain, "back to what this PC can do");
    drop(changed);
    let back = sandbox.plain();
    assert!(back.status().on && !back.status().pending);
    assert_eq!(back.read(&sandbox.file("history.json")).unwrap(), b"[1]");
}

#[test]
fn the_app_lock_follows_the_data_password() {
    let sandbox = Sandbox::new("lock");
    let mut lock = AppLock::load_with(&sandbox.0, sandbox.plain());
    assert!(!lock.enabled());
    assert_eq!(lock.use_data_password("short", "", 0).unwrap_err().error, "Use at least 8 characters.");
    lock.use_data_password(PW, "", 0).unwrap();
    assert!(lock.enabled() && lock.data_password());
    assert!(sandbox.file(FILE).exists(), "the lock file is written with the same password");
    assert_eq!(lock.use_data_password(PW, PW, 0).unwrap_err().error, "A password is already in use.");
    assert_eq!(
        lock.remove(PW, 0).unwrap_err().error,
        "This password also protects your saved data. Switch Data protection back to your Windows account first."
    );
    assert_eq!(lock.set("abcdefg", PW, 0).unwrap_err().error, "Use at least 8 characters.");
    lock.set("battery staple", PW, 0).unwrap();
    drop(lock);

    // A fresh start: the lock file is lost, but the data password still locks the app and is checked against the keys.
    fs::remove_file(sandbox.file(FILE)).unwrap();
    let protection = sandbox.plain();
    let mut lock = AppLock::load_with(&sandbox.0, protection.clone());
    assert!(lock.enabled(), "the data password alone locks the app");
    assert_eq!(lock.unlock(PW, 0).unwrap_err().error, "Wrong password.");
    lock.unlock("battery staple", 0).unwrap();
    assert!(protection.status().on, "unlocking opened the data's keys");
    assert!(sandbox.file(FILE).exists(), "and wrote the lock file again");

    lock.use_windows("battery staple", 0).unwrap();
    assert!(!lock.data_password());
    assert!(lock.enabled(), "the app lock keeps its password");
    lock.check("battery staple", 0).unwrap();
    lock.remove("battery staple", 0).unwrap();
    assert!(!lock.enabled());
}

#[test]
fn switching_to_a_data_password_needs_the_current_lock_password() {
    let sandbox = Sandbox::new("lock-first");
    let mut lock = AppLock::load_with(&sandbox.0, sandbox.plain());
    lock.set("open sesame", "", 0).unwrap();
    assert_eq!(lock.use_data_password(PW, "guess", 0).unwrap_err().error, "Wrong password.");
    assert!(!lock.data_password());
    lock.use_data_password(PW, "open sesame", 0).unwrap();
    assert!(lock.check(PW, 0).is_ok(), "the data password is the lock password now");
    assert!(lock.check("open sesame", 0).is_err());
}

#[test]
fn without_keys_an_encrypted_file_is_never_replaced_by_a_plain_one() {
    let one = Sandbox::new("off-a");
    one.plain().write(&one.file("history.json"), b"[\"kept\"]").unwrap();
    let sandbox = Sandbox::new("off-b");
    fs::copy(one.file("history.json"), sandbox.file("history.json")).unwrap();
    // A folder where the locator should be: the keys cannot be written, so encryption cannot start.
    fs::create_dir(sandbox.file(LOC)).unwrap();
    let off = sandbox.plain();
    assert_eq!(off.status().method, Method::Off);
    assert!(!off.status().on && !off.status().pending);

    let before = fs::read(sandbox.file("history.json")).unwrap();
    let mut history = History::load_with(sandbox.file("history.json"), off.clone());
    assert!(history.scans.is_empty(), "the encrypted history cannot be read");
    history.clear();
    assert!(history.save_failed, "and saving over it is refused");
    assert_eq!(fs::read(sandbox.file("history.json")).unwrap(), before, "the encrypted file is untouched");

    // A file that was never encrypted is still saved the normal way.
    off.write(&sandbox.file("settings.json"), b"{}").unwrap();
    assert_eq!(fs::read(sandbox.file("settings.json")).unwrap(), b"{}");
}

#[test]
fn a_forgotten_data_password_needs_both_files_deleted() {
    let sandbox = Sandbox::new("forgot");
    let mut lock = AppLock::load_with(&sandbox.0, sandbox.plain());
    lock.use_data_password(PW, "", 0).unwrap();
    lock.protection().write(&sandbox.file("history.json"), b"[1]").unwrap();
    drop(lock);

    // Deleting only the key locator is not enough: the lock file holds the same forgotten password.
    fs::remove_file(sandbox.file(LOC)).unwrap();
    let lock = AppLock::load_with(&sandbox.0, sandbox.plain());
    assert!(lock.enabled(), "still locked with the forgotten password");
    drop(lock);

    // With both gone the app starts fresh and unlocked; the old data stays sealed with the lost keys.
    fs::remove_file(sandbox.file(FILE)).unwrap();
    let protection = sandbox.plain();
    let lock = AppLock::load_with(&sandbox.0, protection.clone());
    assert!(!lock.enabled());
    assert!(protection.status().on);
    assert!(History::load_with(sandbox.file("history.json"), protection).scans.is_empty());
}

// ---- Interop with the Electron app ----------------------------------------------------------------------------------

fn node(args: &[&std::ffi::OsStr], password: Option<&str>) -> serde_json::Value {
    let script = Path::new(&std::env::var_os("ZU_COMPAT_FIXTURES").expect("Run tests/interop.ps1")).join("protect-interop.js");
    let mut command = std::process::Command::new("node");
    command.arg(script).args(args).env_remove("ZU_PROTECT_PASSWORD");
    if let Some(password) = password {
        command.env("ZU_PROTECT_PASSWORD", password);
    }
    let run = command.output().expect("node is on the PATH");
    assert!(run.status.success(), "protect-interop.js failed: {}", String::from_utf8_lossy(&run.stderr));
    serde_json::from_slice(&run.stdout).expect("the script prints JSON")
}

#[test]
#[ignore = "run tests/interop.ps1 for the external 2.7.0 compatibility fixture"]
fn files_and_keys_swap_with_the_electron_app() {
    let sandbox = Sandbox::new("interop");
    let dir = sandbox.0.as_os_str();
    let text = "Gr\u{fc}\u{df}e \u{1f512} from Electron";

    // Electron makes the keys and seals a file; the Rust port opens both.
    node(&[std::ffi::OsStr::new("write"), dir, "history.json".as_ref(), text.as_ref()], None);
    let bytes = fs::read(sandbox.file("history.json")).unwrap();
    assert!(bytes.starts_with(b"ZUE2"));
    let protection = sandbox.plain();
    assert_eq!(protection.status().method, Method::Plain);
    assert_eq!(protection.read(&sandbox.file("history.json")).unwrap(), text.as_bytes());

    // The Rust port (having moved the keys) seals a file; Electron opens it.
    protection.write(&sandbox.file("settings.json"), "from Rust \u{2713}".as_bytes()).unwrap();
    drop(protection);
    let read = node(&["read".as_ref(), dir, "settings.json".as_ref()], None);
    assert_eq!(read["text"], "from Rust \u{2713}");

    // Electron locks the keys with a password; the Rust port needs it and opens them with it.
    node(&["use-password".as_ref(), dir], Some(PW));
    let locked = sandbox.plain();
    assert!(locked.status().pending);
    assert!(!locked.unlock_with_password("wrong password"));
    assert!(locked.unlock_with_password(PW));
    assert_eq!(locked.read(&sandbox.file("settings.json")).unwrap(), "from Rust \u{2713}".as_bytes());

    // The Rust port changes the password; Electron opens the keys with the new one.
    locked.change_password(PW, "battery staple").unwrap();
    locked.write(&sandbox.file("history.json"), b"[\"rust\"]").unwrap();
    drop(locked);
    let status = node(&["status".as_ref(), dir], Some("battery staple"));
    assert_eq!(status["method"], "password");
    assert_eq!(status["on"], true);
    let read = node(&["read".as_ref(), dir, "history.json".as_ref()], Some("battery staple"));
    assert_eq!(read["text"], "[\"rust\"]");
}
