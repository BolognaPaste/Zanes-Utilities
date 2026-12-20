//! Encrypted vault: private files locked inside one container file, encrypted with AES-256-GCM under a password.
//!
//! Ported from the Electron app's vault-ipc.js. The file format is the same byte for byte, so a `.zvault` made by
//! either app opens in the other.
//!
//! Layout of the file:
//! - A 128-byte header: `ZVAULT`, version, scrypt cost, 32-byte salt, 12-byte nonce, the wrapped master key
//!   (32 bytes and a 16-byte tag), then at byte 112 a pointer to the index (offset, length, 4-byte checksum).
//! - File data in 1 MB chunks. Each chunk is a record: 12-byte nonce, ciphertext, 16-byte tag. The chunk's file id,
//!   number and "last chunk" flag are authenticated with it, so chunks cannot be moved, swapped or cut off.
//! - The index: one sealed record holding the list of files as JSON. Names are inside it, so they are encrypted too.
//!
//! The password goes through scrypt to unwrap the master key; the data and index keys come from the master key.

use std::collections::HashSet;
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use crate::crash::is_js_space;
use crate::store::random_bytes;

const MAGIC: &[u8; 6] = b"ZVAULT";
const VERSION: u8 = 1;
/// The scrypt cost new vaults get: 2^18, which needs 256 MB of memory for about a second.
pub const LOG_N: u8 = 18;
const R: u32 = 8;
const P: u32 = 1;
/// The size of the header.
pub const HEADER: u64 = 128;
/// How much of the header is authenticated with the wrapped master key.
const AAD_LEN: usize = 54;
const POINTER_AT: usize = 112;
/// How much file data goes into one record.
pub const CHUNK: u64 = 1024 * 1024;
/// The bytes a record adds to its data: a 12-byte nonce and a 16-byte tag.
pub const OVERHEAD: u64 = 28;
const MAX_INDEX: u64 = 64 * 1024 * 1024;
const INDEX_AAD: &[u8] = b"zvault index v1";
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

const INTEGRITY: &str = "Failed the integrity check. The vault file is damaged or was changed.";

type Key = Zeroizing<[u8; 32]>;
/// A rewritten vault: its new header and its files at their new places.
type Rewritten = ([u8; HEADER as usize], Vec<Entry>);
/// What appending files gives: the new list of files and the new pointer to the index.
type Appended = (Vec<Entry>, [u8; 16]);

/// Why a vault task did not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The task was cancelled. Nothing was changed.
    Stopped,
    /// Something went wrong; the text is ready to show.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stopped => f.write_str("Stopped. Nothing was changed."),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Failed(nice(&err))
    }
}

fn fail<T>(message: impl Into<String>) -> Result<T, Error> {
    Err(Error::Failed(message.into()))
}

/// A file error in plain words.
fn nice(err: &io::Error) -> String {
    match (err.kind(), err.raw_os_error()) {
        (io::ErrorKind::StorageFull, _) => "The disk is full.".to_owned(),
        // 32 and 33 are Windows' "in use by another process" and "locked by another process".
        (io::ErrorKind::ResourceBusy, _) | (_, Some(32 | 33)) if cfg!(windows) => "The file is in use by another program.".to_owned(),
        (io::ErrorKind::PermissionDenied, _) => "Windows denied permission.".to_owned(),
        (io::ErrorKind::NotFound, _) => "The file could not be found.".to_owned(),
        _ => err.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Passwords

static COMMON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        "^(?:password|passw0rd|qwerty|qwertyuiop|letmein|welcome|iloveyou|admin|administrator|abc123|monkey|dragon|football|baseball|\
         master|shadow|login|princess|sunshine|trustno1|zaq12wsx|asdfgh|asdfghjkl|zxcvbn|zxcvbnm|changeme|secret|vault|zvault)+\
         [0-9!@#$%^&*._-]{0,8}$",
    )
    .expect("the pattern is valid")
});

/// True for passwords that are easy to guess: few different characters, only digits, a common word (even with
/// numbers after it), or mostly a run like "abcdef" or "987654".
pub fn weak_password(password: &str) -> bool {
    let normal: String = password.nfkc().collect();
    let low: String = normal.to_lowercase().chars().filter(|c| !is_js_space(*c)).collect();
    if normal.chars().collect::<HashSet<_>>().len() < 6 {
        return true;
    }
    if normal.chars().all(|c| c.is_ascii_digit() || is_js_space(c)) {
        return true;
    }
    if COMMON.is_match(&low) {
        return true;
    }
    let units: Vec<u16> = low.encode_utf16().collect();
    let steps = units.windows(2).filter(|pair| pair[0].abs_diff(pair[1]) == 1).count();
    steps as f64 >= (units.len() as f64 - 1.0) * 0.8
}

/// Checks a password before it is used. `strict` is for a new password: at least 12 characters and not easy to guess.
pub fn check_password(password: &str, strict: bool) -> Result<(), Error> {
    let length = password.encode_utf16().count();
    if length == 0 {
        return fail("Enter the password.");
    }
    if strict && length < 12 {
        return fail("Use at least 12 characters. A long passphrase of several words is best.");
    }
    if strict && weak_password(password) {
        return fail("That password is too easy to guess. Use a longer passphrase made of several unrelated words.");
    }
    if length > 512 {
        return fail("That password is too long (512 characters at most).");
    }
    Ok(())
}

/// How strong a password looks, from 0 to 5, with the word shown next to the meter.
pub fn strength(password: &str) -> (u8, &'static str) {
    if password.is_empty() {
        return (0, "Enter a password");
    }
    let length = password.encode_utf16().count();
    let has = |test: fn(char) -> bool| password.chars().any(test);
    let score = u8::from(length >= 8)
        + u8::from(length >= 12)
        + u8::from(has(|c| c.is_ascii_uppercase()) && has(|c| c.is_ascii_lowercase()))
        + u8::from(has(|c| c.is_ascii_digit()))
        + u8::from(has(|c| !c.is_ascii_alphanumeric()));
    (score, ["", "Weak", "Fair", "Good", "Strong", "Very strong"][usize::from(score)])
}

// ---------------------------------------------------------------------------------------------------------------------
// Keys and records

/// The key that unwraps the master key: scrypt over the password (in NFKC form, so it types the same everywhere).
fn kek(password: &str, salt: &[u8], log_n: u8) -> Result<Key, Error> {
    let password: Zeroizing<String> = Zeroizing::new(password.nfkc().collect());
    let unsupported = || Error::Failed("This vault uses settings this version does not support.".to_owned());
    let params = scrypt::Params::new(log_n, R, P, 32).map_err(|_| unsupported())?;
    let mut key = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(password.as_bytes(), salt, &params, &mut *key).map_err(|_| unsupported())?;
    Ok(key)
}

/// A key for one purpose ("data" or "index"), derived from the master key.
fn subkey(master: &Key, label: &str) -> Key {
    let mut key = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, &**master).expand(format!("zvault {label}").as_bytes(), &mut *key).expect("32 bytes is a valid length");
    key
}

fn cipher(key: &[u8; 32]) -> Aes256Gcm {
    Aes256Gcm::new(key.into())
}

/// Encrypts `plain` into a record: a fresh 12-byte nonce, the ciphertext, and a 16-byte tag that also covers `aad`.
pub fn seal(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, Error> {
    let mut record = vec![0u8; 12];
    random_bytes(&mut record)?;
    let sealed = cipher(key)
        .encrypt(Nonce::from_slice(&record), Payload { msg: plain, aad })
        .map_err(|_| Error::Failed("The data could not be encrypted.".to_owned()))?;
    record.extend_from_slice(&sealed);
    Ok(record)
}

/// Decrypts a record. Fails when the record, the key or `aad` is not what was sealed.
pub fn unseal(key: &[u8; 32], aad: &[u8], record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if (record.len() as u64) < OVERHEAD {
        return None;
    }
    cipher(key).decrypt(Nonce::from_slice(&record[..12]), Payload { msg: &record[12..], aad }).ok().map(Zeroizing::new)
}

/// What is authenticated with a chunk: the file's id, the chunk's number, and whether it is the file's last chunk.
pub fn chunk_aad(id: &[u8; 16], index: u32, last: bool) -> [u8; 21] {
    let mut aad = [0u8; 21];
    aad[..16].copy_from_slice(id);
    aad[16..20].copy_from_slice(&index.to_le_bytes());
    aad[20] = u8::from(last);
    aad
}

/// Wraps the master key into the header (bytes 54 to 102), using the nonce already in the header.
fn wrap(key: &Key, master: &Key, head: &mut [u8; HEADER as usize]) -> Result<(), Error> {
    let wrapped = cipher(key)
        .encrypt(Nonce::from_slice(&head[42..54]), Payload { msg: &**master, aad: &head[..AAD_LEN] })
        .map_err(|_| Error::Failed("The key could not be wrapped.".to_owned()))?;
    head[54..102].copy_from_slice(&wrapped);
    Ok(())
}

fn unwrap(key: &Key, head: &[u8; HEADER as usize]) -> Option<Key> {
    let master = cipher(key).decrypt(Nonce::from_slice(&head[42..54]), Payload { msg: &head[54..102], aad: &head[..AAD_LEN] }).ok()?;
    let master = Zeroizing::new(master);
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&master);
    Some(key)
}

/// The pointer to the index: offset, length, and the first four bytes of their SHA-256 as a checksum.
fn pointer(offset: u64, length: u32) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&offset.to_le_bytes());
    bytes[8..12].copy_from_slice(&length.to_le_bytes());
    let sum = Sha256::digest(&bytes[..12]);
    bytes[12..].copy_from_slice(&sum[..4]);
    bytes
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A file id back from its 32 hex digits.
fn id_bytes(id: &str) -> Option<[u8; 16]> {
    let mut bytes = [0u8; 16];
    if id.len() != 32 || !id.is_ascii() {
        return None;
    }
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&id[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

// ---------------------------------------------------------------------------------------------------------------------
// The index

/// One file in the vault.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// 32 hex digits, unique to this copy of the file.
    pub id: String,
    /// The name, with `/` between folders.
    pub name: String,
    pub size: u64,
    /// When the file was last changed, in milliseconds since 1970. 0 when unknown.
    pub mtime: i64,
    /// Where the file's first record starts in the vault file.
    pub off: u64,
}

/// The bytes a file of `size` takes in the vault: its data plus the overhead of each chunk.
pub fn record_bytes(size: u64) -> u64 {
    size + size.div_ceil(CHUNK) * OVERHEAD
}

/// The index as the JSON that gets sealed.
pub fn index_text(files: &[Entry]) -> String {
    #[derive(Serialize)]
    struct Index<'a> {
        v: u8,
        files: &'a [Entry],
    }
    serde_json::to_string(&Index { v: 1, files }).expect("the index is plain data")
}

/// Reads an index, refusing anything that does not fit a vault file of `file_size` bytes.
pub fn parse_index(text: &str, file_size: u64) -> Result<Vec<Entry>, Error> {
    let damaged = || Error::Failed("The vault index is damaged.".to_owned());
    // A whole number that JavaScript holds exactly, as the original requires.
    let whole = |value: &serde_json::Value| -> Option<u64> {
        let number = value.as_u64().or_else(|| value.as_f64().filter(|n| *n >= 0.0 && n.fract() == 0.0).map(|n| n as u64))?;
        (number <= MAX_SAFE_INTEGER).then_some(number)
    };
    let json: serde_json::Value = serde_json::from_str(text).map_err(|_| damaged())?;
    if json.get("v").and_then(serde_json::Value::as_f64) != Some(1.0) {
        return Err(damaged());
    }
    let files = json.get("files").and_then(serde_json::Value::as_array).ok_or_else(damaged)?;
    files
        .iter()
        .map(|file| {
            let id = file.get("id")?.as_str()?;
            let name = file.get("name")?.as_str()?;
            let size = whole(file.get("size")?)?;
            let off = whole(file.get("off")?)?;
            let valid_id = id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            let fits = off >= HEADER && off.checked_add(record_bytes(size)).is_some_and(|end| end <= file_size);
            if !valid_id || name.is_empty() || name.encode_utf16().count() > 1024 || !fits {
                return None;
            }
            let mtime = file.get("mtime").and_then(serde_json::Value::as_f64).filter(|n| n.is_finite()).map_or(0, |n| n.round() as i64);
            Some(Entry { id: id.to_owned(), name: name.to_owned(), size, mtime, off })
        })
        .collect::<Option<Vec<Entry>>>()
        .ok_or_else(damaged)
}

// ---------------------------------------------------------------------------------------------------------------------
// Names

static RESERVED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$").expect("the pattern is valid"));

/// Turns a name from the index into folder and file names that are safe to create: no `..`, no characters Windows
/// forbids, no reserved device names.
pub fn safe_parts(name: &str) -> Vec<String> {
    name.split('/')
        .map(|part| {
            let cleaned: String = part.chars().map(|c| if r#"<>:"|?*\"#.contains(c) || c < ' ' { '_' } else { c }).collect();
            let cleaned = cleaned.trim_end_matches(['.', ' ']);
            let cleaned = if cleaned.is_empty() || cleaned == "." || cleaned == ".." { "_" } else { cleaned };
            if RESERVED.is_match(cleaned) { format!("_{cleaned}") } else { cleaned.to_owned() }
        })
        .collect()
}

/// Splits a file name into its stem and extension (with the dot). A leading dot is part of the stem.
fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// Creates a new file called `name` in `dir`, or "name (2)", "name (3)" and so on when that exists.
fn create_unique(dir: &Path, name: &str) -> Result<(PathBuf, File), Error> {
    let (stem, ext) = split_ext(name);
    for n in 0..1000 {
        let path = dir.join(if n == 0 { name.to_owned() } else { format!("{stem} ({}){ext}", n + 1) });
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }
    fail("Too many files with the same name.")
}

/// A path in the form used to tell whether two paths are the same file.
fn same_file_key(path: &Path) -> String {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned()).to_string_lossy().to_lowercase()
}

/// The path a new vault gets: `.zvault` is added when missing, and then the file must not exist yet (the save
/// dialog only asked about the name that was typed).
pub fn new_vault_path(chosen: &Path) -> Result<PathBuf, Error> {
    if chosen.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zvault")) {
        return Ok(chosen.to_owned());
    }
    let mut with_ext = chosen.as_os_str().to_owned();
    with_ext.push(".zvault");
    let path = PathBuf::from(with_ext);
    if path.exists() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return fail(format!("{name} already exists. Choose another name."));
    }
    Ok(path)
}

// ---------------------------------------------------------------------------------------------------------------------
// Progress

/// How far a task has got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The file being worked on.
    pub name: String,
    pub done: u64,
    pub total: u64,
}

/// Counts bytes and reports at most ten times a second.
struct Meter<'a> {
    report: &'a mut dyn FnMut(Progress),
    total: u64,
    done: u64,
    last: Option<Instant>,
}

impl<'a> Meter<'a> {
    fn new(report: &'a mut dyn FnMut(Progress), total: u64) -> Self {
        Self { report, total: total.max(1), done: 0, last: None }
    }

    fn add(&mut self, name: &str, bytes: u64) {
        self.done += bytes;
        if self.last.is_none_or(|at| at.elapsed() >= Duration::from_millis(100)) {
            self.last = Some(Instant::now());
            (self.report)(Progress { name: name.to_owned(), done: self.done, total: self.total });
        }
    }
}

fn stopped(stop: &AtomicBool) -> Result<(), Error> {
    if stop.load(Ordering::Relaxed) { Err(Error::Stopped) } else { Ok(()) }
}

fn read_at(file: &mut File, offset: u64, length: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = vec![0u8; length];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut bytes).map_err(|err| match err.kind() {
        io::ErrorKind::UnexpectedEof => Error::Failed("The vault file ends early. It may be damaged.".to_owned()),
        _ => err.into(),
    })?;
    Ok(bytes)
}

fn write_at(file: &mut File, offset: u64, bytes: &[u8]) -> Result<(), Error> {
    file.seek(SeekFrom::Start(offset))?;
    Ok(file.write_all(bytes)?)
}

// ---------------------------------------------------------------------------------------------------------------------
// The vault

/// Something that could not be added or extracted, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The file's path on disk (adding) or its name in the vault (extracting).
    pub what: String,
    pub error: String,
}

/// The result of adding files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Added {
    pub added: usize,
    /// Files already in the vault under the same name, which the new ones replaced.
    pub replaced: usize,
    pub failed: Vec<Failure>,
}

/// The result of extracting files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extracted {
    pub count: usize,
    pub bytes: u64,
    pub failed: Vec<Failure>,
    /// Extraction was stopped before every file was done.
    pub cancelled: bool,
}

/// A file found on disk, waiting to be added.
struct Item {
    path: PathBuf,
    name: String,
    mtime: i64,
}

/// New keys for a vault whose password is being changed.
struct Rekey {
    data: Key,
    index: Key,
}

/// An unlocked vault. The keys are wiped from memory when it is dropped, which is what locking does.
pub struct Vault {
    file: PathBuf,
    head: [u8; HEADER as usize],
    master: Key,
    data_key: Key,
    index_key: Key,
    files: Vec<Entry>,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The keys are deliberately left out.
        f.debug_struct("Vault").field("file", &self.file).field("files", &self.files.len()).finish_non_exhaustive()
    }
}

impl Vault {
    /// Creates an empty vault at `file`, replacing a file that is already there.
    pub fn create(file: &Path, password: &str) -> Result<Self, Error> {
        Self::create_with_cost(file, password, LOG_N)
    }

    /// As `create`, with a chosen scrypt cost (14 to 19). Lower costs exist so tests run quickly.
    pub fn create_with_cost(file: &Path, password: &str, log_n: u8) -> Result<Self, Error> {
        check_password(password, true)?;
        let mut head = [0u8; HEADER as usize];
        head[..6].copy_from_slice(MAGIC);
        head[6] = VERSION;
        head[7] = log_n;
        head[8] = R as u8;
        head[9] = P as u8;
        random_bytes(&mut head[10..54])?;
        let mut master = Zeroizing::new([0u8; 32]);
        random_bytes(&mut *master)?;
        wrap(&kek(password, &head[10..42], log_n)?, &master, &mut head)?;
        let (data_key, index_key) = (subkey(&master, "data"), subkey(&master, "index"));
        let index = seal(&index_key, INDEX_AAD, index_text(&[]).as_bytes())?;
        head[POINTER_AT..].copy_from_slice(&pointer(HEADER, index.len() as u32));

        let mut out = File::create(file)?;
        out.write_all(&head)?;
        out.write_all(&index)?;
        out.sync_all()?;
        Ok(Self { file: file.to_owned(), head, master, data_key, index_key, files: Vec::new() })
    }

    /// Unlocks the vault at `file`.
    pub fn open(file: &Path, password: &str) -> Result<Self, Error> {
        check_password(password, false)?;
        let mut vault = File::open(file)?;
        let size = vault.metadata()?.len();
        if size < HEADER {
            return fail("That file is not a vault.");
        }
        let mut head = [0u8; HEADER as usize];
        head.copy_from_slice(&read_at(&mut vault, 0, HEADER as usize)?);
        if &head[..6] != MAGIC {
            return fail("That file is not a vault made by Zane's Utilities.");
        }
        if head[6] != VERSION {
            return fail("This vault was made by a newer version of the app.");
        }
        if !(14..=19).contains(&head[7]) || u32::from(head[8]) != R || u32::from(head[9]) != P {
            return fail("This vault uses settings this version does not support.");
        }
        let Some(master) = unwrap(&kek(password, &head[10..42], head[7])?, &head) else {
            return fail("Wrong password, or the vault file is damaged.");
        };
        let (data_key, index_key) = (subkey(&master, "data"), subkey(&master, "index"));

        let at = &head[POINTER_AT..];
        let offset = u64::from_le_bytes(at[..8].try_into().expect("8 bytes"));
        let length = u64::from(u32::from_le_bytes(at[8..12].try_into().expect("4 bytes")));
        let sum_ok = Sha256::digest(&at[..12])[..4] == at[12..];
        if !sum_ok
            || offset < HEADER
            || !(OVERHEAD..=MAX_INDEX).contains(&length)
            || offset.checked_add(length).is_none_or(|end| end > size)
        {
            return fail("The vault index pointer is damaged.");
        }
        let text = read_at(&mut vault, offset, length as usize).ok().and_then(|record| unseal(&index_key, INDEX_AAD, &record));
        let Some(text) = text else {
            return fail("The vault index failed its integrity check. The file is damaged or was changed.");
        };
        let files = parse_index(&String::from_utf8_lossy(&text), size)?;
        Ok(Self { file: file.to_owned(), head, master, data_key, index_key, files })
    }

    /// The vault file's name.
    pub fn name(&self) -> String {
        self.file.file_name().unwrap_or(self.file.as_os_str()).to_string_lossy().into_owned()
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    /// The files in the vault.
    pub fn files(&self) -> &[Entry] {
        &self.files
    }

    /// The total size of the files in the vault.
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }

    /// Adds files and folders. A folder is added with everything inside it; a file whose name is already in the
    /// vault replaces the old one. Nothing is added when the task is stopped.
    pub fn add(&mut self, paths: &[PathBuf], stop: &AtomicBool, report: &mut dyn FnMut(Progress)) -> Result<Added, Error> {
        let (mut items, mut failed, mut used) = (Vec::new(), Vec::new(), HashSet::new());
        let own = same_file_key(&self.file);
        for path in paths {
            let base = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
            // Two picked items with the same name become "name" and "name (2)".
            let (stem, ext) = split_ext(&base);
            let (mut name, mut n) = (base.clone(), 1);
            while !used.insert(name.to_lowercase()) {
                n += 1;
                name = format!("{stem} ({n}){ext}");
            }
            collect(path, name, &own, &mut items, &mut failed);
        }

        let mut vault = OpenOptions::new().read(true).write(true).open(&self.file)?;
        let start = vault.metadata()?.len();
        let appended = self.append(&mut vault, start, &items, &mut failed, stop, report);
        let (files, at) = match appended {
            Ok(Some(done)) => done,
            // Whatever was written is cut off again, so the vault is exactly as it was.
            Ok(None) => {
                vault.set_len(start)?;
                return Ok(Added { failed, ..Added::default() });
            }
            Err(err) => {
                let _ = vault.set_len(start);
                return Err(err);
            }
        };
        drop(vault);
        let added = files.iter().filter(|file| file.off >= start).count();
        let replaced = self.files.len() + added - files.len();
        self.files = files;
        self.head[POINTER_AT..].copy_from_slice(&at);
        if replaced > 0 {
            // The replaced files' data is still in the file; rewriting drops it. Failing here only costs disk space.
            if let Ok((head, files)) = self.rewrite(&self.files, &self.head, None, &AtomicBool::new(false), &mut |_| {}) {
                self.head = head;
                self.files = files;
            }
        }
        Ok(Added { added, replaced, failed })
    }

    /// Seals the items onto the end of the vault file, then writes the new index and points the header at it.
    /// Returns the new list of files and the new pointer, or `None` when no file could be added.
    fn append(
        &self,
        vault: &mut File,
        start: u64,
        items: &[Item],
        failed: &mut Vec<Failure>,
        stop: &AtomicBool,
        report: &mut dyn FnMut(Progress),
    ) -> Result<Option<Appended>, Error> {
        let total = items.iter().map(|item| fs::metadata(&item.path).map_or(0, |meta| meta.len())).sum();
        let mut meter = Meter::new(report, total);
        let mut buf = Zeroizing::new(vec![0u8; CHUNK as usize]);
        let mut position = start;
        let mut added = Vec::new();
        for item in items {
            stopped(stop)?;
            let mut id = [0u8; 16];
            random_bytes(&mut id)?;
            let offset = position;
            match self.seal_file(vault, item, &id, &mut position, &mut buf, stop, &mut meter) {
                Ok(size) => added.push(Entry { id: hex(&id), name: item.name.clone(), size, mtime: item.mtime, off: offset }),
                Err(Error::Stopped) => return Err(Error::Stopped),
                Err(Error::Failed(error)) => {
                    // The next file is written over what this one left behind.
                    position = offset;
                    failed.push(Failure { what: item.path.display().to_string(), error });
                }
            }
        }
        if added.is_empty() {
            return Ok(None);
        }
        let names: HashSet<String> = added.iter().map(|file| file.name.to_lowercase()).collect();
        let mut files: Vec<Entry> = self.files.iter().filter(|file| !names.contains(&file.name.to_lowercase())).cloned().collect();
        files.extend(added);
        let index = seal(&self.index_key, INDEX_AAD, index_text(&files).as_bytes())?;
        write_at(vault, position, &index)?;
        vault.sync_all()?;
        // Only now does the header point at the new index: a crash before this line leaves the old vault intact.
        let at = pointer(position, index.len() as u32);
        write_at(vault, POINTER_AT as u64, &at)?;
        vault.sync_all()?;
        Ok(Some((files, at)))
    }

    /// Encrypts one file from disk into records at `position`. Returns the file's size.
    #[allow(clippy::too_many_arguments)]
    fn seal_file(
        &self,
        vault: &mut File,
        item: &Item,
        id: &[u8; 16],
        position: &mut u64,
        buf: &mut [u8],
        stop: &AtomicBool,
        meter: &mut Meter<'_>,
    ) -> Result<u64, Error> {
        let mut source = File::open(&item.path)?;
        let size = source.metadata()?.len();
        let (mut read, mut index) = (0u64, 0u32);
        while read < size {
            stopped(stop)?;
            let n = (size - read).min(CHUNK) as usize;
            source.read_exact(&mut buf[..n]).map_err(|err| match err.kind() {
                io::ErrorKind::UnexpectedEof => Error::Failed("The file changed while it was being read.".to_owned()),
                _ => err.into(),
            })?;
            read += n as u64;
            let record = seal(&self.data_key, &chunk_aad(id, index, read >= size), &buf[..n])?;
            write_at(vault, *position, &record)?;
            *position += record.len() as u64;
            index += 1;
            meter.add(&item.name, n as u64);
        }
        Ok(size)
    }

    /// Decrypts the files with these ids into `dir`. Folders inside the vault become folders there; a name that is
    /// already taken gets " (2)" and so on. A file that fails its integrity check leaves nothing behind.
    pub fn extract(&self, ids: &[String], dir: &Path, stop: &AtomicBool, report: &mut dyn FnMut(Progress)) -> Result<Extracted, Error> {
        let list: Vec<&Entry> = self.files.iter().filter(|file| ids.contains(&file.id)).collect();
        if list.is_empty() {
            return fail("Nothing was selected.");
        }
        let mut vault = File::open(&self.file)?;
        let mut meter = Meter::new(report, list.iter().map(|file| file.size).sum());
        let mut out = Extracted::default();
        for file in list {
            if stop.load(Ordering::Relaxed) {
                out.cancelled = true;
                break;
            }
            match self.extract_one(&mut vault, file, dir, stop, &mut meter) {
                Ok(()) => {
                    out.count += 1;
                    out.bytes += file.size;
                }
                Err(Error::Stopped) => {
                    out.cancelled = true;
                    break;
                }
                Err(Error::Failed(error)) => out.failed.push(Failure { what: file.name.clone(), error }),
            }
        }
        Ok(out)
    }

    fn extract_one(&self, vault: &mut File, file: &Entry, dir: &Path, stop: &AtomicBool, meter: &mut Meter<'_>) -> Result<(), Error> {
        let parts = safe_parts(&file.name);
        let (last, folders) = parts.split_last().expect("split always gives at least one part");
        let folder = folders.iter().fold(dir.to_owned(), |path, part| path.join(part));
        fs::create_dir_all(&folder)?;
        let (path, mut out) = create_unique(&folder, last)?;
        let written = self.decrypt_into(vault, file, &mut out, stop, meter);
        if written.is_ok() && file.mtime > 0 {
            let changed = UNIX_EPOCH + Duration::from_millis(file.mtime as u64);
            let _ = out.set_times(FileTimes::new().set_accessed(SystemTime::now()).set_modified(changed));
        }
        drop(out);
        if written.is_err() {
            // No half-decrypted file is left behind.
            let _ = fs::remove_file(&path);
        }
        written
    }

    fn decrypt_into(&self, vault: &mut File, file: &Entry, out: &mut File, stop: &AtomicBool, meter: &mut Meter<'_>) -> Result<(), Error> {
        let id = id_bytes(&file.id).ok_or_else(|| Error::Failed("The vault index is damaged.".to_owned()))?;
        let chunks = file.size.div_ceil(CHUNK);
        let mut position = file.off;
        for index in 0..chunks {
            stopped(stop)?;
            let length = (file.size - index * CHUNK).min(CHUNK);
            let record = read_at(vault, position, (length + OVERHEAD) as usize)?;
            let plain = unseal(&self.data_key, &chunk_aad(&id, index as u32, index == chunks - 1), &record)
                .ok_or_else(|| Error::Failed(INTEGRITY.to_owned()))?;
            out.write_all(&plain)?;
            position += length + OVERHEAD;
            meter.add(&file.name, length);
        }
        Ok(())
    }

    /// Removes the files with these ids. The vault file is rewritten without them, so their data is gone for good.
    /// Returns how many were removed.
    pub fn remove(&mut self, ids: &[String], stop: &AtomicBool, report: &mut dyn FnMut(Progress)) -> Result<usize, Error> {
        let keep: Vec<Entry> = self.files.iter().filter(|file| !ids.contains(&file.id)).cloned().collect();
        let gone = self.files.len() - keep.len();
        if gone == 0 {
            return fail("Nothing was selected.");
        }
        let (head, files) = self.rewrite(&keep, &self.head, None, stop, report)?;
        self.head = head;
        self.files = files;
        Ok(gone)
    }

    /// Changes the password. Every file is re-encrypted under a new master key, so the old password opens nothing,
    /// not even an old copy of the header.
    pub fn change_password(&mut self, old: &str, new: &str, stop: &AtomicBool, report: &mut dyn FnMut(Progress)) -> Result<(), Error> {
        self.change_password_with_cost(old, new, LOG_N, stop, report)
    }

    /// As `change_password`, with a chosen scrypt cost for the new password.
    pub fn change_password_with_cost(
        &mut self,
        old: &str,
        new: &str,
        log_n: u8,
        stop: &AtomicBool,
        report: &mut dyn FnMut(Progress),
    ) -> Result<(), Error> {
        check_password(old, false)?;
        check_password(new, true)?;
        let current = unwrap(&kek(old, &self.head[10..42], self.head[7])?, &self.head);
        if !current.is_some_and(|master| bool::from(master.ct_eq(&*self.master))) {
            return fail("The current password is wrong.");
        }

        let mut head = self.head;
        random_bytes(&mut head[10..54])?;
        head[7] = log_n;
        let mut master = Zeroizing::new([0u8; 32]);
        random_bytes(&mut *master)?;
        wrap(&kek(new, &head[10..42], log_n)?, &master, &mut head)?;
        let rekey = Rekey { data: subkey(&master, "data"), index: subkey(&master, "index") };
        let (head, files) = self.rewrite(&self.files, &head, Some(&rekey), stop, report)?;
        self.master = master;
        self.data_key = rekey.data;
        self.index_key = rekey.index;
        self.head = head;
        self.files = files;
        Ok(())
    }

    /// Writes the vault again with only the files in `keep`, into a temporary file that then replaces the vault.
    /// With `rekey`, every chunk is decrypted and sealed again under the new keys. The vault is untouched on failure.
    fn rewrite(
        &self,
        keep: &[Entry],
        head: &[u8; HEADER as usize],
        rekey: Option<&Rekey>,
        stop: &AtomicBool,
        report: &mut dyn FnMut(Progress),
    ) -> Result<Rewritten, Error> {
        let mut suffix = [0u8; 4];
        random_bytes(&mut suffix)?;
        let mut temp = self.file.as_os_str().to_owned();
        temp.push(format!(".tmp-{}", hex(&suffix)));
        let temp = PathBuf::from(temp);

        let mut source = File::open(&self.file)?;
        let mut out = OpenOptions::new().write(true).create_new(true).open(&temp)?;
        let written = self.rewrite_into(&mut source, &mut out, keep, head, rekey, stop, report);
        drop(source);
        drop(out);
        let done = written.and_then(|done| Ok(fs::rename(&temp, &self.file).map(|()| done)?));
        if done.is_err() {
            let _ = fs::remove_file(&temp);
        }
        done
    }

    #[allow(clippy::too_many_arguments)]
    fn rewrite_into(
        &self,
        source: &mut File,
        out: &mut File,
        keep: &[Entry],
        head: &[u8; HEADER as usize],
        rekey: Option<&Rekey>,
        stop: &AtomicBool,
        report: &mut dyn FnMut(Progress),
    ) -> Result<Rewritten, Error> {
        let mut meter = Meter::new(report, keep.iter().map(|file| file.size).sum());
        let mut position = HEADER;
        let mut moved = Vec::with_capacity(keep.len());
        for file in keep {
            stopped(stop)?;
            let length = record_bytes(file.size);
            if let Some(rekey) = rekey {
                let id = id_bytes(&file.id).ok_or_else(|| Error::Failed("The vault index is damaged.".to_owned()))?;
                let chunks = file.size.div_ceil(CHUNK);
                let (mut from, mut to) = (file.off, position);
                for index in 0..chunks {
                    stopped(stop)?;
                    let plain_len = (file.size - index * CHUNK).min(CHUNK);
                    let aad = chunk_aad(&id, index as u32, index == chunks - 1);
                    let record = read_at(source, from, (plain_len + OVERHEAD) as usize)?;
                    let plain = unseal(&self.data_key, &aad, &record).ok_or_else(|| Error::Failed(INTEGRITY.to_owned()))?;
                    let record = seal(&rekey.data, &aad, &plain)?;
                    write_at(out, to, &record)?;
                    from += plain_len + OVERHEAD;
                    to += record.len() as u64;
                    meter.add(&file.name, plain_len);
                }
            } else {
                // The records are copied as they are: they do not depend on where in the file they sit.
                let mut copied = 0;
                while copied < length {
                    stopped(stop)?;
                    let n = (length - copied).min(4 * CHUNK);
                    let bytes = read_at(source, file.off + copied, n as usize)?;
                    write_at(out, position + copied, &bytes)?;
                    copied += n;
                    meter.add(&file.name, n);
                }
            }
            moved.push(Entry { off: position, ..file.clone() });
            position += length;
        }
        let index_key = rekey.map_or(&self.index_key, |rekey| &rekey.index);
        let index = seal(index_key, INDEX_AAD, index_text(&moved).as_bytes())?;
        write_at(out, position, &index)?;
        let mut head = *head;
        head[POINTER_AT..].copy_from_slice(&pointer(position, index.len() as u32));
        write_at(out, 0, &head)?;
        out.sync_all()?;
        Ok((head, moved))
    }
}

/// Lists the files under `path` as items named `name`, `name/child` and so on. Links are skipped; so is the vault
/// file itself. Anything that cannot be read is noted in `failed`.
fn collect(path: &Path, name: String, own: &str, items: &mut Vec<Item>, failed: &mut Vec<Failure>) {
    let listed = (|| -> io::Result<()> {
        let meta = fs::symlink_metadata(path)?;
        let kind = meta.file_type();
        if kind.is_symlink() {
            failed.push(Failure { what: path.display().to_string(), error: "Shortcuts and links are skipped.".to_owned() });
        } else if kind.is_dir() {
            for child in fs::read_dir(path)? {
                let child = child?;
                collect(&child.path(), format!("{name}/{}", child.file_name().to_string_lossy()), own, items, failed);
            }
        } else if kind.is_file() && same_file_key(path) != own {
            let mtime = meta.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).map_or(0, |since| since.as_millis() as i64);
            items.push(Item { path: path.to_owned(), name: name.clone(), mtime });
        }
        Ok(())
    })();
    if let Err(err) = listed {
        failed.push(Failure { what: path.display().to_string(), error: nice(&err) });
    }
}
