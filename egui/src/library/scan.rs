//! Finding installed games: Steam's `appmanifest_*.acf` files and the libraries listed in `libraryfolders.vdf`, and the
//! Epic Games Launcher's `.item` manifests.
//!
//! Ported from app.js (`pSteam`, `pEpic`, `scanFolder`, `findGames`). The parsing rules are the same; the native app reads
//! the folders itself, so it searches every Steam library Windows knows about instead of asking for each folder.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::{Folders, Game, Search, Store};

/// Where Steam keeps its manifests by default (shown in hints).
pub const STEAM_HINT: &str = r"C:\Program Files (x86)\Steam\steamapps";
/// Where the Epic Games Launcher keeps its manifests by default (shown in hints).
pub const EPIC_HINT: &str = r"C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests";
/// Bigger files are skipped, as in app.js (`f.size > 2e6`).
pub const MAX_FILE: u64 = 2_000_000;
/// The most Steam folders one scan visits (guards against a huge `libraryfolders.vdf`).
const MAX_FOLDERS: usize = 100;

// ---------------------------------------------------------------------------------------------------------------------
// Text helpers

/// The text without a leading UTF-8 byte order mark.
fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// A pattern for one `"key"  "value"` pair of a Steam manifest; the value is group 1. Keys are case-insensitive.
fn acf_key(key: &str) -> Regex {
    Regex::new(&format!(r#"(?i)"{key}"\s+"([^"]*)""#)).expect("pattern")
}

static APPID: LazyLock<Regex> = LazyLock::new(|| acf_key("appid"));
static NAME: LazyLock<Regex> = LazyLock::new(|| acf_key("name"));
static INSTALL_DIR: LazyLock<Regex> = LazyLock::new(|| acf_key("installdir"));
static SIZE_ON_DISK: LazyLock<Regex> = LazyLock::new(|| acf_key("SizeOnDisk"));
static LAST_UPDATED: LazyLock<Regex> = LazyLock::new(|| acf_key("LastUpdated"));
static LIBRARY_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)"path"\s+"([^"]+)""#).expect("pattern"));

/// Group 1 of the first match in the whole text, like JavaScript's `String.match` without the `g` flag.
fn first<'t>(re: &Regex, text: &'t str) -> Option<&'t str> {
    re.captures(text).and_then(|c| c.get(1)).map(|m| m.as_str())
}

/// JavaScript's `+text || 0`, as a whole, non-negative number: anything that is not a finite number of at least 0 is 0.
fn whole(text: &str) -> u64 {
    let text = text.trim();
    if let Ok(n) = text.parse::<u64>() {
        return n;
    }
    match text.parse::<f64>() {
        Ok(f) if f.is_finite() && f >= 0.0 => f as u64,
        _ => 0,
    }
}

/// A JSON number, or text holding one, as a whole number; anything else is 0.
fn json_number(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n.as_u64().unwrap_or_else(|| n.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map_or(0, |f| f as u64)),
        Some(Value::String(text)) => whole(text),
        _ => 0,
    }
}

/// "" for one, "s" otherwise.
fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// A folder path for comparing: `\` only, no trailing separator, lower-case.
fn folder_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

// ---------------------------------------------------------------------------------------------------------------------
// Parsers

/// One Steam `appmanifest_<id>.acf`; `None` if it has no app id or name.
pub fn parse_acf(text: &str) -> Option<Game> {
    let text = strip_bom(text);
    let app: String = first(&APPID, text).unwrap_or("").chars().filter(char::is_ascii_digit).collect();
    let name = first(&NAME, text).unwrap_or("");
    if app.is_empty() || name.is_empty() {
        return None;
    }
    Some(Game {
        store: Store::Steam,
        id: format!("s{app}"),
        app,
        name: name.to_owned(),
        dir: first(&INSTALL_DIR, text).unwrap_or("").to_owned(),
        size: whole(first(&SIZE_ON_DISK, text).unwrap_or("")),
        upd: i64::try_from(whole(first(&LAST_UPDATED, text).unwrap_or(""))).unwrap_or(i64::MAX),
        ..Game::default()
    })
}

/// JavaScript's `encodeURIComponent`: everything but letters, digits and `-_.!~*'()` becomes `%XX` for each UTF-8 byte.
pub fn encode_uri_component(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    out
}

/// The address that starts an Epic game through the launcher; empty if the manifest names no app.
pub fn epic_launch_url(namespace: &str, item: &str, app: &str) -> String {
    if app.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = if !namespace.is_empty() && !item.is_empty() { vec![namespace, item, app] } else { vec![app] };
    let parts: Vec<String> = parts.into_iter().map(encode_uri_component).collect();
    format!("com.epicgames.launcher://apps/{}?action=launch&silent=true", parts.join("%3A"))
}

/// One Epic Games Launcher `.item` manifest (JSON); `None` if it is not an object with a display name.
pub fn parse_epic_item(text: &str) -> Option<Game> {
    let value: Value = serde_json::from_str(strip_bom(text)).ok()?;
    let object = value.as_object()?;
    let text_of = |key: &str| object.get(key).and_then(Value::as_str).unwrap_or("");
    let name = text_of("DisplayName");
    if name.is_empty() {
        return None;
    }
    let key = [text_of("CatalogItemId"), text_of("AppName"), name].into_iter().find(|part| !part.is_empty()).unwrap_or(name);
    Some(Game {
        store: Store::Epic,
        id: format!("e{key}"),
        name: name.to_owned(),
        dir: text_of("InstallLocation").to_owned(),
        size: json_number(object.get("InstallSize")),
        ver: text_of("AppVersionString").to_owned(),
        launch: epic_launch_url(text_of("CatalogNamespace"), text_of("CatalogItemId"), text_of("AppName")),
        ..Game::default()
    })
}

/// The library paths listed in Steam's `libraryfolders.vdf`, in order, with each escaped `\\` turned into one `\`.
pub fn library_folders(vdf: &str) -> Vec<PathBuf> {
    LIBRARY_PATH.captures_iter(vdf).filter_map(|c| c.get(1)).map(|m| PathBuf::from(m.as_str().replace(r"\\", r"\"))).collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// Where to search

/// Where a store search starts on this PC.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roots {
    /// Steam install folders.
    pub steam: Vec<PathBuf>,
    /// Epic manifest folders.
    pub epic: Vec<PathBuf>,
}

/// An environment variable as a folder, if it is set and not empty.
fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

impl Roots {
    /// The folders on this PC. Reads the registry; never fails.
    pub fn this_pc() -> Self {
        let mut candidates: Vec<PathBuf> = win::steam_paths();
        candidates.extend(env_dir("ProgramFiles(x86)").map(|p| p.join("Steam")));
        candidates.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
        let steam = candidates.iter().find(|p| p.is_dir()).or_else(|| candidates.first()).cloned().into_iter().collect();
        let program_data = env_dir("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let epic = vec![program_data.join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests")];
        Self { steam, epic }
    }

    /// For testing: the same folder stands in for Steam and Epic.
    pub fn fake(dir: &Path) -> Self {
        Self { steam: vec![dir.to_path_buf()], epic: vec![dir.to_path_buf()] }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Reading folders

/// A folder's entries as name and path, sorted by name; `None` if it cannot be listed.
fn files(dir: &Path) -> Option<Vec<(String, PathBuf)>> {
    let mut entries: Vec<(String, PathBuf)> =
        fs::read_dir(dir).ok()?.filter_map(Result::ok).map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Some(entries)
}

/// A file of at most [`MAX_FILE`] bytes as text; folders and bigger files give `None`. The byte order mark stays in.
fn read_small(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_FILE {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// True for `appmanifest_<digits>.acf`, in any case.
fn is_manifest(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower
        .strip_prefix("appmanifest_")
        .and_then(|rest| rest.strip_suffix(".acf"))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// True for a name ending in `.item`, in any case.
fn is_item(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".item")
}

// ---------------------------------------------------------------------------------------------------------------------
// Scanning

/// The games found, de-duplicated by id, and how many of the searched folders could be read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The games, in the order they were found.
    pub games: Vec<Game>,
    /// How many folders could be read.
    pub folders: usize,
}

/// Queues a Steam folder unless it, or the same library seen through its steamapps folder, is already queued.
fn push_steam(work: &mut Vec<PathBuf>, seen: &mut HashSet<String>, dir: PathBuf) {
    let key = folder_key(&dir);
    if seen.contains(&key) || work.len() >= MAX_FOLDERS {
        return;
    }
    seen.insert(key);
    seen.insert(folder_key(&dir.join("steamapps")));
    let is_steamapps = dir.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("steamapps"));
    if let (true, Some(parent)) = (is_steamapps, dir.parent()) {
        seen.insert(folder_key(parent));
    }
    work.push(dir);
}

/// Searches each folder and its `steamapps` folder, following every library `libraryfolders.vdf` lists.
pub fn scan_steam(dirs: &[PathBuf]) -> Found {
    let mut work = Vec::new();
    let mut seen = HashSet::new();
    for dir in dirs {
        push_steam(&mut work, &mut seen, dir.clone());
    }
    let mut ids = HashSet::new();
    let mut games = Vec::new();
    let mut folders = 0;
    let mut next = 0;
    while let Some(dir) = work.get(next).cloned() {
        next += 1;
        let mut readable = false;
        for listing in [dir.clone(), dir.join("steamapps")] {
            let Some(entries) = files(&listing) else { continue };
            readable = true;
            for (name, path) in entries {
                if is_manifest(&name) {
                    if let Some(game) = read_small(&path).as_deref().and_then(parse_acf)
                        && ids.insert(game.id.clone())
                    {
                        games.push(game);
                    }
                } else if name.eq_ignore_ascii_case("libraryfolders.vdf")
                    && let Some(text) = read_small(&path)
                {
                    for library in library_folders(&text).into_iter().filter(|p| p.is_absolute()) {
                        push_steam(&mut work, &mut seen, library);
                    }
                }
            }
        }
        if readable {
            folders += 1;
        }
    }
    Found { games, folders }
}

/// Searches each folder and the places the launcher keeps manifests under it.
pub fn scan_epic(dirs: &[PathBuf]) -> Found {
    let mut seen = HashSet::new();
    let mut ids = HashSet::new();
    let mut games = Vec::new();
    let mut folders = 0;
    for dir in dirs {
        if !seen.insert(folder_key(dir)) {
            continue;
        }
        let mut readable = false;
        let listings = [
            dir.clone(),
            dir.join("Data").join("Manifests"),
            dir.join("EpicGamesLauncher").join("Data").join("Manifests"),
            dir.join("Manifests"),
        ];
        for listing in listings {
            let Some(entries) = files(&listing) else { continue };
            readable = true;
            for (name, path) in entries {
                if is_item(&name)
                    && let Some(game) = read_small(&path).as_deref().and_then(parse_epic_item)
                    && ids.insert(game.id.clone())
                {
                    games.push(game);
                }
            }
        }
        if readable {
            folders += 1;
        }
    }
    Found { games, folders }
}

// ---------------------------------------------------------------------------------------------------------------------
// Running a search

/// The result of one search, handed back from the search thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The search that was run.
    pub search: Search,
    /// The games it found.
    pub games: Vec<Game>,
    /// How many folders it could read.
    pub folders: usize,
}

/// The folders this PC starts a store's search from.
fn store_roots(roots: &Roots, store: Store) -> &[PathBuf] {
    match store {
        Store::Steam => &roots.steam,
        Store::Epic => &roots.epic,
        Store::Custom => &[],
    }
}

/// The store's folders on this PC (if `with_roots`) followed by the folders the user added for it.
fn store_dirs(roots: &Roots, folders: &Folders, store: Store, with_roots: bool) -> Vec<PathBuf> {
    let mut dirs = if with_roots { store_roots(roots, store).to_vec() } else { Vec::new() };
    dirs.extend(folders.dirs(store).iter().map(PathBuf::from));
    dirs
}

/// Searches the folders with the store's rules.
fn scan_store(store: Store, dirs: &[PathBuf]) -> Found {
    match store {
        Store::Steam => scan_steam(dirs),
        Store::Epic => scan_epic(dirs),
        Store::Custom => Found::default(),
    }
}

/// Both lists of games, without a game twice, and the folders of both added up.
fn combine(mut a: Found, b: Found) -> Found {
    let mut ids: HashSet<String> = a.games.iter().map(|g| g.id.clone()).collect();
    a.games.extend(b.games.into_iter().filter(|g| ids.insert(g.id.clone())));
    a.folders += b.folders;
    a
}

/// Runs a search. Blocking: it only reads files and never writes; the page calls it on a background thread. Hidden games
/// are not left out here.
pub fn run(search: &Search, roots: &Roots, folders: &Folders) -> Outcome {
    let found = match search {
        Search::Remembered => {
            let steam = scan_store(Store::Steam, &store_dirs(roots, folders, Store::Steam, folders.on(Store::Steam)));
            let epic = scan_store(Store::Epic, &store_dirs(roots, folders, Store::Epic, folders.on(Store::Epic)));
            combine(steam, epic)
        }
        Search::Store(store) => scan_store(*store, &store_dirs(roots, folders, *store, true)),
        Search::Folder(store, dir) => scan_store(*store, std::slice::from_ref(dir)),
    };
    Outcome { search: search.clone(), games: found.games, folders: found.folders }
}

// ---------------------------------------------------------------------------------------------------------------------
// Messages

impl Outcome {
    /// The store a search was for; `None` for a quiet search or for Custom.
    fn store(&self) -> Option<Store> {
        match self.search {
            Search::Remembered => None,
            Search::Store(store) | Search::Folder(store, _) => (store != Store::Custom).then_some(store),
        }
    }

    /// The line shown under the Add games buttons; `None` for quiet searches.
    pub fn note(&self) -> Option<String> {
        let store = self.store()?;
        let name = store.key();
        let (n, m) = (self.games.len(), self.folders);
        Some(if n > 0 {
            format!("Found {n} {name} game{} in {m} folder{}.", plural(n), plural(m))
        } else if matches!(self.search, Search::Folder(..)) {
            let hint = if store == Store::Steam { STEAM_HINT } else { EPIC_HINT };
            format!("No {name} games found in that folder. Try {hint}.")
        } else {
            format!("No {name} games found on this PC. If they are in another folder, use \"Add another {name} folder\u{2026}\".")
        })
    }

    /// The toast shown when games were found; `None` for quiet searches and for no games.
    pub fn toast(&self) -> Option<String> {
        let store = self.store()?;
        let n = self.games.len();
        (n > 0).then(|| format!("Found {n} {} game{}", store.key(), plural(n)))
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The registry

#[cfg(windows)]
mod win {
    use std::path::PathBuf;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};

    /// Steam's install folder as the registry gives it: the user's SteamPath first, then the machine-wide InstallPath.
    pub fn steam_paths() -> Vec<PathBuf> {
        [
            (HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
        ]
        .into_iter()
        .filter_map(|(root, key, value)| string(root, key, value))
        .map(|text| PathBuf::from(text.replace('/', "\\")))
        .collect()
    }

    /// A REG_SZ value, or `None` if it is missing, empty or not a string.
    fn string(root: HKEY, key: &str, value: &str) -> Option<String> {
        let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
        let value: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let mut size: u32 = 0;
        // SAFETY: both strings are NUL-terminated and live until the call returns; a null data pointer asks only for the
        // size, which is written to `size`.
        let status = unsafe { RegGetValueW(root, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut size) };
        if status != ERROR_SUCCESS || size < 2 {
            return None;
        }
        let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
        let mut bytes = u32::try_from(buffer.len() * 2).ok()?;
        // SAFETY: both strings are NUL-terminated and live until the call returns; `buffer` holds `bytes` writable bytes and
        // Windows writes at most that many, updating `bytes`.
        let status =
            unsafe { RegGetValueW(root, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, null_mut(), buffer.as_mut_ptr().cast(), &mut bytes) };
        if status != ERROR_SUCCESS {
            return None;
        }
        let len = (bytes as usize / 2).min(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..len]);
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

#[cfg(not(windows))]
mod win {
    use std::path::PathBuf;

    /// There is no registry elsewhere, so nothing is found.
    pub fn steam_paths() -> Vec<PathBuf> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary folder that is removed when it goes out of scope.
    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("zu-scan-unit-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create sandbox");
            Self(dir)
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A realistic, tab-indented Steam manifest. The nested "name" must not win.
    fn acf(id: &str, name: &str) -> String {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"universe\"\t\t\"1\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{name}\"\n\t\"LastUpdated\"\t\t\"1700000000\"\n\t\"SizeOnDisk\"\t\t\"1000\"\n\t\"UserConfig\"\n\t{{\n\t\t\"name\"\t\t\"Other\"\n\t}}\n}}\n"
        )
    }

    /// Writes `text` to `path`, creating its folders first.
    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
        fs::write(path, text).expect("write file");
    }

    /// A minimal Epic `.item` manifest with this display name and catalog id (the app name is `App<id>`).
    fn item(name: &str, id: &str) -> String {
        format!("{{\"DisplayName\":\"{name}\",\"CatalogItemId\":\"{id}\",\"AppName\":\"App{id}\"}}")
    }

    #[test]
    fn acf_takes_the_first_value_of_each_key() {
        let text = format!("\u{feff}{}", acf("620", "Portal 2").replace("\"appid\"", "\"AppID\""));
        let game = parse_acf(&text).expect("game");
        assert_eq!(
            game,
            Game {
                store: Store::Steam,
                id: "s620".into(),
                app: "620".into(),
                name: "Portal 2".into(),
                dir: "Portal 2".into(),
                size: 1000,
                upd: 1_700_000_000,
                ..Game::default()
            }
        );
        let messy = acf("620", "Portal 2").replace("\"620\"", "\"6a2b0\"");
        assert_eq!(parse_acf(&messy).expect("game").app, "620");
        assert_eq!(parse_acf(&acf("620", "Portal 2").replacen("\"name\"", "\"title\"", 1)).map(|g| g.name), Some("Other".to_owned()));
        assert!(parse_acf(&acf("620", "Portal 2").replace("\"name\"", "\"title\"")).is_none());
        assert!(parse_acf("\"AppState\"\n{\n\t\"appid\"\t\t\"620\"\n}\n").is_none());
        assert!(parse_acf(&acf("abc", "Portal 2")).is_none());
        let junk = acf("620", "Portal 2").replace("\"1000\"", "\"junk\"");
        assert_eq!(parse_acf(&junk).expect("game").size, 0);
    }

    #[test]
    fn encoding_matches_javascript() {
        let parts = ["ns x", "it/em", "A:B é!~*()'"];
        let encoded: Vec<String> = parts.into_iter().map(encode_uri_component).collect();
        assert_eq!(encoded.join("%3A"), "ns%20x%3Ait%2Fem%3AA%3AB%20%C3%A9!~*()'");
        let url = "com.epicgames.launcher://apps/91b9a3ac7cda40718addd961fddfadca%3A947174e4cc824f7aafaece1f54c033b9%3ASwift?action=launch&silent=true";
        assert_eq!(epic_launch_url("91b9a3ac7cda40718addd961fddfadca", "947174e4cc824f7aafaece1f54c033b9", "Swift"), url);
        assert_eq!(epic_launch_url("", "x", "Swift"), "com.epicgames.launcher://apps/Swift?action=launch&silent=true");
        assert_eq!(epic_launch_url("ns", "item", ""), "");
    }

    #[test]
    fn epic_items() {
        let full = "\u{feff}{\"DisplayName\":\"Swift\",\"CatalogItemId\":\"947174e4cc824f7aafaece1f54c033b9\",\"AppName\":\"Swift\",\
                    \"CatalogNamespace\":\"91b9a3ac7cda40718addd961fddfadca\",\"InstallLocation\":\"D:\\\\Games\\\\Swift\",\
                    \"InstallSize\":123456,\"AppVersionString\":\"1.0\"}";
        let game = parse_epic_item(full).expect("game");
        assert_eq!(game.store, Store::Epic);
        assert_eq!(game.id, "e947174e4cc824f7aafaece1f54c033b9");
        assert_eq!(game.name, "Swift");
        assert_eq!(game.dir, r"D:\Games\Swift");
        assert_eq!(game.size, 123_456);
        assert_eq!(game.ver, "1.0");
        assert_eq!(game.app, "");
        assert_eq!(game.upd, 0);
        assert_eq!(
            game.launch,
            "com.epicgames.launcher://apps/91b9a3ac7cda40718addd961fddfadca%3A947174e4cc824f7aafaece1f54c033b9%3ASwift?action=launch&silent=true"
        );
        assert_eq!(parse_epic_item(r#"{"DisplayName":"A","InstallSize":"42"}"#).expect("game").size, 42);
        assert_eq!(parse_epic_item(r#"{"DisplayName":"A","AppName":"Ap"}"#).expect("game").id, "eAp");
        assert_eq!(parse_epic_item(r#"{"DisplayName":"A Name"}"#).expect("game").id, "eA Name");
        assert!(parse_epic_item(r#"{"AppName":"Ap"}"#).is_none());
        assert!(parse_epic_item(r#"{"DisplayName":5}"#).is_none());
        assert!(parse_epic_item("[1]").is_none());
        assert!(parse_epic_item("not json").is_none());
    }

    #[test]
    fn library_folders_unescapes() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t}\n\t\"1\"\n\t{\n\t\t\"PATH\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n";
        assert_eq!(library_folders(vdf), vec![PathBuf::from(r"C:\Program Files (x86)\Steam"), PathBuf::from(r"D:\SteamLibrary")]);
    }

    #[test]
    fn steam_scan_follows_libraries_once() {
        let sandbox = Sandbox::new("steam");
        let root = sandbox.0.join("Steam");
        let lib = sandbox.0.join("Lib2");
        let apps = root.join("steamapps");
        put(&apps.join("appmanifest_10.acf"), &acf("10", "Ten"));
        put(&apps.join("appmanifest_x.acf"), &acf("30", "Not a manifest"));
        put(&apps.join("notes.txt"), "hello");
        let root_text = format!("{}/", root.to_string_lossy().to_uppercase().replace('\\', "/"));
        let lib_text = lib.to_string_lossy().replace('\\', "\\\\");
        let vdf = format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{root_text}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{lib_text}\"\n\t}}\n}}\n"
        );
        put(&apps.join("libraryfolders.vdf"), &vdf);
        let lib_apps = lib.join("steamapps");
        put(&lib_apps.join("appmanifest_20.acf"), &acf("20", "Twenty"));
        put(&lib_apps.join("appmanifest_11.acf"), &acf("10", "Duplicate"));
        let mut big = acf("99", "Big");
        big.push_str(&" ".repeat(2_000_001 - big.len()));
        put(&lib_apps.join("appmanifest_99.acf"), &big);

        let found = scan_steam(&[root.clone(), root.join("steamapps")]);
        let ids: Vec<&str> = found.games.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(ids, ["s10", "s20"]);
        assert_eq!(found.games[0].name, "Ten");
        assert_eq!(found.folders, 2);
    }

    #[test]
    fn epic_scan_reads_every_layout() {
        let sandbox = Sandbox::new("epic");
        let dir = sandbox.0.join("E");
        put(&dir.join("a.item"), &item("Alpha", "1"));
        put(&dir.join("Data").join("Manifests").join("b.item"), &item("Beta", "2"));
        put(&dir.join("Manifests").join("C.ITEM"), &item("Gamma", "3"));
        put(&dir.join("Manifests").join("bad.item"), "{");
        put(&dir.join("Manifests").join("x.txt"), &item("Delta", "4"));
        let found = scan_epic(std::slice::from_ref(&dir));
        let names: Vec<&str> = found.games.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "Beta", "Gamma"]);
        assert_eq!(found.folders, 1);
        assert_eq!(scan_epic(&[dir.clone(), dir]).folders, 1);
    }

    #[test]
    fn run_and_messages() {
        let sandbox = Sandbox::new("run");
        let root = sandbox.0.join("Steam");
        put(&root.join("steamapps").join("appmanifest_10.acf"), &acf("10", "Ten"));
        let epic = sandbox.0.join("Epic");
        put(&epic.join("a.item"), &item("Alpha", "1"));
        let empty = sandbox.0.join("Empty");
        fs::create_dir_all(&empty).expect("create folder");
        let roots = Roots { steam: vec![root.clone()], epic: vec![epic] };

        let quiet = run(&Search::Remembered, &roots, &Folders::default());
        assert!(quiet.games.is_empty());
        assert_eq!(quiet.folders, 0);

        let steam = run(&Search::Store(Store::Steam), &roots, &Folders::default());
        assert_eq!(steam.games.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["s10"]);
        assert_eq!(steam.note().as_deref(), Some("Found 1 Steam game in 1 folder."));
        assert_eq!(steam.toast().as_deref(), Some("Found 1 Steam game"));

        let folder = run(&Search::Folder(Store::Steam, empty.clone()), &roots, &Folders::default());
        assert!(folder.games.is_empty());
        assert_eq!(folder.note().as_deref(), Some(r"No Steam games found in that folder. Try C:\Program Files (x86)\Steam\steamapps."));
        assert_eq!(folder.toast(), None);
        let epic_folder = run(&Search::Folder(Store::Epic, empty), &roots, &Folders::default());
        assert_eq!(
            epic_folder.note().as_deref(),
            Some(r"No Epic games found in that folder. Try C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests.")
        );

        let on = Folders { steam: true, ..Folders::default() };
        let remembered = run(&Search::Remembered, &roots, &on);
        assert_eq!(remembered.games.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["s10"]);
        assert_eq!((remembered.note(), remembered.toast()), (None, None));

        let both = Folders { steam: true, epic: true, ..Folders::default() };
        assert_eq!(run(&Search::Remembered, &roots, &both).games.len(), 2);

        for search in [Search::Store(Store::Custom), Search::Folder(Store::Custom, root.clone())] {
            let outcome = run(&search, &roots, &both);
            assert!(outcome.games.is_empty());
            assert_eq!(outcome.folders, 0);
            assert_eq!((outcome.note(), outcome.toast()), (None, None));
        }

        let games = vec![
            Game { id: "s1".into(), name: "One".into(), ..Game::default() },
            Game { id: "s2".into(), name: "Two".into(), ..Game::default() },
        ];
        let two = Outcome { search: Search::Store(Store::Steam), games, folders: 2 };
        assert_eq!(two.note().as_deref(), Some("Found 2 Steam games in 2 folders."));
        assert_eq!(two.toast().as_deref(), Some("Found 2 Steam games"));

        let none = Outcome { search: Search::Store(Store::Epic), games: Vec::new(), folders: 0 };
        assert_eq!(
            none.note().as_deref(),
            Some("No Epic games found on this PC. If they are in another folder, use \"Add another Epic folder\u{2026}\".")
        );
        assert_eq!(none.toast(), None);
    }

    #[test]
    fn roots() {
        let dir = Path::new("some").join("folder");
        let fake = Roots::fake(&dir);
        assert_eq!(fake.steam, vec![dir.clone()]);
        assert_eq!(fake.epic, vec![dir]);
        let pc = Roots::this_pc();
        assert_eq!(pc.steam.len(), 1);
        assert_eq!(pc.epic.len(), 1);
        assert!(pc.epic[0].ends_with("Manifests"));
    }
}
