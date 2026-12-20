//! Encrypted profile storage. Legacy ZUE1/ZUE2 files are supported for import and interoperability.
mod database;
pub use database::FILE as DATABASE_FILE;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::keystore::{Bundle, Keystore, Mode, StartError, Unlocked};
use crate::store::{random_bytes, write_whole};

/// Legacy records migrated into the encrypted profile on first use.
pub const KNOWN: [&str; 12] = [
    "history.json",
    "shred-stats.json",
    "settings.json",
    "mumble/mumble.json",
    "chat/state.json",
    "chat/remote.json",
    "chat/identities.json",
    "chat/tunnel.json",
    "library.json",
    "library-folders.json",
    "optimizer-backup.json",
    "optimizer-games.json",
];
const MAGIC: &[u8; 4] = b"ZUE1";
const MAGIC2: &[u8; 4] = b"ZUE2";
const BUCKET: usize = 4096;
const NOT_NOW: &str = "Not available right now.";

/// What protects the keys right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Encryption could not start, so files are saved as they are.
    Off,
    /// The Windows account.
    Windows,
    /// Nothing: Windows could not protect the keys, so they sit in a private file next to the data.
    Plain,
    /// The user's own password.
    Password,
}

impl From<Mode> for Method {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Windows => Self::Windows,
            Mode::Plain => Self::Plain,
            Mode::Password => Self::Password,
        }
    }
}

/// What the Settings card shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub method: Method,
    /// The keys are open, so files are encrypted.
    pub on: bool,
    /// The keys are locked with a password that has not been given yet.
    pub pending: bool,
}

/// True when `bytes` start like a sealed file.
pub fn is_sealed(bytes: &[u8]) -> bool {
    bytes.len() >= 32 && (bytes.starts_with(MAGIC) || bytes.starts_with(MAGIC2))
}

fn is_v2(bytes: &[u8]) -> bool {
    bytes.len() >= 32 && bytes.starts_with(MAGIC2)
}

/// The open keys.
struct Keys {
    inner: Zeroizing<[u8; 32]>,
    outer: Zeroizing<[u8; 32]>,
    bundle: Bundle,
}

impl Keys {
    fn new(bundle: Bundle) -> Self {
        let mut outer = Zeroizing::new([0u8; 32]);
        // 32 bytes is always a valid HKDF-SHA256 output length.
        let _ = Hkdf::<Sha256>::new(Some(b"zu-v2"), &*bundle.k2).expand(b"outer", &mut *outer);
        Self { inner: bundle.k1.clone(), outer, bundle }
    }

    fn seal_layer(key: &[u8; 32], magic: &[u8; 4], plain: &[u8]) -> io::Result<Vec<u8>> {
        let mut iv = [0u8; 12];
        random_bytes(&mut iv)?;
        let sealed = Aes256Gcm::new(key.into())
            .encrypt(Nonce::from_slice(&iv), Payload { msg: plain, aad: magic })
            .map_err(|_| io::Error::other("could not encrypt"))?;
        let (ct, tag) = sealed.split_at(sealed.len() - 16);
        let mut out = Vec::with_capacity(32 + ct.len());
        out.extend_from_slice(magic);
        out.extend_from_slice(&iv);
        out.extend_from_slice(tag);
        out.extend_from_slice(ct);
        Ok(out)
    }

    fn open_layer(key: &[u8; 32], magic: &[u8; 4], sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, "Damaged file.");
        if sealed.len() < 32 || !sealed.starts_with(magic) {
            return Err(damaged());
        }
        let mut joined = Vec::with_capacity(sealed.len() - 16);
        joined.extend_from_slice(&sealed[32..]);
        joined.extend_from_slice(&sealed[16..32]);
        Aes256Gcm::new(key.into())
            .decrypt(Nonce::from_slice(&sealed[4..16]), Payload { msg: &joined, aad: magic })
            .map(Zeroizing::new)
            .map_err(|_| damaged())
    }

    fn seal_inner(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
        Self::seal_layer(&self.inner, MAGIC, plain)
    }

    fn seal_outer(&self, inner: &[u8]) -> io::Result<Vec<u8>> {
        let length = u32::try_from(inner.len()).map_err(|_| io::Error::other("file too large"))?;
        let total = BUCKET.max((4 + inner.len()).div_ceil(BUCKET) * BUCKET);
        let mut padded = Zeroizing::new(vec![0u8; total]);
        padded[..4].copy_from_slice(&length.to_be_bytes());
        padded[4..4 + inner.len()].copy_from_slice(inner);
        Self::seal_layer(&self.outer, MAGIC2, &padded)
    }

    fn seal(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
        self.seal_outer(&self.seal_inner(plain)?)
    }

    fn unseal(&self, sealed: &[u8]) -> io::Result<Vec<u8>> {
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, "Damaged file.");
        let opened;
        let mut inner = sealed;
        if is_v2(sealed) {
            opened = Self::open_layer(&self.outer, MAGIC2, sealed)?;
            let n = opened.get(..4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or_else(damaged)?;
            if n < 32 || n > opened.len() - 4 {
                return Err(damaged());
            }
            inner = &opened[4..4 + n];
            if !inner.starts_with(MAGIC) {
                return Err(damaged());
            }
        }
        Ok(Self::open_layer(&self.inner, MAGIC, inner)?.to_vec())
    }
}

struct State {
    db: Option<database::Profile>,
    keys: Option<Keys>,
    pending: bool,
    method: Method,
    /// Keys were opened with the password since this was last asked, so the app should load its data again.
    unlocked: bool,
}

struct Shared {
    store: Keystore,
    state: Mutex<State>,
}

/// The app's data protection. Cheap to clone; every clone shares the same keys. `Protection::none()` (the
/// default) encrypts nothing, for tests and for code that has no data folder.
#[derive(Clone, Default)]
pub struct Protection(Option<Arc<Shared>>);

impl std::fmt::Debug for Protection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Protection").field(&self.0.as_ref().map(|_| self.status())).finish()
    }
}

impl Protection {
    /// No protection: files are read and written as they are.
    pub fn none() -> Self {
        Self(None)
    }

    /// Production entry point. Never fall back to unencrypted storage.
    pub fn open_profile(dir: &Path) -> io::Result<Self> {
        let db = database::Profile::open(dir)?;
        let state = State { method: db.method, pending: db.pending(), db: Some(db), keys: None, unlocked: false };
        Ok(Self(Some(Arc::new(Shared { store: Keystore::new(dir), state: Mutex::new(state) }))))
    }

    pub fn is_database(&self) -> bool {
        self.state().is_some_and(|s| s.db.is_some())
    }

    pub fn reset_profile(&self) -> io::Result<()> {
        self.state().as_ref().and_then(|s| s.db.as_ref()).ok_or_else(|| io::Error::other(NOT_NOW))?.reset()
    }

    pub fn remove(&self, path: &Path) -> io::Result<()> {
        if let Some(db) = self.state().as_ref().and_then(|s| s.db.as_ref()) {
            return db.write(path, None, false);
        }
        std::fs::remove_file(path)
    }

    pub(crate) fn create_record(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.state().as_ref().and_then(|s| s.db.as_ref()).ok_or_else(|| io::Error::other(NOT_NOW))?.write(path, Some(bytes), true)
    }

    /// Starts protection for the data folder `dir`, with Windows protecting the keys where it can.
    pub fn start(dir: impl Into<PathBuf>) -> Self {
        Self::start_with(Keystore::new(dir))
    }

    /// Starts protection with this keystore: opens its keys (or makes them the first time) and encrypts any of the
    /// known files that are still plain.
    pub fn start_with(store: Keystore) -> Self {
        let state = State { db: None, keys: None, pending: false, method: Method::Off, unlocked: false };
        let shared = Arc::new(Shared { store, state: Mutex::new(state) });
        let protection = Self(Some(shared));
        if let Some(shared) = &protection.0 {
            match shared.store.load_auto() {
                Ok((bundle, mode)) => protection.install(bundle, mode.into()),
                Err(StartError::NeedPassword) => {
                    let mut state = protection.state().expect("present");
                    state.pending = true;
                    state.method = Method::Password;
                }
                Err(StartError::Failed(_)) => {}
            }
        }
        protection
    }

    fn state(&self) -> Option<MutexGuard<'_, State>> {
        self.0.as_ref().map(|shared| shared.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    fn store(&self) -> Option<&Keystore> {
        self.0.as_ref().map(|shared| &shared.store)
    }

    fn install(&self, bundle: Bundle, method: Method) {
        let Some(mut state) = self.state() else { return };
        let keys = Keys::new(bundle);
        // Files saved before protection was on, or with only the inner layer, get both layers now.
        if let Some(store) = self.store() {
            for name in KNOWN {
                let file = store.dir().join(name);
                let Ok(bytes) = std::fs::read(&file) else { continue };
                if is_v2(&bytes) {
                    continue;
                }
                let sealed = if is_sealed(&bytes) { keys.seal_outer(&bytes) } else { keys.seal(&bytes) };
                if let Ok(sealed) = sealed {
                    let _ = write_whole(&file, &sealed);
                }
            }
        }
        state.keys = Some(keys);
        state.method = method;
        state.pending = false;
    }

    pub fn status(&self) -> Status {
        match self.state() {
            Some(state) => {
                Status { method: state.method, on: state.keys.is_some() || state.db.is_some() && !state.pending, pending: state.pending }
            }
            None => Status { method: Method::Off, on: false, pending: false },
        }
    }

    /// True when the keys are locked with the user's password (open or not).
    pub fn password_mode(&self) -> bool {
        self.status().method == Method::Password
    }

    /// Reads a file, decrypting it when it is sealed. A sealed file cannot be read while the keys wait for the
    /// password, and one sealed with other keys reads as damaged.
    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        if let Some(db) = self.state().as_ref().and_then(|s| s.db.as_ref()) {
            return db.read(path);
        }
        let bytes = std::fs::read(path)?;
        if !is_sealed(&bytes) {
            return Ok(bytes);
        }
        match self.state().as_ref().and_then(|state| state.keys.as_ref()) {
            Some(keys) => keys.unseal(&bytes),
            None => Err(io::Error::new(io::ErrorKind::PermissionDenied, "No key.")),
        }
    }

    /// Writes a whole file, encrypted when protection is on. While the keys wait for the password nothing is
    /// written, so no plain copy can appear. When encryption could not start, a file that is already encrypted is
    /// not replaced: it could not be read, so writing would swap the saved data for an empty, plain copy.
    pub fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if let Some(db) = self.state().as_ref().and_then(|s| s.db.as_ref()) {
            return db.write(path, Some(bytes), false);
        }
        let sealed = match self.state() {
            Some(state) if state.pending && state.keys.is_none() => {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Saved data is locked until the password is entered."));
            }
            Some(state) => match &state.keys {
                Some(keys) => Some(keys.seal(bytes)?),
                None => {
                    if std::fs::read(path).is_ok_and(|old| is_sealed(&old)) {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "This file is encrypted and its keys are not available.",
                        ));
                    }
                    None
                }
            },
            None => None,
        };
        write_whole(path, sealed.as_deref().unwrap_or(bytes))
    }

    pub(crate) fn check_profile(&self, password: &str) -> io::Result<bool> {
        let mut state = self.state().ok_or_else(|| io::Error::other(NOT_NOW))?;
        let db = state.db.as_mut().ok_or_else(|| io::Error::other(NOT_NOW))?;
        match db.unlock(password) {
            Ok(()) => {
                state.unlocked |= state.pending;
                state.pending = false;
                Ok(true)
            }
            Err(e) if e.get_ref().is_some_and(|cause| cause.is::<database::Locked>()) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Checks the password. While the keys wait for it, a right password opens them (and moves them).
    pub fn unlock_with_password(&self, password: &str) -> bool {
        let Some(store) = self.store() else { return false };
        if password.is_empty() || password.encode_utf16().count() > 256 {
            return false;
        }
        if self.is_database() {
            return self.check_profile(password).unwrap_or(false);
        }
        let status = self.status();
        if status.on && !status.pending {
            return store.verify_password(password);
        }
        match store.unlock_password(password) {
            Unlocked::Keys(bundle) => {
                self.install(bundle, Method::Password);
                if let Some(mut state) = self.state() {
                    state.unlocked = true;
                }
                true
            }
            Unlocked::Wrong | Unlocked::Damaged => false,
        }
    }

    /// True once after the password opened the keys, so the app can read its data again.
    pub fn take_unlocked(&self) -> bool {
        self.state().is_some_and(|mut state| std::mem::take(&mut state.unlocked))
    }

    /// The open keys, when nothing waits for a password.
    fn open_bundle(&self) -> Option<Bundle> {
        let state = self.state()?;
        if state.pending { None } else { state.keys.as_ref().map(|keys| keys.bundle.clone()) }
    }

    /// Locks the keys with a password instead of the Windows account.
    pub fn use_password(&self, password: &str) -> Result<(), String> {
        if let Some(mut state) = self.state()
            && let Some(db) = state.db.as_mut()
        {
            db.rekey(None, Some(password))?;
            state.method = db.method;
            return Ok(());
        }
        let (Some(store), Some(bundle)) = (self.store(), self.open_bundle()) else { return Err(NOT_NOW.to_owned()) };
        if self.password_mode() {
            return Err(NOT_NOW.to_owned());
        }
        store.rewrap(&bundle, None, Some(password)).map_err(|err| err.message())?;
        if let Some(mut state) = self.state() {
            state.method = Method::Password;
        }
        Ok(())
    }

    /// Changes the password the keys are locked with.
    pub fn change_password(&self, current: &str, password: &str) -> Result<(), String> {
        if let Some(mut state) = self.state()
            && let Some(db) = state.db.as_mut()
        {
            db.rekey(Some(current), Some(password))?;
            state.method = db.method;
            return Ok(());
        }
        let (Some(store), Some(bundle)) = (self.store(), self.open_bundle()) else { return Err(NOT_NOW.to_owned()) };
        if !self.password_mode() {
            return Err(NOT_NOW.to_owned());
        }
        store.rewrap(&bundle, Some(current), Some(password)).map(|_| ()).map_err(|err| err.message())
    }

    /// Gives the keys back to the Windows account.
    pub fn use_windows(&self, current: &str) -> Result<(), String> {
        if let Some(mut state) = self.state()
            && let Some(db) = state.db.as_mut()
        {
            db.rekey(Some(current), None)?;
            state.method = db.method;
            return Ok(());
        }
        let (Some(store), Some(bundle)) = (self.store(), self.open_bundle()) else { return Err(NOT_NOW.to_owned()) };
        if !self.password_mode() {
            return Err(NOT_NOW.to_owned());
        }
        let mode = store.rewrap(&bundle, Some(current), None).map_err(|err| err.message())?;
        if let Some(mut state) = self.state() {
            state.method = mode.into();
        }
        Ok(())
    }

    /// The data folder, when protection is used.
    pub fn dir(&self) -> Option<&Path> {
        self.store().map(Keystore::dir)
    }
}
