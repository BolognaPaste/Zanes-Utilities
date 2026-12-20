//! File shredder: overwrites each file five times, scrambling its name and dates on every pass, then deletes it.
//!
//! Ported from the Electron app's shred-ipc.js. The passes, the protected folders and the order of the steps are the
//! same. The PowerShell helper it used for creation times, attributes and hidden data streams is replaced by direct
//! Windows calls.

use std::collections::HashSet;
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Component, MAIN_SEPARATOR, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::protect::Protection;
use crate::store::random_bytes;

/// What one overwrite pass writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    /// The same byte everywhere.
    Fill(u8),
    /// Random data.
    Random,
}

/// The overwrite scheme: zeros, ones, random, an alternating bit pattern, random.
pub const PASSES: [Pass; 5] = [Pass::Fill(0x00), Pass::Fill(0xff), Pass::Random, Pass::Fill(0xaa), Pass::Random];

/// The characters scrambled names are made of.
pub const NAME_CHARS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// How much is written at a time.
const CHUNK: usize = 4 * 1024 * 1024;
/// Scrambled dates fall between 1980 and 2030 (milliseconds since 1970).
const TIME_FROM_MS: u64 = 315_532_800_000;
const TIME_TO_MS: u64 = 1_893_456_000_000;
const SEPARATORS: [char; 2] = ['\\', '/'];
const PROTECTED: &str = "This is a protected system location.";

// ---------------------------------------------------------------------------------------------------------------------
// Protected locations

/// A path made absolute, without `\\?\`, without a trailing separator and in lower case: the form paths are compared in.
fn norm(path: &Path) -> Option<String> {
    let full = std::path::absolute(path).ok()?;
    let text = full.to_string_lossy();
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned(),
    };
    Some(text.trim_end_matches(SEPARATORS).to_lowercase())
}

fn resolved_name(path: &Path) -> Option<String> {
    fs::canonicalize(path).ok().and_then(|real| norm(&real))
}

/// Environment paths can themselves use 8.3 names or junctions. Keep the supplied
/// spelling too, so protection still applies when a folder cannot be opened.
fn protected_names(path: &Path) -> impl Iterator<Item = String> {
    norm(path).into_iter().chain(resolved_name(path))
}

/// The drive or share a normalised path is on, in the same form.
fn root_of(normalised: &str) -> String {
    let root: PathBuf = Path::new(normalised).components().take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir)).collect();
    root.to_string_lossy().trim_end_matches(SEPARATORS).to_owned()
}

/// The places that can never be shredded: drive roots, the Windows folder and everything in it, and the program,
/// profile and app-data folders together with every folder that contains one of them.
#[derive(Clone, Debug)]
pub struct Protected {
    system: Vec<String>,
    places: Vec<String>,
}

impl Protected {
    /// Reads the folders from environment variables given by `env`, plus the user's home folder.
    pub fn new(env: impl Fn(&str) -> Option<String>, home: Option<PathBuf>) -> Self {
        let env = |key: &str| env(key).filter(|value| !value.is_empty());
        let system = env("SystemRoot").unwrap_or_else(|| r"C:\Windows".to_owned());
        let mut folders: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "ProgramData", "USERPROFILE", "APPDATA", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(env)
            .map(PathBuf::from)
            .collect();
        if let Some(home) = home {
            folders.extend(home.parent().map(Path::to_owned));
            folders.push(home);
        }
        Self {
            system: protected_names(Path::new(&system)).collect(),
            places: folders.iter().flat_map(|folder| protected_names(folder)).collect(),
        }
    }

    /// The protected places of this PC.
    pub fn from_system() -> Self {
        Self::new(|key| std::env::var(key).ok(), std::env::home_dir())
    }

    fn covers_normalised(&self, n: &str) -> bool {
        let inside = |folder: &str, path: &str| path.strip_prefix(folder).is_some_and(|rest| rest.starts_with(MAIN_SEPARATOR));
        root_of(n) == n
            || self.system.iter().any(|system| n == system || inside(system, n))
            || self.places.iter().any(|place| place == n || inside(n, place))
    }

    /// True when `path` must not be shredded. Refuse paths that cannot be made absolute.
    pub fn covers(&self, path: &Path) -> bool {
        let Some(n) = norm(path) else { return true };
        if self.covers_normalised(&n) {
            return true;
        }
        // The same check on where the path really leads, so a short (8.3) name or a link into a protected folder is caught.
        resolved_name(path).is_some_and(|real| self.covers_normalised(&real))
    }
}

/// True when `path` is a protected location on this PC.
pub fn is_protected(path: &Path) -> bool {
    Protected::from_system().covers(path)
}

// ---------------------------------------------------------------------------------------------------------------------
// Random names and dates

/// A random number below `n`, every value equally likely.
fn random_below(n: u64) -> io::Result<u64> {
    // Values above `limit` are drawn again; taking them modulo `n` would favour the low numbers.
    let limit = u64::MAX - (u64::MAX % n + 1) % n;
    loop {
        let mut bytes = [0u8; 8];
        random_bytes(&mut bytes)?;
        let value = u64::from_le_bytes(bytes);
        if value <= limit {
            return Ok(value % n);
        }
    }
}

/// A random name of `len` lowercase letters and digits, every character equally likely.
pub fn rand_name(len: usize) -> io::Result<String> {
    let mut name = String::with_capacity(len);
    let mut bytes = [0u8; 64];
    while name.len() < len {
        random_bytes(&mut bytes)?;
        // 252 is 7 x 36. A byte of 252 or more is skipped, because taking it modulo 36 would favour the first four characters.
        let usable = bytes.iter().filter(|byte| **byte < 252).take(len - name.len());
        name.extend(usable.map(|byte| char::from(NAME_CHARS[usize::from(byte % 36)])));
    }
    Ok(name)
}

/// How long a scrambled name for this path is: as long as the real name, but between 8 and 200 characters.
fn name_len(path: &Path) -> usize {
    path.file_name().map_or(0, |name| name.to_string_lossy().encode_utf16().count()).clamp(8, 200)
}

fn rand_time() -> io::Result<SystemTime> {
    Ok(UNIX_EPOCH + Duration::from_millis(TIME_FROM_MS + random_below(TIME_TO_MS - TIME_FROM_MS)?))
}

/// Random accessed, modified and (on Windows) created times.
fn random_times() -> io::Result<FileTimes> {
    let times = FileTimes::new().set_accessed(rand_time()?).set_modified(rand_time()?);
    #[cfg(windows)]
    let times = std::os::windows::fs::FileTimesExt::set_created(times, rand_time()?);
    Ok(times)
}

/// True unless the path is known not to exist. Links are not followed.
fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).map_or_else(|err| err.kind() != io::ErrorKind::NotFound, |_| true)
}

/// Renames `path` to a random name in the same folder. Returns the new path, or the old one when the rename did not work.
fn scramble_name(path: &Path, len: usize) -> PathBuf {
    let Some(dir) = path.parent() else { return path.to_owned() };
    for _ in 0..20 {
        let Ok(name) = rand_name(len) else { break };
        let renamed = dir.join(name);
        if exists(&renamed) {
            continue;
        }
        return if fs::rename(path, &renamed).is_ok() { renamed } else { path.to_owned() };
    }
    path.to_owned()
}

/// Puts a scrambled item back under its real name after a failure, when that name is still free.
fn restore_name(current: &mut PathBuf, original: &Path) {
    if current != original && !exists(original) && fs::rename(&*current, original).is_ok() {
        *current = original.to_owned();
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Windows details: attributes, hidden data streams, folder handles

#[cfg(windows)]
mod win {
    use std::ffi::{OsStr, OsString};
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES, FindClose, FindFirstStreamW, FindNextStreamW,
        FindStreamInfoStandard, SetFileAttributesW, WIN32_FIND_STREAM_DATA,
    };

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    /// Clears read-only, hidden, system and the other attributes, so the file can be written and nothing of them stays behind.
    pub fn clear_attributes(path: &Path) {
        let path = wide(path.as_os_str());
        // SAFETY: `path` is a NUL-terminated UTF-16 string that lives until the call returns.
        unsafe { SetFileAttributesW(path.as_ptr(), FILE_ATTRIBUTE_NORMAL) };
    }

    /// The file's alternate data streams as name (e.g. `:Zone.Identifier:$DATA`) and size. The file's own data is left out.
    fn alternate_streams(path: &Path) -> Vec<(OsString, u64)> {
        let path = wide(path.as_os_str());
        // SAFETY: the structure is plain data, for which all zeros is a valid value.
        let mut data: WIN32_FIND_STREAM_DATA = unsafe { std::mem::zeroed() };
        // SAFETY: `path` is NUL-terminated and `data` is the structure this information level writes to.
        let search = unsafe { FindFirstStreamW(path.as_ptr(), FindStreamInfoStandard, (&raw mut data).cast(), 0) };
        if search == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut streams = Vec::new();
        loop {
            let len = data.cStreamName.iter().position(|unit| *unit == 0).unwrap_or(data.cStreamName.len());
            let name = OsString::from_wide(&data.cStreamName[..len]);
            if name != "::$DATA" {
                streams.push((name, u64::try_from(data.StreamSize).unwrap_or(0)));
            }
            // SAFETY: `search` is the open search handle and `data` is still valid to write to.
            if unsafe { FindNextStreamW(search, (&raw mut data).cast()) } == 0 {
                break;
            }
        }
        // SAFETY: `search` came from FindFirstStreamW and is closed exactly once.
        unsafe { FindClose(search) };
        streams
    }

    /// Overwrites every alternate data stream of the file with random data and removes it. Failures are skipped.
    pub fn scrub_streams(path: &Path) {
        for (name, size) in alternate_streams(path) {
            let mut stream = path.as_os_str().to_owned();
            stream.push(&name);
            if let Ok(mut file) = OpenOptions::new().write(true).open(&stream) {
                let _ = write_random(&mut file, size).and_then(|()| file.sync_all());
            }
            let _ = std::fs::remove_file(&stream);
        }
    }

    fn write_random(file: &mut File, mut left: u64) -> io::Result<()> {
        let mut buf = vec![0u8; 1024 * 1024];
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            super::random_bytes(&mut buf[..n])?;
            file.write_all(&buf[..n])?;
            left -= n as u64;
        }
        Ok(())
    }

    /// Opens a folder so its dates can be changed.
    pub fn open_dir(dir: &Path) -> io::Result<File> {
        OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir)
    }
}

#[cfg(not(windows))]
mod win {
    use std::fs::File;
    use std::path::Path;

    pub fn clear_attributes(path: &Path) {
        if let Ok(meta) = std::fs::metadata(path) {
            let mut permissions = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(path, permissions);
        }
    }

    pub fn scrub_streams(_path: &Path) {}

    pub fn open_dir(dir: &Path) -> std::io::Result<File> {
        File::open(dir)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Shredding

/// What the shredder is doing right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A file is being overwritten.
    File {
        name: String,
        /// Which file this is, counting from 1.
        index: usize,
        count: usize,
        /// Which pass is running, counting from 1.
        pass: usize,
        /// Bytes written so far and bytes to write, over all files and passes.
        done: u64,
        total: u64,
    },
    /// Every file is done; the emptied folders are being removed.
    Folders,
}

/// Something that could not be shredded, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub path: PathBuf,
    pub error: String,
}

impl Failure {
    fn new(path: &Path, error: impl ToString) -> Self {
        Self { path: path.to_owned(), error: error.to_string() }
    }
}

/// The result of one shred.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Files overwritten and deleted.
    pub files: u64,
    pub folders: u64,
    /// The size of the shredded files, counted once (not per pass).
    pub bytes: u64,
    pub failed: Vec<Failure>,
    /// The shred was stopped before it finished.
    pub cancelled: bool,
}

impl Outcome {
    /// One sentence saying what was shredded, e.g. "Shredded 2 files and 1 folder (1.50 KB, 5 passes each)."
    pub fn summary(&self) -> String {
        let plural = |n: u64| if n == 1 { "" } else { "s" };
        let folders = if self.folders > 0 { format!(" and {} folder{}", self.folders, plural(self.folders)) } else { String::new() };
        format!(
            "{}Shredded {} file{}{folders} ({}, {} passes each).",
            if self.cancelled { "Stopped. " } else { "" },
            self.files,
            plural(self.files),
            size_text(self.bytes),
            PASSES.len(),
        )
    }
}

/// A file or link found inside the chosen items.
struct Entry {
    path: PathBuf,
    size: u64,
    /// A symbolic link or junction. It is removed without touching what it points at.
    link: bool,
}

/// Lists everything under `path`: files and links into `files`, folders into `dirs` with the deepest first.
fn collect(path: &Path, files: &mut Vec<Entry>, dirs: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) -> io::Result<()> {
    if !seen.insert(path.to_owned()) {
        return Ok(());
    }
    let meta = fs::symlink_metadata(path)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        files.push(Entry { path: path.to_owned(), size: 0, link: true });
    } else if kind.is_dir() {
        for child in fs::read_dir(path)? {
            collect(&child?.path(), files, dirs, seen)?;
        }
        dirs.push(path.to_owned());
    } else if kind.is_file() {
        files.push(Entry { path: path.to_owned(), size: meta.len(), link: false });
    }
    Ok(())
}

/// Why a file was not shredded.
enum Halt {
    Stopped,
    Failed(io::Error),
}

impl From<io::Error> for Halt {
    fn from(err: io::Error) -> Self {
        Self::Failed(err)
    }
}

/// Replaces the file's dates and hidden data streams, then gives it a new random name.
fn scrub(file: &File, current: &mut PathBuf, len: usize) {
    if let Ok(times) = random_times() {
        let _ = file.set_times(times);
    }
    win::scrub_streams(current);
    *current = scramble_name(current, len);
}

/// One pass: writes `pattern` over the first `size` bytes of the file and flushes it to the disk.
fn overwrite(file: &mut File, size: u64, pattern: Pass, buf: &mut [u8], stop: &AtomicBool, mut wrote: impl FnMut(u64)) -> Result<(), Halt> {
    if let Pass::Fill(byte) = pattern {
        buf.fill(byte);
    }
    file.seek(SeekFrom::Start(0))?;
    let mut left = size;
    while left > 0 {
        if stop.load(Ordering::Relaxed) {
            return Err(Halt::Stopped);
        }
        let n = usize::try_from(left).unwrap_or(buf.len()).min(buf.len());
        if pattern == Pass::Random {
            random_bytes(&mut buf[..n])?;
        }
        file.write_all(&buf[..n])?;
        left -= n as u64;
        wrote(n as u64);
    }
    Ok(file.sync_all()?)
}

/// Overwrites and deletes one file. `current` follows the file through its renames.
fn shred_file(entry: &Entry, current: &mut PathBuf, stop: &AtomicBool, mut wrote: impl FnMut(usize, u64)) -> Result<(), Halt> {
    let len = name_len(&entry.path);
    if entry.link {
        *current = scramble_name(current, len);
        return Ok(fs::remove_file(&*current).or_else(|_| fs::remove_dir(&*current))?);
    }
    win::clear_attributes(&entry.path);
    let mut file = OpenOptions::new().read(true).write(true).open(&entry.path)?;
    let mut buf = vec![0u8; usize::try_from(entry.size).unwrap_or(CHUNK).clamp(1, CHUNK)];
    for (pass, pattern) in PASSES.iter().enumerate() {
        overwrite(&mut file, entry.size, *pattern, &mut buf, stop, |written| wrote(pass, written))?;
        scrub(&file, current, len);
    }
    file.set_len(0)?;
    scrub(&file, current, len);
    drop(file);
    fs::remove_file(&*current)?;
    Ok(())
}

/// Removes a folder. An empty one first has its dates and name scrambled once per pass.
fn shred_dir(dir: &Path, current: &mut PathBuf) -> io::Result<()> {
    if fs::read_dir(dir)?.next().is_none() {
        let len = name_len(dir);
        for _ in PASSES {
            if let (Ok(handle), Ok(times)) = (win::open_dir(current), random_times()) {
                let _ = handle.set_times(times);
            }
            *current = scramble_name(current, len);
        }
    }
    fs::remove_dir(&*current)
}

/// Shreds the given files and folders. Folders are shredded with everything inside them.
///
/// `stop` cancels the shred when set; the file being written is left on disk under its real name. `report` is told
/// what is happening, at most about ten times a second. Protected locations are refused.
pub fn shred(paths: &[PathBuf], stop: &AtomicBool, mut report: impl FnMut(Event)) -> Outcome {
    let protected = Protected::from_system();
    let mut out = Outcome::default();
    let (mut files, mut dirs, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    for path in paths {
        if protected.covers(path) {
            out.failed.push(Failure::new(path, PROTECTED));
        } else if let Err(err) = collect(path, &mut files, &mut dirs, &mut seen) {
            out.failed.push(Failure::new(path, err));
        }
    }

    let count = files.len();
    let total: u64 = files.iter().map(|file| file.size * PASSES.len() as u64).sum();
    let mut done = 0u64;
    let mut last_report = Instant::now();
    for (i, entry) in files.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let name = entry.path.file_name().unwrap_or(entry.path.as_os_str()).to_string_lossy().into_owned();
        let mut show =
            |pass: usize, done: u64| report(Event::File { name: name.clone(), index: i + 1, count, pass: pass + 1, done, total });
        show(0, done);
        let mut current = entry.path.clone();
        let result = shred_file(entry, &mut current, stop, |pass, written| {
            done += written;
            if last_report.elapsed() >= Duration::from_millis(100) {
                last_report = Instant::now();
                show(pass, done);
            }
        });
        match result {
            Ok(()) if entry.link => {}
            Ok(()) => {
                out.files += 1;
                out.bytes += entry.size;
            }
            Err(halt) => {
                restore_name(&mut current, &entry.path);
                match halt {
                    Halt::Stopped => break,
                    Halt::Failed(err) => out.failed.push(Failure::new(&current, err)),
                }
            }
        }
    }
    out.cancelled = stop.load(Ordering::Relaxed);

    if !out.cancelled {
        report(Event::Folders);
        for dir in &dirs {
            let mut current = dir.clone();
            match shred_dir(dir, &mut current) {
                Ok(()) => out.folders += 1,
                Err(err) => {
                    restore_name(&mut current, dir);
                    // A folder that still holds a file that failed is not listed again.
                    if !out.failed.iter().any(|failure| failure.path.starts_with(dir)) {
                        out.failed.push(Failure::new(dir, err));
                    }
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------------
// Running totals

/// How much has been shredded so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Totals {
    pub bytes: u64,
    pub files: u64,
    pub folders: u64,
    /// When the last shred finished, in milliseconds since 1970. 0 means never.
    pub last: i64,
}

impl Totals {
    pub fn is_empty(&self) -> bool {
        self.bytes == 0 && self.files == 0 && self.folders == 0
    }
}

/// The shredding totals and the JSON file they are kept in.
#[derive(Debug)]
pub struct Stats {
    path: PathBuf,
    protection: Protection,
    pub totals: Totals,
    /// True when the last save failed.
    pub save_failed: bool,
}

impl Stats {
    /// Loads the totals; a missing or unreadable file gives zeros.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        Self::load_with(path, Protection::none())
    }

    /// As `load`, reading and saving the file through data protection.
    pub fn load_with(path: impl Into<PathBuf>, protection: Protection) -> Self {
        let path = path.into();
        let totals = protection.read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self { path, protection, totals, save_failed: false }
    }

    /// Adds a finished shred. A shred that removed nothing changes nothing.
    pub fn record(&mut self, outcome: &Outcome, now_ms: i64) {
        if outcome.files == 0 && outcome.folders == 0 {
            return;
        }
        self.totals.bytes += outcome.bytes;
        self.totals.files += outcome.files;
        self.totals.folders += outcome.folders;
        self.totals.last = now_ms;
        let written = serde_json::to_vec(&self.totals).map_err(io::Error::from).and_then(|json| self.protection.write(&self.path, &json));
        self.save_failed = written.is_err();
    }

    /// Forgets the totals and deletes their file.
    pub fn reset(&mut self) {
        self.totals = Totals::default();
        self.save_failed = self.protection.remove(&self.path).is_err_and(|err| err.kind() != io::ErrorKind::NotFound);
    }
}

/// A size for people, e.g. "0 B", "1.50 KB", "12.3 MB", "512 GB".
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut n = bytes as f64;
    let mut unit = 0;
    while n >= 1024.0 && unit < UNITS.len() - 1 {
        n /= 1024.0;
        unit += 1;
    }
    // Halves round up, as in the original.
    let rounded = |decimals: i32| (n * 10f64.powi(decimals)).round() / 10f64.powi(decimals);
    let number = match (unit, n) {
        (0, _) => format!("{bytes}"),
        (_, n) if n >= 100.0 => format!("{:.0}", rounded(0)),
        (_, n) if n >= 10.0 => format!("{:.1}", rounded(1)),
        _ => format!("{:.2}", rounded(2)),
    };
    format!("{number} {}", UNITS[unit])
}

/// A count with thousands separators, e.g. "12,345".
pub fn count_text(n: u64) -> String {
    let digits = n.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn temp_file(tag: &str, content: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("zu-shred-unit-{tag}-{}", std::process::id()));
        fs::write(&path, content).unwrap();
        path
    }

    fn read_back(file: &mut File) -> Vec<u8> {
        let mut content = Vec::new();
        file.seek(SeekFrom::Start(0)).unwrap();
        file.read_to_end(&mut content).unwrap();
        content
    }

    #[test]
    fn each_pass_rewrites_the_whole_file_in_place() {
        // Bigger than the buffer, and not a multiple of it, so the last short chunk is covered too.
        let original = vec![0x5au8; 10_000];
        let path = temp_file("pass", &original);
        let mut file = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let mut buf = vec![0u8; 4096];
        let stop = AtomicBool::new(false);

        for byte in [0x00, 0xff, 0xaa] {
            let mut written = 0;
            assert!(overwrite(&mut file, 10_000, Pass::Fill(byte), &mut buf, &stop, |n| written += n).is_ok());
            assert_eq!(written, 10_000);
            assert_eq!(read_back(&mut file), vec![byte; 10_000]);
        }

        assert!(overwrite(&mut file, 10_000, Pass::Random, &mut buf, &stop, |_| {}).is_ok());
        let first = read_back(&mut file);
        assert!(overwrite(&mut file, 10_000, Pass::Random, &mut buf, &stop, |_| {}).is_ok());
        let second = read_back(&mut file);
        assert_eq!((first.len(), second.len()), (10_000, 10_000));
        assert_ne!(first, second);
        // Random data has no long runs of one byte; a fill pass left behind would.
        assert!(first.windows(16).all(|w| w.iter().any(|b| *b != w[0])));

        drop(file);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_stopped_pass_writes_nothing_more() {
        let path = temp_file("stop", &[0x5a; 100]);
        let mut file = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let stop = AtomicBool::new(true);
        assert!(matches!(overwrite(&mut file, 100, Pass::Fill(0), &mut [0u8; 16], &stop, |_| {}), Err(Halt::Stopped)));
        assert_eq!(read_back(&mut file), vec![0x5a; 100]);
        drop(file);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn random_numbers_stay_below_the_limit_and_reach_every_value() {
        let mut seen = [false; 5];
        for _ in 0..2000 {
            seen[random_below(5).unwrap() as usize] = true;
        }
        assert_eq!(seen, [true; 5]);
        assert_eq!(random_below(1).unwrap(), 0);
        let time = rand_time().unwrap().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
        assert!((TIME_FROM_MS..TIME_TO_MS).contains(&time));
    }

    #[test]
    fn scrambled_names_are_between_8_and_200_characters() {
        assert_eq!(name_len(Path::new("a.txt")), 8);
        assert_eq!(name_len(Path::new("dir/a-much-longer-name.bin")), 22);
        assert_eq!(name_len(Path::new(&"x".repeat(300))), 200);
    }
}
