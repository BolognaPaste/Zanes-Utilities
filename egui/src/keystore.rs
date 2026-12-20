//! Where the data keys live and what protects them. Ported from the Electron app's keystore.js, with the same files.
//!
//! The two 32-byte data keys (the "bundle") are wrapped in one of three ways:
//! - `dpapi`: by Windows (DPAPI, tied to the signed-in account),
//! - `pw`: by a password of the user's own (scrypt N = 2^17, then AES-256-GCM),
//! - `plain`: not at all, when Windows cannot protect them.
//!
//! The wrapped keys sit in a file at a random path under the data folder, next to three look-alike decoys. A small
//! locator file (`zu-loc.bin`) says where, itself wrapped the same way. Every start writes the keys to a new random
//! place and shreds the old one.
//!
//! One difference from the original: there, "dpapi" goes through Electron's safeStorage; here it calls DPAPI
//! directly. The two apps keep their data in different folders, so they never read each other's DPAPI files.
//! The `pw` and `plain` files are the same in both, which the interop tests check.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde::Serialize;
use zeroize::Zeroizing;

use crate::lock::{Cost, derive};
use crate::store::random_bytes;

/// The locator file.
pub const LOC: &str = "zu-loc.bin";
/// The scrypt cost of new password wraps: N = 2^17, which needs 128 MB of memory.
pub const KDF: Cost = Cost { n: 131_072, r: 8, p: 1 };
/// The shortest password allowed for the keys.
pub const MIN_PW: usize = 8;
const DECOYS: usize = 3;
const EXT: [&str; 4] = [".dat", ".bin", ".db", ".cache"];

/// What protects the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The Windows account (DPAPI).
    Windows,
    /// Nothing: Windows could not protect them, so they are kept as they are.
    Plain,
    /// The user's own password.
    Password,
}

impl Mode {
    fn tag(self) -> &'static str {
        match self {
            Self::Windows => "dpapi",
            Self::Plain => "plain",
            Self::Password => "pw",
        }
    }

    fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "dpapi" => Some(Self::Windows),
            "plain" => Some(Self::Plain),
            "pw" => Some(Self::Password),
            _ => None,
        }
    }
}

/// The two data keys: `k1` encrypts the data, `k2` is where the outer layer's key comes from.
#[derive(Clone)]
pub struct Bundle {
    pub k1: Zeroizing<[u8; 32]>,
    pub k2: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for Bundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bundle(..)")
    }
}

impl Bundle {
    fn random() -> std::io::Result<Self> {
        let mut bundle = Self { k1: Zeroizing::new([0; 32]), k2: Zeroizing::new([0; 32]) };
        random_bytes(&mut *bundle.k1)?;
        random_bytes(&mut *bundle.k2)?;
        Ok(bundle)
    }

    fn raw(&self) -> Zeroizing<Vec<u8>> {
        let mut raw = Zeroizing::new(Vec::with_capacity(64));
        raw.extend_from_slice(&*self.k1);
        raw.extend_from_slice(&*self.k2);
        raw
    }

    fn from_raw(raw: &[u8]) -> Option<Self> {
        if raw.len() != 64 {
            return None;
        }
        let mut bundle = Self { k1: Zeroizing::new([0; 32]), k2: Zeroizing::new([0; 32]) };
        bundle.k1.copy_from_slice(&raw[..32]);
        bundle.k2.copy_from_slice(&raw[32..]);
        Some(bundle)
    }

    fn same(&self, other: &Self) -> bool {
        use subtle::ConstantTimeEq;
        bool::from(self.k1.ct_eq(&*other.k1) & self.k2.ct_eq(&*other.k2))
    }
}

/// Why the keys could not be loaded at start.
#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    /// The keys are locked with a password, so they wait for it.
    NeedPassword,
    Failed(String),
}

/// What trying a password gave.
#[derive(Debug)]
pub enum Unlocked {
    Keys(Bundle),
    /// Wrong password (or no password-locked keys at all).
    Wrong,
    /// The password was right but the key file is damaged or missing.
    Damaged,
}

/// Why the keys could not be wrapped again.
#[derive(Debug, PartialEq, Eq)]
pub enum RewrapError {
    Wrong,
    Failed(String),
}

impl RewrapError {
    /// The message the original shows.
    pub fn message(&self) -> String {
        match self {
            Self::Wrong => "Wrong password.".to_owned(),
            Self::Failed(error) => error.clone(),
        }
    }
}

/// The locator file's contents.
struct Locator {
    mode: Mode,
    /// The wrapped pointer, in base64.
    p: String,
    /// Password mode only: the salt (base64) and the scrypt cost.
    salt: Option<String>,
    cost: Option<Cost>,
}

#[derive(Serialize)]
struct LocatorFile<'a> {
    v: u8,
    m: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    s: Option<String>,
    #[serde(rename = "N", skip_serializing_if = "Option::is_none")]
    n: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    r: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pp: Option<u32>,
    p: String,
}

#[derive(Serialize)]
struct KeyFile<'a> {
    v: u8,
    m: &'a str,
    b: &'a str,
}

/// Where the key file and the decoys are, relative to the data folder.
#[derive(Clone, Debug, Serialize)]
struct Pointer {
    k: String,
    d: Vec<String>,
}

/// The two keys a password gives: one for the locator, one for the key file.
struct Kek {
    loc: Zeroizing<[u8; 32]>,
    wrap: Zeroizing<[u8; 32]>,
}

fn kdf(password: &str, salt: &[u8], cost: Cost) -> Option<Kek> {
    let key = derive(password, salt, cost)?;
    let mut kek = Kek { loc: Zeroizing::new([0; 32]), wrap: Zeroizing::new([0; 32]) };
    kek.loc.copy_from_slice(&key[..32]);
    kek.wrap.copy_from_slice(&key[32..]);
    Some(kek)
}

/// AES-256-GCM in the original's layout: nonce, tag, then the ciphertext.
pub(crate) fn gcm_seal(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
    let mut iv = [0u8; 12];
    random_bytes(&mut iv).ok()?;
    let sealed = Aes256Gcm::new(key.into()).encrypt(Nonce::from_slice(&iv), Payload { msg: plain, aad }).ok()?;
    let (ct, tag) = sealed.split_at(sealed.len() - 16);
    let mut out = Vec::with_capacity(28 + ct.len());
    out.extend_from_slice(&iv);
    out.extend_from_slice(tag);
    out.extend_from_slice(ct);
    Some(out)
}

pub(crate) fn gcm_open(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if sealed.len() < 28 {
        return None;
    }
    let mut joined = Vec::with_capacity(sealed.len() - 12);
    joined.extend_from_slice(&sealed[28..]);
    joined.extend_from_slice(&sealed[12..28]);
    Aes256Gcm::new(key.into()).decrypt(Nonce::from_slice(&sealed[..12]), Payload { msg: &joined, aad }).ok().map(Zeroizing::new)
}

/// A random whole number below `n`, without modulo bias.
fn below(n: u32) -> u32 {
    let zone = u32::MAX - u32::MAX % n;
    loop {
        let mut buf = [0u8; 4];
        if random_bytes(&mut buf).is_err() {
            return 0;
        }
        let x = u32::from_le_bytes(buf);
        if x < zone {
            return x % n;
        }
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    let _ = random_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// A new random place for a key file: 1 to 3 folders deep, with a file-like extension.
fn new_rel() -> String {
    let depth = 1 + below(3);
    let mut parts: Vec<String> = (0..depth).map(|_| random_hex(4 + below(5) as usize)).collect();
    parts.push(random_hex(8 + below(9) as usize) + EXT[below(EXT.len() as u32) as usize]);
    parts.join("/")
}

/// True for a path `new_rel` could have made (the original's `REL_OK`).
fn rel_ok(rel: &str) -> bool {
    let hex =
        |s: &str, lo: usize, hi: usize| (lo..=hi).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    let parts: Vec<&str> = rel.split('/').collect();
    if !(2..=4).contains(&parts.len()) {
        return false;
    }
    let (file, dirs) = parts.split_last().unwrap_or((&"", &[]));
    let Some((name, ext)) = file.split_once('.') else { return false };
    dirs.iter().all(|d| hex(d, 8, 16)) && hex(name, 16, 32) && (2..=5).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_lowercase())
}

#[cfg(windows)]
pub(crate) mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
    use zeroize::Zeroizing;

    pub(crate) fn call(data: &[u8], protect: bool, entropy: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        let input = CRYPT_INTEGER_BLOB { cbData: u32::try_from(data.len()).ok()?, pbData: data.as_ptr().cast_mut() };
        let extra = CRYPT_INTEGER_BLOB { cbData: u32::try_from(entropy.len()).ok()?, pbData: entropy.as_ptr().cast_mut() };
        let extra = if entropy.is_empty() { std::ptr::null() } else { &extra };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        use std::ptr::{null, null_mut};
        // SAFETY: `input` points at `data`, which outlives the call and is only read. `out` is filled by Windows
        // with a buffer from LocalAlloc, which is copied, wiped and freed below.
        let ok = unsafe {
            if protect {
                CryptProtectData(&input, null(), extra, null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            } else {
                CryptUnprotectData(&input, null_mut(), extra, null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            }
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        // SAFETY: on success `out` holds `cbData` readable and writable bytes that belong to us until LocalFree.
        unsafe {
            let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let copy = Zeroizing::new(bytes.to_vec());
            bytes.fill(0);
            LocalFree(out.pbData.cast());
            Some(copy)
        }
    }

    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        call(data, true, &[]).map(|v| v.to_vec())
    }

    pub fn unprotect(data: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        call(data, false, &[])
    }
}

#[cfg(not(windows))]
pub(crate) mod dpapi {
    use zeroize::Zeroizing;

    pub(crate) fn call(_: &[u8], _: bool, _: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        None
    }

    pub fn protect(_: &[u8]) -> Option<Vec<u8>> {
        None
    }

    pub fn unprotect(_: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        None
    }
}

const NO_WINDOWS: &str = "Windows key protection is not available right now.";
const NOT_CHANGED: &str = "The keys could not be changed. Nothing was changed.";

/// How the next wrap is done.
enum Ctx {
    Windows,
    Plain,
    Password { kek: Kek, salt: Vec<u8>, cost: Cost },
}

impl Ctx {
    fn mode(&self) -> Mode {
        match self {
            Self::Windows => Mode::Windows,
            Self::Plain => Mode::Plain,
            Self::Password { .. } => Mode::Password,
        }
    }
}

/// The key files in one data folder.
#[derive(Clone, Debug)]
pub struct Keystore {
    dir: PathBuf,
    /// Whether Windows (DPAPI) may protect the keys.
    windows: bool,
}

impl Keystore {
    /// The keystore in `dir`, using Windows to protect the keys where it can.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), windows: cfg!(windows) }
    }

    /// As `new`, as if Windows could not protect the keys (they are then kept plain, unless a password is set).
    pub fn without_windows(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), windows: false }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn can_wrap(&self) -> bool {
        self.windows && cfg!(windows)
    }

    fn abs(&self, rel: &str) -> Option<PathBuf> {
        rel_ok(rel).then(|| rel.split('/').fold(self.dir.clone(), |path, part| path.join(part)))
    }

    /// Writes a file in full, synced to disk, through a temporary file.
    fn write_atomic(&self, file: &Path, text: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut tmp = file.as_os_str().to_owned();
        tmp.push(format!(".{}.tmp", random_hex(4)));
        let written = (|| {
            let mut out = fs::File::create(&tmp)?;
            out.write_all(text)?;
            let _ = out.sync_all();
            Ok(())
        })();
        if let Err(err) = written.and_then(|()| fs::rename(&tmp, file)) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }

    /// Overwrites a file with random bytes, then deletes it.
    fn shred(file: &Path) {
        if let Ok(meta) = fs::metadata(file)
            && let Ok(mut out) = fs::OpenOptions::new().write(true).open(file)
        {
            let mut junk = vec![0u8; usize::try_from(meta.len()).unwrap_or(0).max(1)];
            let _ = random_bytes(&mut junk);
            let _ = out.write_all(&junk);
            let _ = out.sync_all();
        }
        let _ = fs::remove_file(file);
    }

    /// Removes the empty folders a key file leaves behind, up to the data folder.
    fn prune(&self, file: &Path) {
        let mut dir = file.parent();
        while let Some(d) = dir {
            if d == self.dir || !d.starts_with(&self.dir) || fs::remove_dir(d).is_err() {
                return;
            }
            dir = d.parent();
        }
    }

    fn read_locator(&self) -> Option<Locator> {
        let json: serde_json::Value = serde_json::from_slice(&fs::read(self.dir.join(LOC)).ok()?).ok()?;
        if json.get("v")?.as_f64()? != 2.0 {
            return None;
        }
        let mode = Mode::from_tag(json.get("m")?.as_str()?)?;
        let p = json.get("p")?.as_str()?.to_owned();
        // The password settings, checked as the original's kdfOk does.
        let whole =
            |key: &str| json.get(key)?.as_f64().filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n <= f64::from(u32::MAX)).map(|n| n as u32);
        let cost = (|| {
            let (n, r, p) = (whole("N")?, whole("r")?, whole("pp")?);
            let ok = (16_384..=262_144).contains(&n) && n.is_power_of_two() && (1..=8).contains(&r) && (1..=4).contains(&p);
            ok.then_some(Cost { n, r, p })
        })();
        let salt = json.get("s").and_then(serde_json::Value::as_str).map(str::to_owned);
        Some(Locator { mode, p, salt, cost })
    }

    /// What protects the keys, from the locator file. `None` when there is none yet.
    pub fn peek_mode(&self) -> Option<Mode> {
        self.read_locator().map(|loc| loc.mode)
    }

    fn open_pointer(&self, loc: &Locator, kek: Option<&Kek>) -> Option<Pointer> {
        let sealed = B64.decode(&loc.p).ok()?;
        let text: Zeroizing<Vec<u8>> = match loc.mode {
            Mode::Windows => {
                if !self.can_wrap() {
                    return None;
                }
                dpapi::unprotect(&sealed)?
            }
            Mode::Plain => Zeroizing::new(sealed),
            Mode::Password => gcm_open(&kek?.loc, b"ZUL2", &sealed)?,
        };
        let json: serde_json::Value = serde_json::from_slice(&text).ok()?;
        let k = json.get("k")?.as_str()?.to_owned();
        self.abs(&k)?;
        let d = json.get("d")?.as_array()?.iter().filter_map(|x| x.as_str()).filter(|x| rel_ok(x)).map(str::to_owned).collect();
        Some(Pointer { k, d })
    }

    fn wrap_bundle(&self, bundle: &Bundle, ctx: &Ctx) -> Option<String> {
        let raw = bundle.raw();
        Some(match ctx {
            Ctx::Windows => B64.encode(dpapi::protect(Zeroizing::new(B64.encode(&*raw)).as_bytes())?),
            Ctx::Plain => B64.encode(&*raw),
            Ctx::Password { kek, .. } => B64.encode(gcm_seal(&kek.wrap, b"ZUK2", &raw)?),
        })
    }

    fn unwrap_bundle(&self, b64: &str, mode: Mode, kek: Option<&Kek>) -> Option<Bundle> {
        let sealed = B64.decode(b64).ok()?;
        let raw: Zeroizing<Vec<u8>> = match mode {
            Mode::Windows => {
                if !self.can_wrap() {
                    return None;
                }
                let text = dpapi::unprotect(&sealed)?;
                Zeroizing::new(B64.decode(&*text).ok()?)
            }
            Mode::Plain => Zeroizing::new(sealed),
            Mode::Password => gcm_open(&kek?.wrap, b"ZUK2", &sealed)?,
        };
        Bundle::from_raw(&raw)
    }

    fn read_bundle(&self, mode: Mode, ptr: &Pointer, kek: Option<&Kek>) -> Option<Bundle> {
        let body: serde_json::Value = serde_json::from_slice(&fs::read(self.abs(&ptr.k)?).ok()?).ok()?;
        if body.get("v")?.as_f64()? != 2.0 || body.get("m")?.as_str()? != mode.tag() {
            return None;
        }
        self.unwrap_bundle(body.get("b")?.as_str()?, mode, kek)
    }

    fn remove_pointer(&self, ptr: Option<&Pointer>) {
        let Some(ptr) = ptr else { return };
        for rel in std::iter::once(&ptr.k).chain(&ptr.d) {
            if let Some(file) = self.abs(rel) {
                Self::shred(&file);
                self.prune(&file);
            }
        }
    }

    /// Writes the keys to a new random place with new decoys, checks they read back, points the locator at them and
    /// shreds the old place.
    fn commit(&self, bundle: &Bundle, ctx: &Ctx, old: Option<&Pointer>) -> Result<(), String> {
        let k = new_rel();
        let mut d = Vec::with_capacity(DECOYS);
        while d.len() < DECOYS {
            let r = new_rel();
            if r != k && !d.contains(&r) {
                d.push(r);
            }
        }
        let ptr = Pointer { k, d };
        let written = (|| -> Result<(), String> {
            let failed = |what: &str| format!("The key file could not be {what}.");
            let b = self.wrap_bundle(bundle, ctx).ok_or_else(|| failed("wrapped"))?;
            let mode = ctx.mode().tag();
            let key_file = self.abs(&ptr.k).ok_or_else(|| failed("placed"))?;
            let json = serde_json::to_vec(&KeyFile { v: 2, m: mode, b: &b }).map_err(|_| failed("written"))?;
            self.write_atomic(&key_file, &json).map_err(|_| failed("written"))?;
            for rel in &ptr.d {
                let mut junk = vec![0u8; (b.len() * 3).div_ceil(4)];
                let _ = random_bytes(&mut junk);
                let mut fake = B64.encode(&junk);
                fake.truncate(b.len());
                let json = serde_json::to_vec(&KeyFile { v: 2, m: mode, b: &fake }).map_err(|_| failed("written"))?;
                self.write_atomic(&self.abs(rel).ok_or_else(|| failed("placed"))?, &json).map_err(|_| failed("written"))?;
            }
            let kek = match ctx {
                Ctx::Password { kek, .. } => Some(kek),
                _ => None,
            };
            let back = self.read_bundle(ctx.mode(), &ptr, kek);
            if !back.is_some_and(|back| back.same(bundle)) {
                return Err("The new key file did not read back correctly.".to_owned());
            }

            let pointer = Zeroizing::new(serde_json::to_vec(&ptr).map_err(|_| failed("written"))?);
            let mut loc = LocatorFile { v: 2, m: mode, s: None, n: None, r: None, pp: None, p: String::new() };
            match ctx {
                Ctx::Windows => loc.p = B64.encode(dpapi::protect(&pointer).ok_or_else(|| failed("wrapped"))?),
                Ctx::Plain => loc.p = B64.encode(&*pointer),
                Ctx::Password { kek, salt, cost } => {
                    loc.s = Some(B64.encode(salt));
                    loc.n = Some(cost.n);
                    loc.r = Some(cost.r);
                    loc.pp = Some(cost.p);
                    loc.p = B64.encode(gcm_seal(&kek.loc, b"ZUL2", &pointer).ok_or_else(|| failed("wrapped"))?);
                }
            }
            let json = serde_json::to_vec(&loc).map_err(|_| failed("written"))?;
            self.write_atomic(&self.dir.join(LOC), &json).map_err(|_| "The key locator could not be written.".to_owned())
        })();
        if let Err(err) = written {
            self.remove_pointer(Some(&ptr));
            return Err(err);
        }
        self.remove_pointer(old);
        Ok(())
    }

    /// Loads the keys at start, or makes new ones the first time, and moves them to a new place. Keys that are locked
    /// with a password give `NeedPassword`. Keys that cannot be read are set aside (`zu-loc.bin.old`) and new ones are
    /// made, as in the original: the data sealed with the old keys can then no longer be opened.
    pub fn load_auto(&self) -> Result<(Bundle, Mode), StartError> {
        let loc = self.read_locator();
        let mut old = None;
        let mut bundle = None;
        if let Some(loc) = &loc {
            match loc.mode {
                Mode::Password => return Err(StartError::NeedPassword),
                Mode::Windows if !self.can_wrap() => return Err(StartError::Failed(NO_WINDOWS.to_owned())),
                _ => {}
            }
            let ptr = self.open_pointer(loc, None);
            bundle = ptr.as_ref().and_then(|ptr| self.read_bundle(loc.mode, ptr, None));
            if bundle.is_some() {
                old = ptr;
            } else {
                let _ = fs::rename(self.dir.join(LOC), self.dir.join(format!("{LOC}.old")));
            }
        }
        let bundle = match bundle {
            Some(bundle) => bundle,
            None => Bundle::random().map_err(|err| StartError::Failed(err.to_string()))?,
        };
        let ctx = if self.can_wrap() { Ctx::Windows } else { Ctx::Plain };
        if let Err(err) = self.commit(&bundle, &ctx, old.as_ref())
            && old.is_none()
        {
            return Err(StartError::Failed(err));
        }
        Ok((bundle, ctx.mode()))
    }

    fn password_locator(&self) -> Option<(Locator, Vec<u8>, Cost)> {
        let loc = self.read_locator().filter(|loc| loc.mode == Mode::Password)?;
        let salt = B64.decode(loc.salt.as_deref()?).ok()?;
        let cost = loc.cost?;
        Some((loc, salt, cost))
    }

    /// Read the old keys without rotating or replacing anything during migration.
    pub(crate) fn for_import(&self, password: Option<&str>) -> Option<(Bundle, Vec<PathBuf>)> {
        let loc = self.read_locator()?;
        let kek = if loc.mode == Mode::Password {
            let (_, salt, cost) = self.password_locator()?;
            Some(kdf(password?, &salt, cost)?)
        } else {
            None
        };
        let ptr = self.open_pointer(&loc, kek.as_ref())?;
        let bundle = self.read_bundle(loc.mode, &ptr, kek.as_ref())?;
        let files = std::iter::once(&ptr.k).chain(&ptr.d).filter_map(|rel| self.abs(rel)).collect();
        Some((bundle, files))
    }

    /// Opens password-locked keys, and moves them to a new place.
    pub fn unlock_password(&self, password: &str) -> Unlocked {
        let Some((loc, salt, cost)) = self.password_locator() else { return Unlocked::Wrong };
        let Some(kek) = kdf(password, &salt, cost) else { return Unlocked::Wrong };
        let Some(ptr) = self.open_pointer(&loc, Some(&kek)) else { return Unlocked::Wrong };
        let Some(bundle) = self.read_bundle(Mode::Password, &ptr, Some(&kek)) else { return Unlocked::Damaged };
        // Moving the keys is best effort here; they open either way.
        let _ = self.commit(&bundle, &Ctx::Password { kek, salt, cost }, Some(&ptr));
        Unlocked::Keys(bundle)
    }

    /// True when `password` opens the password-locked keys.
    pub fn verify_password(&self, password: &str) -> bool {
        let Some((loc, salt, cost)) = self.password_locator() else { return false };
        kdf(password, &salt, cost).is_some_and(|kek| self.open_pointer(&loc, Some(&kek)).is_some())
    }

    /// Wraps the keys again: with the password `next`, or with Windows when `next` is `None`. When the keys are
    /// locked with a password now, `current` must be it.
    pub fn rewrap(&self, bundle: &Bundle, current: Option<&str>, next: Option<&str>) -> Result<Mode, RewrapError> {
        let loc = self.read_locator();
        let mut old = None;
        if let Some(loc) = &loc {
            if loc.mode == Mode::Password {
                let (Some(salt), Some(cost)) = (loc.salt.as_deref().and_then(|s| B64.decode(s).ok()), loc.cost) else {
                    return Err(RewrapError::Failed("The key settings are damaged.".to_owned()));
                };
                let kek = current.and_then(|current| kdf(current, &salt, cost)).ok_or(RewrapError::Wrong)?;
                old = Some(self.open_pointer(loc, Some(&kek)).ok_or(RewrapError::Wrong)?);
            } else {
                old = self.open_pointer(loc, None);
            }
        }
        let ctx = match next {
            None if self.can_wrap() => Ctx::Windows,
            None => Ctx::Plain,
            Some(next) => {
                let mut salt = vec![0u8; 16];
                random_bytes(&mut salt).map_err(|_| RewrapError::Failed(NOT_CHANGED.to_owned()))?;
                let kek = kdf(next, &salt, KDF).ok_or_else(|| RewrapError::Failed(NOT_CHANGED.to_owned()))?;
                Ctx::Password { kek, salt, cost: KDF }
            }
        };
        // A failed commit leaves the old keys where they were, as the message says.
        self.commit(bundle, &ctx, old.as_ref()).map_err(|_| RewrapError::Failed(NOT_CHANGED.to_owned()))?;
        Ok(ctx.mode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_places_are_valid_and_odd_ones_are_refused() {
        for _ in 0..200 {
            let rel = new_rel();
            assert!(rel_ok(&rel), "{rel}");
        }
        for bad in [
            "",
            "a.dat",
            "../../x/0123456789abcdef.dat",
            "0123abcd/0123456789ABCDEF.dat",
            "0123abcd/0123456789abcdef",
            "0123abcd/0123456789abcdef.toolong",
        ] {
            assert!(!rel_ok(bad), "{bad}");
        }
    }

    #[test]
    fn gcm_layout_round_trips_and_checks_the_label() {
        let key = [7u8; 32];
        let sealed = gcm_seal(&key, b"ZUK2", b"hello").unwrap();
        assert_eq!(sealed.len(), 12 + 16 + 5);
        assert_eq!(&**gcm_open(&key, b"ZUK2", &sealed).unwrap(), b"hello");
        assert!(gcm_open(&key, b"ZUL2", &sealed).is_none());
    }

    #[test]
    fn below_stays_in_range() {
        assert!((0..500).all(|_| below(3) < 3));
    }
}
