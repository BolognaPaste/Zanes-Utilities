//! One transactional profile. redb only sees opaque record IDs, ciphertext and a wrapped key.
//! Credential changes build a fresh file, so old key envelopes cannot survive in free pages.
use super::{KNOWN, Keys, Method, is_sealed};
use crate::{
    keystore::{self, Keystore, Mode, dpapi, gcm_open, gcm_seal},
    lock, store,
};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub const FILE: &str = "Zanes.zudb";
const TABLE: TableDefinition<&[u8], &[u8]> = TableDefinition::new("zu-v1");
const HEADER: &[u8] = b"ZUDB1";
const CHECK: &[u8] = b"verified";
const DEVICE: &[u8] = b"ZUDB1-device";
const PASSWORD: &[u8] = b"ZUDB1-password";
const AUTO: &str = "lock/idle";
type Key = Zeroizing<[u8; 32]>;
type Hardware = fn() -> io::Result<[u8; 32]>;

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Profile data is damaged or incompatible.")
}
#[derive(Debug)]
pub(super) struct Locked;
impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Profile is locked.")
    }
}
impl std::error::Error for Locked {}
fn locked() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, Locked)
}

#[cfg(windows)]
fn hardware() -> io::Result<[u8; 32]> {
    use crate::optimizer::this_pc::hardware::{Apartment, connect, query};
    std::thread::spawn(|| {
        let _apt = Apartment::enter().ok()?;
        let wmi = connect(r"ROOT\CIMV2").ok()?;
        let id = query(&wmi, "Win32_ComputerSystemProduct").first()?.text("UUID").to_ascii_lowercase();
        let hex = id.replace('-', "");
        if hex.len() != 32 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) || hex == "0".repeat(32) || hex == "f".repeat(32) {
            return None;
        }
        Some(Sha256::new().chain_update(DEVICE).chain_update(hex).finalize().into())
    })
    .join()
    .ok()
    .flatten()
    .ok_or_else(|| io::Error::other("Windows could not read this PC’s hardware UUID. Check WMI and retry."))
}
#[cfg(not(windows))]
fn hardware() -> io::Result<[u8; 32]> {
    Err(io::Error::other("Device binding requires Windows."))
}

fn password_key(password: &str, salt: &[u8]) -> io::Result<Key> {
    let bytes = lock::derive(password, salt, keystore::KDF).ok_or_else(|| io::Error::other("Password derivation failed."))?;
    let mut key = Zeroizing::new([0; 32]);
    key.copy_from_slice(&bytes[..32]);
    Ok(key)
}

fn wrap(key: &Key, password: Option<&str>, device: Hardware) -> io::Result<Vec<u8>> {
    if let Some(password) = password {
        let mut salt = [0; 16];
        store::random_bytes(&mut salt)?;
        let kek = password_key(password, &salt)?;
        let sealed = gcm_seal(&kek, PASSWORD, &key[..]).ok_or_else(damaged)?;
        Ok([PASSWORD, &salt, &sealed].concat())
    } else {
        let blob = dpapi::call(&key[..], true, &device()?).ok_or_else(|| io::Error::other("Windows could not protect the profile."))?;
        Ok([DEVICE, &blob].concat())
    }
}

fn unwrap(header: &[u8], password: Option<&str>, device: Hardware) -> io::Result<Key> {
    let bytes = if let Some(payload) = header.strip_prefix(PASSWORD) {
        if payload.len() != 16 + 28 + 32 {
            return Err(damaged());
        }
        let kek = password_key(password.ok_or_else(locked)?, &payload[..16])?;
        gcm_open(&kek, PASSWORD, &payload[16..]).ok_or_else(locked)?
    } else if let Some(payload) = header.strip_prefix(DEVICE) {
        dpapi::call(payload, false, &device()?).ok_or_else(|| {
            io::Error::other(
                "Use the original PC and Windows account to open this profile. Enable the app password there before moving it.",
            )
        })?
    } else {
        return Err(damaged());
    };
    Ok(Zeroizing::new(bytes.as_slice().try_into().map_err(|_| damaged())?))
}

fn id(name: &str) -> [u8; 33] {
    let mut id = [0; 33];
    id[0] = u8::from(name.starts_with("art/"));
    id[1..].copy_from_slice(&Sha256::digest(name));
    id
}

fn name(dir: &Path, path: &Path) -> io::Result<String> {
    let rel = path.strip_prefix(dir).map_err(|_| damaged())?;
    if rel.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
        return Err(damaged());
    }
    Ok(rel.to_str().ok_or_else(damaged)?.replace('\\', "/"))
}

fn get(db: &Database, id: &[u8]) -> io::Result<Vec<u8>> {
    let tx = db.begin_read().map_err(io::Error::other)?;
    let table = tx.open_table(TABLE).map_err(io::Error::other)?;
    Ok(table.get(id).map_err(io::Error::other)?.ok_or(io::ErrorKind::NotFound)?.value().to_vec())
}

fn read(db: &Database, key: &Key, id: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    gcm_open(key, id, &get(db, id)?).ok_or_else(damaged)
}

fn put(table: &mut redb::Table<'_, &[u8], &[u8]>, key: &Key, id: &[u8], plain: &[u8]) -> io::Result<()> {
    let sealed = gcm_seal(key, id, plain).ok_or_else(damaged)?;
    table.insert(id, sealed.as_slice()).map_err(io::Error::other)?;
    Ok(())
}

// Check every record before making it available. Most callers treat missing data as a new profile.
fn verify(db: &Database, key: &Key) -> io::Result<()> {
    if read(db, key, CHECK)?.as_slice() != HEADER {
        return Err(damaged());
    }
    let tx = db.begin_read().map_err(io::Error::other)?;
    for row in tx.open_table(TABLE).map_err(io::Error::other)?.iter().map_err(io::Error::other)? {
        let (k, v) = row.map_err(io::Error::other)?;
        if k.value() != HEADER {
            gcm_open(key, k.value(), v.value()).ok_or_else(damaged)?;
        }
    }
    Ok(())
}

pub(super) struct Profile {
    db: Option<Database>,
    key: Option<Key>,
    device: Hardware,
    dir: PathBuf,
    pub method: Method,
}

impl Profile {
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::start(dir, hardware)
    }

    fn start(dir: &Path, device: Hardware) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(FILE);
        let mut this = Self { db: None, key: None, device, dir: dir.to_owned(), method: Method::Windows };
        if regular(&path, false)? {
            let db = Database::open(path).map_err(io::Error::other)?;
            let header = get(&db, HEADER)?;
            if header.starts_with(PASSWORD) {
                this.method = Method::Password;
            } else {
                let key = unwrap(&header, None, device)?;
                verify(&db, &key)?;
                this.key = Some(key);
            }
            this.db = Some(db);
        } else {
            let store = Keystore::new(dir);
            let mode = store.peek_mode();
            if regular(&dir.join(keystore::LOC), false)? && mode.is_none() {
                return Err(damaged());
            }
            let app_lock = regular(&dir.join(lock::FILE), false)?;
            if app_lock && lock::load(&dir.join(lock::FILE)).is_none() {
                return Err(damaged());
            }
            if mode == Some(Mode::Password) || app_lock {
                this.method = Method::Password;
            } else {
                this.replace(None)?;
            }
        }
        Ok(this)
    }

    pub fn pending(&self) -> bool {
        self.key.is_none()
    }

    pub fn unlock(&mut self, password: &str) -> io::Result<()> {
        if self.method != Method::Password {
            return Err(locked());
        }
        if let Some(db) = self.db.as_ref() {
            let key = unwrap(&get(db, HEADER)?, Some(password), self.device)?;
            if self.pending() {
                verify(db, &key)?;
            }
            self.key = Some(key);
            Ok(())
        } else {
            self.replace(Some(password))
        }
    }

    fn active(&self) -> io::Result<(&Database, &Key)> {
        Ok((self.db.as_ref().ok_or_else(locked)?, self.key.as_ref().ok_or_else(locked)?))
    }

    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let (db, key) = self.active()?;
        Ok(read(db, key, &id(&name(&self.dir, path)?))?.to_vec())
    }

    pub fn write(&self, path: &Path, bytes: Option<&[u8]>, create: bool) -> io::Result<()> {
        let (db, key) = self.active()?;
        let id = id(&name(&self.dir, path)?);
        let tx = db.begin_write().map_err(io::Error::other)?;
        {
            let mut table = tx.open_table(TABLE).map_err(io::Error::other)?;
            if create && table.get(id.as_slice()).map_err(io::Error::other)?.is_some() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            if let Some(bytes) = bytes {
                put(&mut table, key, &id, bytes)?;
            } else {
                table.remove(id.as_slice()).map_err(io::Error::other)?;
            }
        }
        tx.commit().map_err(io::Error::other)
    }

    pub fn reset(&self) -> io::Result<()> {
        let (db, _) = self.active()?;
        let tx = db.begin_write().map_err(io::Error::other)?;
        {
            let mut table = tx.open_table(TABLE).map_err(io::Error::other)?;
            for file in ["history.json", "settings.json", "library.json", "library-folders.json", "shred-stats.json"] {
                table.remove(id(file).as_slice()).map_err(io::Error::other)?;
            }
            table.retain(|k, _| k.first() != Some(&1)).map_err(io::Error::other)?;
        }
        tx.commit().map_err(io::Error::other)
    }

    pub fn rekey(&mut self, current: Option<&str>, next: Option<&str>) -> Result<(), String> {
        if self.pending() || (self.method == Method::Password) != current.is_some() {
            return Err("Profile is locked.".into());
        }
        if let Some(pw) = next
            && let Some(err) = lock::bad_new(pw, keystore::MIN_PW)
        {
            return Err(err);
        }
        if let Some(pw) = current {
            self.unlock(pw).map_err(|_| "Wrong password.")?;
        }
        self.replace(next).map_err(|e| e.to_string())
    }

    fn replace(&mut self, password: Option<&str>) -> io::Result<()> {
        let temp = self.dir.join(format!("{}.tmp", store::random_hex(16)?));
        fs::File::create_new(&temp)?;
        let result = self.build(&temp, password);
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }

    fn build(&mut self, temp: &Path, password: Option<&str>) -> io::Result<()> {
        let mut cleanup = Vec::new();
        let mut key = Zeroizing::new([0; 32]);
        store::random_bytes(&mut *key)?;
        let header = wrap(&key, password, self.device)?;
        let db = Database::create(temp).map_err(io::Error::other)?;
        let tx = db.begin_write().map_err(io::Error::other)?;
        {
            let mut table = tx.open_table(TABLE).map_err(io::Error::other)?;
            table.insert(HEADER, header.as_slice()).map_err(io::Error::other)?;
            put(&mut table, &key, CHECK, HEADER)?;
            if self.db.is_some() {
                let (old, old_key) = self.active()?;
                let source = old.begin_read().map_err(io::Error::other)?;
                for row in source.open_table(TABLE).map_err(io::Error::other)?.iter().map_err(io::Error::other)? {
                    let (k, v) = row.map_err(io::Error::other)?;
                    let k = k.value();
                    if k == HEADER || k == CHECK || (password.is_none() && k == id(AUTO)) {
                        continue;
                    }
                    let plain = gcm_open(old_key, k, v.value()).ok_or_else(damaged)?;
                    put(&mut table, &key, k, &plain)?;
                }
            } else {
                cleanup = import(&self.dir, password, &mut table, &key)?;
            }
        }
        tx.commit().map_err(io::Error::other)?;
        let recovered = unwrap(&get(&db, HEADER)?, password, self.device)?;
        verify(&db, &recovered)?;
        // Refuse to retire old keys if another process edited any source while we migrated.
        for (path, hash) in &cleanup {
            if Sha256::digest(fs::read(path)?).as_slice() != hash {
                return Err(io::Error::other("Profile changed during import. Close other copies and retry."));
            }
        }
        let file = self.dir.join(FILE);
        if self.db.is_some() {
            fs::rename(temp, &file)?;
        } else {
            // Publish without replacing another instance's concurrent migration.
            publish(temp, &file)?;
        }
        self.db = Some(db);
        self.key = Some(key);
        self.method = if password.is_some() { Method::Password } else { Method::Windows };
        for (path, hash) in cleanup {
            if fs::read(&path).is_ok_and(|b| Sha256::digest(b).as_slice() == hash) {
                let _ = fs::remove_file(path);
            }
        }
        Ok(())
    }
}

// MoveFileW refuses to replace an existing destination and also works on volumes
// without hard links, including removable storage used by password profiles.
#[cfg(windows)]
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (src, dst) = (wide(from), wide(to));
    // SAFETY: Both paths are nul-terminated and live for the duration of the call.
    if unsafe { MoveFileW(src.as_ptr(), dst.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(not(windows))]
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

fn regular(path: &Path, directory: bool) -> io::Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        result => result?,
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(damaged());
        }
    }
    if meta.is_symlink() || if directory { !meta.is_dir() } else { !meta.is_file() } {
        return Err(damaged());
    }
    Ok(true)
}

type Imported = Vec<(PathBuf, [u8; 32])>;
fn import(dir: &Path, password: Option<&str>, table: &mut redb::Table<'_, &[u8], &[u8]>, key: &Key) -> io::Result<Imported> {
    let mut cleanup = vec![];
    let store = Keystore::new(dir);
    let lock_path = dir.join(lock::FILE);
    if regular(&lock_path, false)? {
        let mut old = lock::AppLock::load(dir);
        if store.peek_mode() != Some(Mode::Password) {
            old.check(password.ok_or_else(locked)?, 0).map_err(|_| locked())?;
        }
        put(table, key, &id(AUTO), &old.auto().to_le_bytes())?;
        cleanup.push((lock_path.clone(), Sha256::digest(fs::read(&lock_path)?).into()));
    }
    let locator = dir.join(keystore::LOC);
    let keys = if regular(&locator, false)? {
        let (bundle, files) = store.for_import(password).ok_or_else(locked)?;
        for file in files.into_iter().chain([locator]) {
            let mut parent = dir.to_owned();
            for part in file.strip_prefix(dir).map_err(|_| damaged())?.parent().ok_or_else(damaged)?.components() {
                parent.push(part);
                regular(&parent, true)?;
            }
            if regular(&file, false)? {
                cleanup.push((file.clone(), Sha256::digest(fs::read(&file)?).into()));
            }
        }
        Some(Keys::new(bundle))
    } else {
        None
    };
    for folder in ["chat", "mumble"] {
        regular(&dir.join(folder), true)?;
    }
    let mut paths: Vec<_> = KNOWN.iter().map(|s| dir.join(s)).collect();
    for folder in ["art", crate::optimizer::GAMES_DIR] {
        let root = dir.join(folder);
        if !regular(&root, true)? {
            continue;
        }
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let filename = entry.file_name();
            let Some(s) = filename.to_str() else { continue };
            let take = if folder == "art" {
                s.strip_suffix("-cover.bin")
                    .or_else(|| s.strip_suffix("-header.bin"))
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
            } else {
                s.strip_suffix(".bak").is_some_and(|n| n.len() == 40 && n.bytes().all(|c| c.is_ascii_hexdigit()))
            };
            if take {
                paths.push(entry.path());
            }
        }
    }
    for path in paths {
        if !regular(&path, false)? {
            continue;
        }
        let bytes = Zeroizing::new(fs::read(&path)?);
        let hash = Sha256::digest(&*bytes).into();
        let plain = if is_sealed(&bytes) {
            Zeroizing::new(keys.as_ref().ok_or_else(damaged)?.unseal(&bytes)?)
        } else if bytes.starts_with(super::MAGIC) || bytes.starts_with(super::MAGIC2) {
            return Err(damaged());
        } else {
            bytes
        };
        if path.extension().is_some_and(|ext| ext == "json") {
            serde_json::from_slice::<serde::de::IgnoredAny>(&plain)?;
        }
        put(table, key, &id(&name(dir, &path)?), &plain)?;
        cleanup.push((path, hash));
    }
    Ok(cleanup)
}

#[cfg(all(test, windows))]
mod tests {
    use super::super::Protection;
    use super::*;
    use crate::lock::AppLock;
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("zu-profile-{}", store::random_hex(12).unwrap()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn migrates_all_records_and_binds_to_device() {
        let dir = Temp::new();
        let root = &dir.0;
        let old = Protection::start(root);
        let secret = br#"{"value":"a private stored profile marker"}"#;
        for file in KNOWN.into_iter().chain(["art/123-header.bin", "optimizer-games/0123456789abcdef0123456789abcdef01234567.bak"]) {
            old.write(&root.join(file), secret).unwrap();
        }
        drop(old);
        fs::write(root.join("history.json"), secret).unwrap();
        fs::write(root.join("unrelated.txt"), "keep").unwrap();
        let p = Protection::open_profile(root).unwrap();
        for file in KNOWN {
            assert!(!root.join(file).exists());
            assert_eq!(p.read(&root.join(file)).unwrap(), secret);
        }
        assert!(!root.join(keystore::LOC).exists());
        assert!(root.join("unrelated.txt").exists());
        assert_eq!(p.read(&root.join("art/123-header.bin")).unwrap(), secret);
        p.reset_profile().unwrap();
        assert!(p.read(&root.join("art/123-header.bin")).is_err());
        assert!(p.read(&root.join("history.json")).is_err());
        assert_eq!(p.read(&root.join("chat/state.json")).unwrap(), secret);
        drop(p);
        assert!(!fs::read(root.join(FILE)).unwrap().windows(secret.len()).any(|w| w == secret));
        assert!(Profile::start(root, || Ok([23; 32])).is_err());
        assert!(Protection::open_profile(root).is_ok());
    }

    #[test]
    fn failed_import_keeps_originals() {
        let dir = Temp::new();
        let root = &dir.0;
        fs::write(root.join("history.json"), "[]").unwrap();
        fs::write(root.join("settings.json"), "ZUE2broken").unwrap();
        assert!(Protection::open_profile(root).is_err());
        assert!(!root.join(FILE).exists());
        assert_eq!(fs::read(root.join("history.json")).unwrap(), b"[]");
        assert_eq!(fs::read(root.join("settings.json")).unwrap(), b"ZUE2broken");
    }

    #[test]
    fn app_password_replaces_device_binding_and_restores_it() {
        let dir = Temp::new();
        let root = &dir.0;
        let p = Protection::open_profile(root).unwrap();
        p.write(&root.join("settings.json"), b"private data").unwrap();
        let mut lock = AppLock::load_with(root, p.clone());
        assert!(lock.set("1234", "", 0).is_err());
        lock.set("portable one", "", 0).unwrap();
        lock.set_auto(10).unwrap();
        assert!(!root.join(lock::FILE).exists());
        drop((lock, p));
        let other = Temp::new();
        fs::copy(root.join(FILE), other.0.join(FILE)).unwrap();
        let mut portable = Profile::start(&other.0, || panic!("portable profiles never query hardware")).unwrap();
        assert!(portable.pending());
        assert!(portable.write(&other.0.join("settings.json"), Some(b"bad"), false).is_err());
        assert!(portable.unlock("incorrect").is_err());
        portable.unlock("portable one").unwrap();
        assert_eq!(portable.read(&other.0.join("settings.json")).unwrap(), b"private data");
        let p = Protection::open_profile(root).unwrap();
        let mut lock = AppLock::load_with(root, p.clone());
        lock.unlock("portable one", 0).unwrap();
        assert!(p.take_unlocked());
        assert_eq!(lock.auto(), 10);
        lock.set("portable two", "portable one", 0).unwrap();
        assert!(lock.unlock("portable one", 0).is_err());
        lock.remove("portable two", 0).unwrap();
        assert!(!lock.enabled());
        assert_eq!(lock.auto(), 0);
        drop((lock, p));
        let p = Protection::open_profile(root).unwrap();
        assert_eq!(p.read(&root.join("settings.json")).unwrap(), b"private data");
    }

    #[test]
    fn legacy_data_password_imports_without_hardware() {
        let dir = Temp::new();
        let root = &dir.0;
        let file = root.join("settings.json");
        let old = Protection::start_with(Keystore::without_windows(root));
        old.write(&file, b"{}").unwrap();
        old.use_password("old secret").unwrap();
        drop(old);
        let mut p = Profile::start(root, || panic!("no hardware needed")).unwrap();
        assert!(p.pending());
        assert!(p.unlock("wrong").is_err());
        assert!(root.join(keystore::LOC).exists() && file.exists());
        p.unlock("old secret").unwrap();
        assert_eq!(p.read(&file).unwrap(), b"{}");
        assert!(!root.join(keystore::LOC).exists() && !file.exists());
    }

    #[test]
    fn damaged_ciphertext_does_not_start_an_empty_profile() {
        let dir = Temp::new();
        let root = &dir.0;
        let profile = Profile::start(root, || Ok([8; 32])).unwrap();
        let (db, _) = profile.active().unwrap();
        let tx = db.begin_write().unwrap();
        tx.open_table(TABLE).unwrap().insert(id("settings.json").as_slice(), b"damaged".as_slice()).unwrap();
        tx.commit().unwrap();
        drop(profile);
        assert!(Profile::start(root, || Ok([8; 32])).is_err());
        assert!(root.join(FILE).exists());
    }

    #[test]
    fn legacy_lock_waits_for_password_before_import() {
        let dir = Temp::new();
        let root = &dir.0;
        let mut old = AppLock::load(root);
        old.set("legacy pass", "", 0).unwrap();
        old.set_auto(5).unwrap();
        fs::write(root.join("history.json"), "[]").unwrap();
        let p = Protection::open_profile(root).unwrap();
        assert!(p.status().pending);
        assert!(p.read(&root.join("history.json")).is_err());
        assert!(!p.unlock_with_password("wrong"));
        assert!(root.join(lock::FILE).exists());
        assert!(!root.join(FILE).exists());
        assert!(p.unlock_with_password("legacy pass"));
        assert_eq!(AppLock::load_with(root, p.clone()).auto(), 5);
        assert!(!root.join(lock::FILE).exists());
        assert_eq!(p.read(&root.join("history.json")).unwrap(), b"[]");
    }
}
