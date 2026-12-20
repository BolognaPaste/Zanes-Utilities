//! App lock: the cases of test/unit/lock-throttle.test.js against the Rust port, the password file's rules, and a
//! test that swaps password files with the Electron app's own code in both directions.

use std::fs;
use std::path::{Path, PathBuf};

use zanes_utilities::lock::{AppLock, COST, Config, Cost, FILE, Refused, bad_new, derive, load, save};

const PW: &str = "correct horse";

/// A throwaway folder under the temp folder, removed when the test ends.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("zu-lock-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn file(&self) -> PathBuf {
        self.0.join(FILE)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A lock with `PW` set at the lowest cost the file allows, so checks are quick.
fn configured(sandbox: &Sandbox) -> AppLock {
    let salt = [7u8; 16];
    let cost = Cost { n: 1024, r: 8, p: 1 };
    let hash = derive(PW, &salt, cost).unwrap();
    save(&sandbox.file(), &Config { salt: hex(&salt), hash: hex(&*hash), n: 1024, r: 8, p: 1, auto: 0 }).unwrap();
    AppLock::load(&sandbox.0)
}

fn wrong(wait: u64) -> Result<(), Refused> {
    Err(Refused { error: "Wrong password.".to_owned(), wait })
}

#[test]
fn check_right_password_succeeds_wrong_password_reports_a_wait_only_from_the_5th_failure() {
    let sandbox = Sandbox::new("check");
    let mut lock = configured(&sandbox);
    let now = 1_000_000;
    assert_eq!(lock.check(PW, now), Ok(()));
    for _ in 1..=4 {
        assert_eq!(lock.check("nope", now), wrong(0));
    }
    assert_eq!(lock.check("nope", now), wrong(5));
    let blocked = lock.check(PW, now).unwrap_err();
    assert_eq!(blocked, Refused { error: "Too many wrong attempts.".to_owned(), wait: 5 });
    assert_eq!(blocked.message(), "Too many wrong attempts. Try again in 5 s.");
    // A blocked attempt is not counted, even a wrong one.
    assert_eq!(lock.check("nope", now + 1000).unwrap_err().wait, 4);
    assert_eq!(lock.throttle().0, 5);
}

#[test]
fn check_the_wait_doubles_with_each_further_failure_and_is_capped_at_5_minutes() {
    let sandbox = Sandbox::new("doubling");
    let mut lock = configured(&sandbox);
    let mut now = 2_000_000;
    for _ in 0..5 {
        let _ = lock.check("x", now);
    }
    let mut waits = Vec::new();
    for _ in 0..8 {
        now = lock.throttle().1;
        waits.push(lock.check("x", now).unwrap_err().wait);
    }
    assert_eq!(waits, [10, 20, 40, 80, 160, 300, 300, 300]);
}

#[test]
fn check_a_correct_password_after_the_wait_clears_the_failure_count() {
    let sandbox = Sandbox::new("clear");
    let mut lock = configured(&sandbox);
    for _ in 0..5 {
        let _ = lock.check("x", 3_000_000);
    }
    assert_eq!(lock.check(PW, 3_006_000), Ok(()));
    assert_eq!(lock.throttle().0, 0);
}

#[test]
fn check_oversized_inputs_are_simply_wrong() {
    let sandbox = Sandbox::new("oversized");
    let mut lock = configured(&sandbox);
    assert_eq!(lock.check(&"x".repeat(300), 4_000_000), wrong(0));
    assert_eq!(lock.check("", 4_000_000), wrong(0));
    // The limit counts as JavaScript does: an emoji is two.
    assert_eq!(lock.check(&"\u{1f512}".repeat(129), 4_000_000), wrong(0));
}

#[test]
fn check_without_a_configured_password_it_refuses() {
    let sandbox = Sandbox::new("unset");
    let mut lock = AppLock::load(&sandbox.0);
    assert!(!lock.enabled());
    assert_eq!(lock.check("anything", 0), Err(Refused { error: "No password is set.".to_owned(), wait: 0 }));
}

#[test]
fn bad_new_enforces_the_length_rules() {
    assert_eq!(bad_new("", 4).as_deref(), Some("Use at least 4 characters."));
    assert_eq!(bad_new("abc", 4).as_deref(), Some("Use at least 4 characters."));
    assert_eq!(bad_new(&"x".repeat(129), 4).as_deref(), Some("That password is too long."));
    assert_eq!(bad_new("abcd", 4), None);
    assert_eq!(bad_new(&"x".repeat(128), 4), None);
}

#[test]
fn load_rejects_tampered_or_unsafe_config_files_and_accepts_a_valid_one() {
    let sandbox = Sandbox::new("load");
    let file = sandbox.file();
    let good = Config { salt: "a".repeat(32), hash: "b".repeat(128), n: 16384, r: 8, p: 1, auto: 10 };
    save(&file, &good).unwrap();
    assert_eq!(load(&file), Some(good.clone()));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        format!(r#"{{"v":1,"salt":"{}","hash":"{}","N":16384,"r":8,"p":1,"auto":10}}"#, good.salt, good.hash),
        "the same JSON the Electron app writes"
    );
    for (bad, why) in [
        (Config { n: 3000, ..good.clone() }, "N must be a power of two"),
        (Config { n: 1 << 20, ..good.clone() }, "N above the cap is refused"),
        (Config { n: 512, ..good.clone() }, "N below the floor is refused"),
        (Config { r: 17, ..good.clone() }, "r above the cap is refused"),
        (Config { p: 0, ..good.clone() }, "p must be at least 1"),
        (Config { salt: "a".repeat(30), ..good.clone() }, "a salt shorter than 32 hex digits is refused"),
        (Config { hash: "z".repeat(128), ..good.clone() }, "the hash must be hex"),
    ] {
        save(&file, &bad).unwrap();
        assert_eq!(load(&file), None, "{why}");
    }
    save(&file, &Config { auto: 7, ..good.clone() }).unwrap();
    assert_eq!(load(&file).unwrap().auto, 0, "unknown auto-lock minutes fall back to off");
    fs::write(&file, "not json").unwrap();
    assert_eq!(load(&file), None);
    fs::write(&file, r#"{"salt":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","hash":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","N":1024.0,"r":8,"p":1}"#)
        .unwrap();
    assert_eq!(load(&file).map(|c| (c.n, c.auto)), Some((1024, 0)), "whole numbers written as 1024.0 and a missing auto are accepted");
}

#[test]
fn setting_changing_and_removing_the_password() {
    let sandbox = Sandbox::new("set");
    let mut lock = AppLock::load(&sandbox.0);
    assert_eq!(lock.set("abc", "", 0).unwrap_err().error, "Use at least 4 characters.");
    assert_eq!(lock.set_auto(5).unwrap_err().error, "Set a password first.");
    lock.set("first password", "", 0).unwrap();
    assert!(lock.enabled());
    let saved = load(&sandbox.file()).expect("a valid file was written");
    assert_eq!((saved.n, saved.r, saved.p, saved.salt.len(), saved.hash.len()), (COST.n, COST.r, COST.p, 32, 128));

    lock.set_auto(15).unwrap();
    assert_eq!(lock.set_auto(7).unwrap_err().error, "Choose one of the listed times.");
    assert_eq!(AppLock::load(&sandbox.0).auto(), 15, "the auto-lock time is saved");

    // Changing needs the current password, and keeps the auto-lock time.
    assert_eq!(lock.set("second password", "wrong", 0), wrong(0));
    lock.set("second password", "first password", 0).unwrap();
    let mut reloaded = AppLock::load(&sandbox.0);
    assert_eq!(reloaded.auto(), 15);
    assert!(reloaded.check("first password", 0).is_err());
    assert_eq!(reloaded.check("second password", 0), Ok(()));
    assert_ne!(load(&sandbox.file()).unwrap().salt, saved.salt, "a new password gets a new salt");

    assert_eq!(lock.remove("first password", 0), wrong(0));
    lock.remove("second password", 0).unwrap();
    assert!(!lock.enabled() && !sandbox.file().exists());
    assert_eq!(lock.remove("anything", 0), Ok(()), "removing when nothing is set is fine");
}

#[test]
fn passwords_are_compared_in_their_composed_unicode_form() {
    let sandbox = Sandbox::new("nfc");
    let mut lock = AppLock::load(&sandbox.0);
    // "café" with a ready-made é, then typed as e + combining accent: the same password.
    lock.set("caf\u{e9} au lait", "", 0).unwrap();
    assert_eq!(lock.check("cafe\u{301} au lait", 0), Ok(()));
}

#[test]
fn a_damaged_password_file_means_no_lock() {
    let sandbox = Sandbox::new("damaged");
    fs::write(sandbox.file(), b"{\"salt\":1}").unwrap();
    assert!(!AppLock::load(&sandbox.0).enabled());
    assert_eq!(AppLock::load(&sandbox.0).dir(), sandbox.0.as_path());
}

// ---------------------------------------------------------------------------------------------------------------------
// Both apps, one password file

fn node(args: &[&std::ffi::OsStr], password: &str) -> serde_json::Value {
    let script = Path::new(&std::env::var_os("ZU_COMPAT_FIXTURES").expect("Run tests/interop.ps1")).join("lock-interop.js");
    let run = std::process::Command::new("node")
        .arg(script)
        .args(args)
        .env("ZU_LOCK_PASSWORD", password)
        .output()
        .expect("node must be installed to check the lock against the Electron app");
    assert!(run.status.success(), "lock-interop.js failed: {}", String::from_utf8_lossy(&run.stderr));
    serde_json::from_slice(&run.stdout).expect("the script prints JSON")
}

#[test]
#[ignore = "run tests/interop.ps1 for the external 2.7.0 compatibility fixture"]
fn the_electron_app_and_this_one_accept_each_others_password_files() {
    let sandbox = Sandbox::new("interop");
    let file = sandbox.file();
    let password = "Gr\u{fc}ner Tee \u{1f512} 42";

    // A file written by the Electron code, at the real cost, unlocks here, and its auto-lock time is kept.
    node(&[std::ffi::OsStr::new("write"), file.as_os_str(), std::ffi::OsStr::new("16384")], password);
    let mut lock = AppLock::load(&sandbox.0);
    assert!(lock.enabled());
    assert_eq!(lock.auto(), 15);
    assert_eq!(lock.check(password, 0), Ok(()));
    assert!(lock.check("Gr\u{fc}ner Tee", 0).is_err());

    // A password set here unlocks the Electron app, and a wrong one does not.
    lock.set("set in the native app", password, 0).unwrap();
    let electron = node(&[std::ffi::OsStr::new("check"), file.as_os_str()], "set in the native app");
    assert_eq!(electron, serde_json::json!({ "ok": true, "auto": 15, "N": 16384 }));
    assert_eq!(node(&[std::ffi::OsStr::new("check"), file.as_os_str()], password)["ok"], false);
}
