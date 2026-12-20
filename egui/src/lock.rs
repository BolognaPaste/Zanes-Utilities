//! App lock: the whole app behind a password, asked for at every start, on demand, and after a chosen time without
//! keyboard or mouse use.
//!
//! Ported from the Electron app's lock-ipc.js. The password file (`app-lock.json`) has the same format: an scrypt
//! hash of the password (in NFC form) with its salt and cost, and the auto-lock time. Like the original it keeps
//! people out of the app and encrypts nothing itself. When Data protection locks the saved data with a password
//! (`protect.rs`), that password is the lock's password too, and checking it is what opens the data's keys.
//!
//! Wrong passwords are throttled: from the fifth one in a row, each attempt has to wait 5 s, then 10, 20 and so on,
//! up to 5 minutes.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use crate::keystore::MIN_PW;
use crate::protect::Protection;
use crate::store::{random_bytes, write_whole};

/// The file the password is kept in.
pub const FILE: &str = "app-lock.json";
/// The auto-lock choices, in minutes. 0 is "never".
pub const AUTO_MINUTES: [u32; 7] = [0, 1, 5, 10, 15, 30, 60];
/// The shortest password allowed.
pub const MIN_LEN: usize = 4;
const MAX_LEN: usize = 128;
/// Longer input than this is not even hashed; it counts as a wrong password.
const MAX_CHECKED: usize = 256;
/// The scrypt cost of new password hashes: N = 2^14, which needs 16 MB of memory.
pub const COST: Cost = Cost { n: 16_384, r: 8, p: 1 };
/// Wrong attempts allowed before the waiting starts.
const FREE_TRIES: u32 = 5;
const FIRST_WAIT_MS: i64 = 5_000;
const LONGEST_WAIT_MS: i64 = 300_000;

/// scrypt's cost settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    pub n: u32,
    pub r: u32,
    pub p: u32,
}

/// What `app-lock.json` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The salt, in hex.
    pub salt: String,
    /// The scrypt output, in hex.
    pub hash: String,
    #[serde(rename = "N")]
    pub n: u32,
    pub r: u32,
    pub p: u32,
    /// Lock after this many minutes without keyboard or mouse use. 0 is never.
    pub auto: u32,
}

impl Config {
    fn cost(&self) -> Cost {
        Cost { n: self.n, r: self.r, p: self.p }
    }
}

fn is_hex(text: &str) -> bool {
    (32..=256).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// Reads a password file, refusing one that was tampered with or asks for an unsafe cost. An auto-lock time
/// that is not one of the choices reads as "never".
pub fn load(path: &Path) -> Option<Config> {
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let text = |key: &str| json.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
    // A whole number, as JavaScript's Number.isInteger sees it (so 8.0 counts, 8.5 does not).
    let whole = |key: &str| {
        let value = json.get(key)?;
        value.as_u64().or_else(|| value.as_f64().filter(|n| n.fract() == 0.0 && *n >= 0.0).map(|n| n as u64))
    };
    let (salt, hash) = (text("salt")?, text("hash")?);
    let (n, r, p) = (whole("N")?, whole("r")?, whole("p")?);
    let ok = is_hex(&salt)
        && is_hex(&hash)
        && (1024..=131_072).contains(&n)
        && n.is_power_of_two()
        && (1..=16).contains(&r)
        && (1..=16).contains(&p);
    if !ok {
        return None;
    }
    let auto = whole("auto").and_then(|m| u32::try_from(m).ok()).filter(|m| AUTO_MINUTES.contains(m)).unwrap_or(0);
    Some(Config { salt, hash, n: n as u32, r: r as u32, p: p as u32, auto })
}

/// Writes a password file the way the original does: `v` first, then the settings.
pub fn save(path: &Path, config: &Config) -> std::io::Result<()> {
    #[derive(Serialize)]
    struct File<'a> {
        v: u8,
        #[serde(flatten)]
        config: &'a Config,
    }
    write_whole(path, &serde_json::to_vec(&File { v: 1, config })?)
}

/// The scrypt hash of a password: 64 bytes over its NFC form.
pub fn derive(password: &str, salt: &[u8], cost: Cost) -> Option<Zeroizing<[u8; 64]>> {
    let password: Zeroizing<String> = Zeroizing::new(password.nfc().collect());
    let log_n = u8::try_from(cost.n.checked_ilog2()?).ok()?;
    let params = scrypt::Params::new(log_n, cost.r, cost.p, 64).ok()?;
    let mut key = Zeroizing::new([0u8; 64]);
    scrypt::scrypt(password.as_bytes(), salt, &params, &mut *key).ok()?;
    Some(key)
}

/// The length JavaScript would give a string, which is what the original's limits count.
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Why a new password cannot be used, or `None` when it can.
pub fn bad_new(password: &str, min: usize) -> Option<String> {
    let length = js_len(password);
    if length < min {
        Some(format!("Use at least {min} characters."))
    } else if length > MAX_LEN {
        Some("That password is too long.".to_owned())
    } else {
        None
    }
}

/// Why a password was not accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub error: String,
    /// Seconds before the next try is allowed. 0 means right away.
    pub wait: u64,
}

impl Refused {
    fn new(error: impl Into<String>) -> Self {
        Self { error: error.into(), wait: 0 }
    }

    /// The message with the wait added, e.g. "Wrong password. Try again in 5 s."
    pub fn message(&self) -> String {
        if self.wait > 0 { format!("{} Try again in {} s.", self.error, self.wait) } else { self.error.clone() }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

/// Seconds left until `until`, rounded up.
fn seconds_until(until_ms: i64, now_ms: i64) -> u64 {
    u64::try_from(until_ms - now_ms).map_or(0, |ms| ms.div_ceil(1000))
}

/// The app lock's password and its throttle. The throttle lives in memory, as in the original.
#[derive(Debug)]
pub struct AppLock {
    path: PathBuf,
    config: Option<Config>,
    /// When the saved data's keys are locked with a password, that password is the lock's password too.
    protection: Protection,
    fails: u32,
    /// No attempt is checked before this moment (milliseconds since 1970).
    blocked_until: i64,
}

impl AppLock {
    /// Loads the lock from `dir`. A missing or damaged file means no password is set.
    pub fn load(dir: &Path) -> Self {
        Self::load_with(dir, Protection::none())
    }

    /// As `load`, tied to the app's data protection.
    pub fn load_with(dir: &Path, protection: Protection) -> Self {
        let path = dir.join(FILE);
        let config = if protection.is_database() { None } else { load(&path) };
        Self { path, config, protection, fails: 0, blocked_until: 0 }
    }

    /// True when a password is set, either the lock's own or the one that locks the saved data.
    pub fn enabled(&self) -> bool {
        self.config.is_some() || self.data_password()
    }

    /// True when the saved data is locked with the user's password, which then also opens the app.
    pub fn data_password(&self) -> bool {
        self.protection.password_mode()
    }

    /// The app's data protection.
    pub fn protection(&self) -> &Protection {
        &self.protection
    }

    /// The auto-lock time in minutes, 0 for never.
    pub fn auto(&self) -> u32 {
        if self.protection.is_database() {
            return self
                .protection
                .read(&self.dir().join("lock/idle"))
                .ok()
                .and_then(|v| v.try_into().ok())
                .map(u32::from_le_bytes)
                .filter(|m| AUTO_MINUTES.contains(m))
                .unwrap_or(0);
        }
        self.config.as_ref().map_or(0, |config| config.auto)
    }

    /// The folder the password file is in.
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }

    /// Wrong attempts in a row and when the next attempt is allowed (for tests).
    pub fn throttle(&self) -> (u32, i64) {
        (self.fails, self.blocked_until)
    }

    /// Checks a password at time `now_ms`, counting wrong ones toward the wait.
    /// With the data password, a right one also opens the saved data's keys if they are still waiting for it.
    pub fn check(&mut self, password: &str, now_ms: i64) -> Result<(), Refused> {
        if !self.enabled() {
            return Err(Refused::new("No password is set."));
        }
        if now_ms < self.blocked_until {
            return Err(Refused { error: "Too many wrong attempts.".to_owned(), wait: seconds_until(self.blocked_until, now_ms) });
        }
        let right = js_len(password) <= MAX_CHECKED
            && if self.protection.is_database() {
                self.protection.check_profile(password).map_err(|e| Refused::new(format!("Could not open the profile. {e}")))?
            } else if self.data_password() {
                self.protection.unlock_with_password(password)
            } else {
                self.config.as_ref().is_some_and(|config| {
                    unhex(&config.salt).zip(unhex(&config.hash)).is_some_and(|(salt, want)| {
                        derive(password, &salt, config.cost())
                            .is_some_and(|key| want.len() == key.len() && bool::from(key.ct_eq(&want[..])))
                    })
                })
            };
        if right {
            self.fails = 0;
            return Ok(());
        }
        self.fails += 1;
        if self.fails >= FREE_TRIES {
            let doublings = (self.fails - FREE_TRIES).min(10);
            self.blocked_until = now_ms + (FIRST_WAIT_MS << doublings).min(LONGEST_WAIT_MS);
        }
        Err(Refused { error: "Wrong password.".to_owned(), wait: seconds_until(self.blocked_until, now_ms) })
    }

    fn write(&mut self, password: &str, auto: u32) -> Result<(), Refused> {
        let mut salt = [0u8; 16];
        random_bytes(&mut salt).map_err(|_| Refused::new("Could not set the password."))?;
        let hash = derive(password, &salt, COST).ok_or_else(|| Refused::new("Could not set the password."))?;
        let next = Config { salt: hex(&salt), hash: hex(&*hash), n: COST.n, r: COST.r, p: COST.p, auto };
        save(&self.path, &next).map_err(|_| Refused::new("Could not save the password."))?;
        self.config = Some(next);
        self.fails = 0;
        self.blocked_until = 0;
        Ok(())
    }

    /// The shortest new password allowed: longer when it also locks the saved data.
    pub fn min_len(&self) -> usize {
        if self.protection.is_database() || self.data_password() { MIN_PW } else { MIN_LEN }
    }

    /// Sets a new password. When one is already set, `current` must be it. When the password also locks the saved
    /// data, the data's keys are locked with the new one as well.
    pub fn set(&mut self, password: &str, current: &str, now_ms: i64) -> Result<(), Refused> {
        if let Some(error) = bad_new(password, self.min_len()) {
            return Err(Refused::new(error));
        }
        if self.enabled() {
            self.check(current, now_ms)?;
        }
        if self.data_password() {
            self.protection.change_password(current, password).map_err(Refused::new)?;
        }
        if self.protection.is_database() {
            if !self.data_password() {
                self.protection.use_password(password).map_err(Refused::new)?;
            }
            return Ok(());
        }
        self.write(password, self.auto())
    }

    /// Opens the lock. With the data password and no lock file yet (the first start after the file was lost, or a
    /// password set by the other route), the lock file is written so both stay in step.
    pub fn unlock(&mut self, password: &str, now_ms: i64) -> Result<(), Refused> {
        self.check(password, now_ms)?;
        if !self.protection.is_database() && self.data_password() && self.config.is_none() {
            let _ = self.write(password, 0);
        }
        Ok(())
    }

    /// Locks the saved data's keys with a password instead of the Windows account. The password becomes the lock's
    /// password too. When a lock password is set, `current` must be it.
    pub fn use_data_password(&mut self, password: &str, current: &str, now_ms: i64) -> Result<(), Refused> {
        if self.data_password() {
            return Err(Refused::new("A password is already in use."));
        }
        if let Some(error) = bad_new(password, MIN_PW) {
            return Err(Refused::new(error));
        }
        if self.config.is_some() {
            self.check(current, now_ms)?;
        }
        self.protection.use_password(password).map_err(Refused::new)?;
        if !self.protection.is_database() {
            let _ = self.write(password, self.auto());
        }
        self.fails = 0;
        self.blocked_until = 0;
        Ok(())
    }

    /// Gives the saved data's keys back to the Windows account. The lock keeps its password.
    pub fn use_windows(&mut self, current: &str, now_ms: i64) -> Result<(), Refused> {
        if !self.data_password() {
            return Ok(());
        }
        self.check(current, now_ms)?;
        self.protection.use_windows(current).map_err(Refused::new)?;
        self.fails = 0;
        self.blocked_until = 0;
        Ok(())
    }

    /// Turns the lock off, after checking the current password. Not while the password also locks the saved data.
    pub fn remove(&mut self, current: &str, now_ms: i64) -> Result<(), Refused> {
        if self.protection.is_database() {
            return self.use_windows(current, now_ms);
        }
        if self.data_password() {
            return Err(Refused::new(
                "This password also protects your saved data. Switch Data protection back to your Windows account first.",
            ));
        }
        if !self.enabled() {
            return Ok(());
        }
        self.check(current, now_ms)?;
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Refused::new("Could not remove the password.")),
        }
        self.config = None;
        self.fails = 0;
        self.blocked_until = 0;
        Ok(())
    }

    /// Sets the auto-lock time. It must be one of `AUTO_MINUTES`.
    pub fn set_auto(&mut self, minutes: u32) -> Result<(), Refused> {
        if !AUTO_MINUTES.contains(&minutes) {
            return Err(Refused::new("Choose one of the listed times."));
        }
        if self.protection.is_database() && self.enabled() {
            return self.protection.write(&self.dir().join("lock/idle"), &minutes.to_le_bytes()).map_err(|e| Refused::new(e.to_string()));
        }
        let Some(config) = &self.config else { return Err(Refused::new("Set a password first.")) };
        let next = Config { auto: minutes, ..config.clone() };
        save(&self.path, &next).map_err(|_| Refused::new("Could not save the setting."))?;
        self.config = Some(next);
        Ok(())
    }
}

/// How long since the last keyboard or mouse input anywhere on the PC, in milliseconds.
#[cfg(windows)]
pub fn system_idle_ms() -> u64 {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: `info` is a valid LASTINPUTINFO with its size filled in, as the call requires.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return 0;
    }
    // SAFETY: GetTickCount takes no arguments and cannot fail. Both counters wrap after 49.7 days, hence wrapping_sub.
    u64::from(unsafe { GetTickCount() }.wrapping_sub(info.dwTime))
}

/// Idle time is not available off Windows, so auto-lock never fires there.
#[cfg(not(windows))]
pub fn system_idle_ms() -> u64 {
    0
}
