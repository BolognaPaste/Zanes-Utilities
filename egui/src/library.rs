//! The game library: the games installed on this PC, with favorites and collections, kept in `library.json`.
//!
//! Ported from the Electron app's app.js (lines 105-400). `library.json` has the same shape as the array that app keeps
//! under `gca-library`. The native app also keeps `library-folders.json`: which stores to search again, the folders the
//! user added, and the games the user removed. Both files go through data protection.
//!
//! - [`scan`]: reading Steam and Epic manifests and searching folders.
//! - [`art`]: cover pictures.
//! - [`launch`]: starting games.

pub mod art;
pub mod launch;
pub mod scan;

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::protect::Protection;

/// The library file in the data folder.
pub const FILE: &str = "library.json";
/// The native app's list of stores and folders to search again, and of removed games.
pub const FOLDERS_FILE: &str = "library-folders.json";

/// Where a game comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Store {
    /// A game installed through Steam.
    #[default]
    Steam,
    /// A game installed through the Epic Games launcher.
    Epic,
    /// A game the user added from an .exe file.
    Custom,
}

impl Store {
    /// The name the filter list and Properties show.
    pub fn title(self) -> &'static str {
        match self {
            Self::Steam => "Steam",
            Self::Epic => "Epic Games",
            Self::Custom => "Added manually",
        }
    }

    /// The short name used in messages and on tiles.
    pub fn key(self) -> &'static str {
        match self {
            Self::Steam => "Steam",
            Self::Epic => "Epic",
            Self::Custom => "Custom",
        }
    }
}

/// One game in the library.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Game {
    /// Where the game comes from.
    pub store: Store,
    /// "s" + Steam app id, "e" + Epic catalog item id (or app name, or display name), or "x:" + the lower-cased .exe path.
    pub id: String,
    /// The Steam app id.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app: String,
    /// The name shown on the tile.
    pub name: String,
    /// The install folder (Steam: the folder name only).
    pub dir: String,
    /// Bytes on disk.
    #[serde(deserialize_with = "lenient_u64")]
    pub size: u64,
    /// When it was last updated, in seconds since 1970.
    #[serde(skip_serializing_if = "is_zero", deserialize_with = "lenient_i64")]
    pub upd: i64,
    /// The installed version.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ver: String,
    /// The Epic launcher link that starts the game.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub launch: String,
    /// The file name of the main .exe.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub exe: String,
    /// The full .exe path (games added by hand).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// True when the user marked it as a favorite.
    #[serde(skip_serializing_if = "is_false")]
    pub fav: bool,
    /// The names of the collections it is in.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cols: Vec<String>,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A JSON number or numeric string as a whole number of at least 0; anything else is 0 (like JavaScript's `+x || 0`).
fn whole(number: Option<f64>) -> f64 {
    number.filter(|n| n.is_finite()).map_or(0.0, |n| n.floor().max(0.0))
}

fn lenient_u64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::Number(n) => n.as_u64().unwrap_or_else(|| whole(n.as_f64()) as u64),
        Value::String(text) => whole(text.trim().parse().ok()) as u64,
        _ => 0,
    })
}

fn lenient_i64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::Number(n) => n.as_i64().map(|v| v.max(0)).unwrap_or_else(|| whole(n.as_f64()) as i64),
        Value::String(text) => whole(text.trim().parse().ok()) as i64,
        _ => 0,
    })
}

/// What a search for games looks through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Search {
    /// The stores that are switched on and the folders the user added, searched again quietly.
    Remembered,
    /// This PC's folders for one store, plus the folders added for it.
    Store(Store),
    /// One folder the user chose.
    Folder(Store, PathBuf),
}

/// The stores to search again, the folders the user added, and the games the user removed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Folders {
    /// Search this PC's Steam folders again.
    pub steam: bool,
    /// Search this PC's Epic folders again.
    pub epic: bool,
    /// Folders the user added for Steam.
    pub steam_dirs: Vec<String>,
    /// Folders the user added for Epic.
    pub epic_dirs: Vec<String>,
    /// Ids of Steam and Epic games the user removed; quiet searches leave them out.
    pub hidden: Vec<String>,
}

/// A folder path for comparing: lower-case, `\` only, no trailing separator.
fn folder_key(path: &str) -> String {
    path.to_lowercase().replace('/', "\\").trim_end_matches('\\').to_owned()
}

impl Folders {
    /// True when this PC's folders for the store are searched again.
    pub fn on(&self, store: Store) -> bool {
        match store {
            Store::Steam => self.steam,
            Store::Epic => self.epic,
            Store::Custom => false,
        }
    }

    /// The folders the user added for the store.
    pub fn dirs(&self, store: Store) -> &[String] {
        match store {
            Store::Steam => &self.steam_dirs,
            Store::Epic => &self.epic_dirs,
            Store::Custom => &[],
        }
    }

    /// True when anything is set to be searched again.
    pub fn any(&self) -> bool {
        self.steam || self.epic || !self.steam_dirs.is_empty() || !self.epic_dirs.is_empty()
    }

    /// Notes what a search that found `found` games shows about where games live. True if anything changed.
    pub fn remember(&mut self, search: &Search, found: usize) -> bool {
        if found == 0 {
            return false;
        }
        match search {
            Search::Remembered | Search::Store(Store::Custom) => false,
            Search::Store(Store::Steam) => {
                let changed = !self.steam;
                self.steam = true;
                changed
            }
            Search::Store(Store::Epic) => {
                let changed = !self.epic;
                self.epic = true;
                changed
            }
            Search::Folder(store, dir) => {
                let list = match store {
                    Store::Steam => &mut self.steam_dirs,
                    Store::Epic => &mut self.epic_dirs,
                    Store::Custom => return false,
                };
                let text = dir.to_string_lossy().into_owned();
                if text.trim().is_empty() {
                    return false;
                }
                let key = folder_key(&text);
                if list.iter().any(|entry| folder_key(entry) == key) {
                    return false;
                }
                list.push(text);
                true
            }
        }
    }

    /// Stops searching again: clears the store switches and the added folders. Removed games stay removed.
    pub fn forget(&mut self) {
        self.steam = false;
        self.epic = false;
        self.steam_dirs.clear();
        self.epic_dirs.clear();
    }

    /// Marks a Steam or Epic game as removed. True if it was not marked yet.
    pub fn hide(&mut self, game: &Game) -> bool {
        if matches!(game.store, Store::Steam | Store::Epic) && !self.hidden.contains(&game.id) {
            self.hidden.push(game.id.clone());
            return true;
        }
        false
    }
}

/// Adds the games a search found, as the Electron app's mergeGames does: nothing is removed, a game found again is
/// updated in place but keeps its favorite mark and collections, and new games go at the end. True if anything changed.
pub fn merge(games: &mut Vec<Game>, found: Vec<Game>) -> bool {
    let mut index: HashMap<String, usize> = HashMap::new();
    for (i, game) in games.iter().enumerate() {
        index.entry(game.id.clone()).or_insert(i);
    }
    let mut seen = HashSet::new();
    let mut changed = false;
    for mut game in found {
        if !seen.insert(game.id.clone()) {
            continue;
        }
        match index.get(&game.id) {
            Some(&i) => {
                game.fav = games[i].fav;
                game.cols = games[i].cols.clone();
                if games[i] != game {
                    games[i] = game;
                    changed = true;
                }
            }
            None => {
                index.insert(game.id.clone(), games.len());
                games.push(game);
                changed = true;
            }
        }
    }
    changed
}

/// The library and its two files.
#[derive(Debug)]
pub struct Library {
    dir: PathBuf,
    protection: Protection,
    /// The games, in the order they are saved.
    pub games: Vec<Game>,
    /// Which stores and folders to search again, and which games were removed.
    pub folders: Folders,
    /// True when the last save failed.
    pub save_failed: bool,
}

/// Reads `library.json`. Anything unreadable gives no games, and a bad entry is dropped without losing the others.
fn read_games(protection: &Protection, path: &Path) -> Vec<Game> {
    let Ok(bytes) = protection.read(path) else { return Vec::new() };
    let Ok(values) = serde_json::from_slice::<Vec<Value>>(&bytes) else { return Vec::new() };
    let mut seen = HashSet::new();
    let mut games = Vec::new();
    for value in values {
        let Ok(game) = serde_json::from_value::<Game>(value) else { continue };
        if game.id.trim().is_empty() || game.name.trim().is_empty() {
            continue;
        }
        if !seen.insert(game.id.clone()) {
            continue;
        }
        games.push(game);
    }
    games
}

impl Library {
    /// Opens the library in a data folder, without data protection.
    pub fn load(dir: impl Into<PathBuf>) -> Self {
        Self::load_with(dir, Protection::none())
    }

    /// Opens the library in a data folder. Missing or unreadable files give an empty library. Nothing is written.
    pub fn load_with(dir: impl Into<PathBuf>, protection: Protection) -> Self {
        let dir = dir.into();
        let games = read_games(&protection, &dir.join(FILE));
        let folders = protection
            .read(&dir.join(FOLDERS_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Folders>(&bytes).ok())
            .unwrap_or_default();
        Self { dir, protection, games, folders, save_failed: false }
    }

    /// The data folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Saves the games.
    pub fn save(&mut self) {
        let written = serde_json::to_vec(&self.games)
            .map_err(std::io::Error::from)
            .and_then(|json| self.protection.write(&self.dir.join(FILE), &json));
        self.save_failed = written.is_err();
    }

    /// Saves the stores, folders and removed games.
    pub fn save_folders(&mut self) {
        let written = serde_json::to_vec(&self.folders)
            .map_err(std::io::Error::from)
            .and_then(|json| self.protection.write(&self.dir.join(FOLDERS_FILE), &json));
        self.save_failed = written.is_err();
    }

    /// The first game with this id.
    pub fn get(&self, id: &str) -> Option<&Game> {
        self.games.iter().find(|game| game.id == id)
    }

    fn game_mut(&mut self, id: &str) -> Option<&mut Game> {
        self.games.iter_mut().find(|game| game.id == id)
    }

    /// Marks or unmarks a game as a favorite.
    pub fn set_favorite(&mut self, id: &str, on: bool) {
        let Some(game) = self.game_mut(id) else { return };
        if game.fav != on {
            game.fav = on;
            self.save();
        }
    }

    /// Puts a game into a collection. An empty name or a collection it is already in does nothing.
    pub fn add_to_collection(&mut self, id: &str, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let Some(game) = self.game_mut(id) else { return };
        if game.cols.iter().any(|col| col == name) {
            return;
        }
        game.cols.push(name.to_owned());
        self.save();
    }

    /// Takes a game out of a collection.
    pub fn remove_from_collection(&mut self, id: &str, name: &str) {
        let Some(game) = self.game_mut(id) else { return };
        if game.cols.iter().any(|col| col == name) {
            game.cols.retain(|col| col != name);
            self.save();
        }
    }

    /// Points a game that was added by hand at another .exe. The id stays. False for any other game.
    pub fn set_executable(&mut self, id: &str, exe: &Path) -> bool {
        let Some(game) = self.game_mut(id) else { return false };
        if game.store != Store::Custom {
            return false;
        }
        game.path = exe.to_string_lossy().into_owned();
        game.exe = exe.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        game.dir = exe.parent().map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_default();
        self.save();
        true
    }

    /// Removes a game from the library. A Steam or Epic game stays out when the library searches again.
    pub fn remove(&mut self, id: &str) {
        let Some(position) = self.games.iter().position(|game| game.id == id) else { return };
        let removed = self.games.remove(position);
        self.save();
        if self.folders.hide(&removed) {
            self.save_folders();
        }
    }

    /// Removes every game. Steam and Epic games stay out when the library searches again.
    pub fn clear(&mut self) {
        let games = std::mem::take(&mut self.games);
        for game in &games {
            self.folders.hide(game);
        }
        self.save();
        self.save_folders();
    }

    /// Stops searching the remembered stores and folders.
    pub fn forget_folders(&mut self) {
        let before = self.folders.clone();
        self.folders.forget();
        if self.folders != before {
            self.save_folders();
        }
    }

    /// Takes in what a search found: merges the games and remembers where they were found.
    pub fn take_found(&mut self, search: &Search, mut games: Vec<Game>) {
        if *search == Search::Remembered {
            games.retain(|game| !self.folders.hidden.contains(&game.id));
        } else {
            let found: HashSet<String> = games.iter().map(|game| game.id.clone()).collect();
            let before = self.folders.hidden.len();
            self.folders.hidden.retain(|id| !found.contains(id));
            let mut changed = self.folders.hidden.len() != before;
            changed |= self.folders.remember(search, games.len());
            if changed {
                self.save_folders();
            }
        }
        if merge(&mut self.games, games) {
            self.save();
        }
    }

    /// The favorites, sorted by name.
    pub fn favorites(&self) -> Vec<&Game> {
        let mut games: Vec<&Game> = self.games.iter().filter(|game| game.fav).collect();
        games.sort_by(|a, b| name_order(&a.name, &b.name));
        games
    }
}

/// Which games the grid shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    /// Every game.
    #[default]
    All,
    /// The games marked as favorites.
    Favorites,
    /// The games from one store.
    Store(Store),
    /// The games in one collection.
    Collection(String),
}

impl Filter {
    /// The name the filter list shows.
    pub fn title(&self) -> String {
        match self {
            Self::All => "All Games".to_owned(),
            Self::Favorites => "Favorites".to_owned(),
            Self::Store(store) => store.title().to_owned(),
            Self::Collection(name) => name.clone(),
        }
    }
}

/// How the grid is ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// By name, A to Z.
    #[default]
    Name,
    /// Most recently updated first.
    Updated,
    /// Largest first.
    Size,
}

impl Sort {
    /// Every way to sort, in the order the list shows them.
    pub const ALL: [Sort; 3] = [Sort::Name, Sort::Updated, Sort::Size];

    /// The name the sort list shows.
    pub fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Updated => "Recently updated",
            Self::Size => "Size on disk",
        }
    }
}

/// Every collection name of every game, once each.
pub fn collections(games: &[Game]) -> Vec<String> {
    games.iter().flat_map(|game| game.cols.iter().cloned()).collect::<BTreeSet<String>>().into_iter().collect()
}

/// The filters to offer: All and Favorites, each store that has games, and each collection.
pub fn filters(games: &[Game]) -> Vec<Filter> {
    let mut list = vec![Filter::All, Filter::Favorites];
    for store in [Store::Steam, Store::Epic, Store::Custom] {
        if games.iter().any(|game| game.store == store) {
            list.push(Filter::Store(store));
        }
    }
    list.extend(collections(games).into_iter().map(Filter::Collection));
    list
}

/// The games to show: those that match the filter and the search text, in the chosen order.
pub fn visible<'a>(games: &'a [Game], filter: &Filter, sort: Sort, query: &str) -> Vec<&'a Game> {
    let query = query.trim().to_lowercase();
    let mut list: Vec<&Game> = games
        .iter()
        .filter(|game| game.name.to_lowercase().contains(&query))
        .filter(|game| match filter {
            Filter::All => true,
            Filter::Favorites => game.fav,
            Filter::Store(store) => game.store == *store,
            Filter::Collection(name) => game.cols.contains(name),
        })
        .collect();
    list.sort_by(|a, b| match sort {
        Sort::Name => name_order(&a.name, &b.name),
        Sort::Updated => b.upd.cmp(&a.upd).then_with(|| name_order(&a.name, &b.name)),
        Sort::Size => b.size.cmp(&a.size).then_with(|| name_order(&a.name, &b.name)),
    });
    list
}

fn sort_key(name: &str) -> String {
    name.to_lowercase().nfd().filter(|c| !is_combining_mark(*c)).collect()
}

/// Orders names roughly as JavaScript's localeCompare does: case and accents are ignored first.
pub fn name_order(a: &str, b: &str) -> Ordering {
    sort_key(a).cmp(&sort_key(b)).then_with(|| a.cmp(b))
}

static TRAILING_VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[ .\-]v?[0-9]+(?:\.[0-9]+)+$").expect("pattern"));
static UNDERSCORES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_+").expect("pattern"));

/// Makes a file name read like a title: underscores and dots become spaces and a trailing version number goes.
pub fn tidy(name: &str) -> String {
    let spaced = UNDERSCORES.replace_all(name, " ");
    let mut text = TRAILING_VERSION.replace(&spaced, "").into_owned();
    if !text.chars().any(char::is_whitespace) && text.contains('.') {
        text = text.replace('.', " ");
    }
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.is_empty() { name.to_owned() } else { joined }
}

/// The name a game added by hand gets from its .exe file.
pub fn default_name(path: &Path) -> String {
    let file = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = match file.len().checked_sub(4).and_then(|i| file.get(i..).map(|ext| (i, ext))) {
        Some((i, ext)) if ext.eq_ignore_ascii_case(".exe") => &file[..i],
        _ => &file[..],
    };
    tidy(stem)
}

/// A game added by hand from an .exe file. An empty name takes the name from the file.
pub fn exe_game(path: &Path, name: &str, upd: i64) -> Game {
    Game {
        store: Store::Custom,
        id: format!("x:{}", path.to_string_lossy().to_lowercase()),
        name: if name.trim().is_empty() { default_name(path) } else { name.trim().to_owned() },
        dir: path.parent().map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_default(),
        size: 0,
        upd,
        exe: path.file_name().map(|file| file.to_string_lossy().into_owned()).unwrap_or_default(),
        path: path.to_string_lossy().into_owned(),
        ..Default::default()
    }
}

/// A size for people to read: "12.0 GB" or "800 MB". Empty when the size is not known.
pub fn size_text(bytes: u64) -> String {
    const GIB: f64 = 1_073_741_824.0;
    const MIB: f64 = 1_048_576.0;
    if bytes == 0 {
        return String::new();
    }
    let b = bytes as f64;
    if b >= GIB { format!("{:.1} GB", (b / GIB * 10.0).round() / 10.0) } else { format!("{} MB", (b / MIB).round() as u64) }
}

/// A number from 0 to 359 made from the name, used to pick a colour for a game without a picture.
pub fn hue(name: &str) -> u16 {
    name.chars().fold(7u32, |n, c| {
        let cp = c as u32;
        let code = if cp > 0xFFFF { ((cp - 0x10000) >> 10) + 0xD800 } else { cp };
        (n * 31 + code) % 360
    }) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(store: Store, id: &str, name: &str) -> Game {
        Game { store, id: id.to_owned(), name: name.to_owned(), ..Default::default() }
    }

    #[test]
    fn hue_matches_javascript() {
        assert_eq!(hue(""), 7);
        assert_eq!(hue("A"), 282);
        assert_eq!(hue("Portal 2"), 325);
        assert_eq!(hue("Half-Life"), 215);
        assert_eq!(hue("\u{1F600} Smile"), 222);
        assert_eq!(hue("Café"), 56);
    }

    #[test]
    fn tidy_matches_javascript() {
        let pairs = [
            ("My_Cool_Game", "My Cool Game"),
            ("Game v1.2.3", "Game"),
            ("Game-1.0", "Game"),
            ("super.mario.bros", "super mario bros"),
            ("Game.v2.0", "Game"),
            ("Doom 2", "Doom 2"),
            ("__", "__"),
            ("game_v1.2", "game"),
            ("Space  Game ", "Space Game"),
            ("v1.2", "v1 2"),
            ("GAME V1.2", "GAME"),
            ("a-1.2-3.4", "a-1 2"),
        ];
        for (input, expected) in pairs {
            assert_eq!(tidy(input), expected, "input {input:?}");
        }
        assert_eq!(default_name(Path::new(r"C:\Games\My_Game_v1.2.EXE")), "My Game");
    }

    #[test]
    fn size_text_matches_javascript() {
        let pairs = [
            (0u64, ""),
            (1, "0 MB"),
            (524_288, "1 MB"),
            (1_572_864, "2 MB"),
            (1_073_741_823, "1024 MB"),
            (1_073_741_824, "1.0 GB"),
            (1_610_612_736, "1.5 GB"),
            (24_707_523_317, "23.0 GB"),
            (1_288_490_188, "1.2 GB"),
            (1_342_177_280, "1.3 GB"),
        ];
        for (bytes, expected) in pairs {
            assert_eq!(size_text(bytes), expected, "bytes {bytes}");
        }
    }

    #[test]
    fn game_json_has_the_electron_shape() {
        let portal = Game {
            store: Store::Steam,
            id: "s620".into(),
            app: "620".into(),
            name: "Portal 2".into(),
            dir: "Portal 2".into(),
            size: 12_884_901_888,
            upd: 1_700_000_000,
            fav: true,
            cols: vec!["Puzzle".into()],
            ..Default::default()
        };
        let text = serde_json::to_string(&portal).unwrap();
        assert_eq!(
            text,
            r#"{"store":"Steam","id":"s620","app":"620","name":"Portal 2","dir":"Portal 2","size":12884901888,"upd":1700000000,"fav":true,"cols":["Puzzle"]}"#
        );
        assert_eq!(serde_json::from_str::<Game>(&text).unwrap(), portal);
        let epic = game(Store::Epic, "eX", "X");
        assert_eq!(serde_json::to_string(&epic).unwrap(), r#"{"store":"Epic","id":"eX","name":"X","dir":"","size":0}"#);
    }

    #[test]
    fn numbers_are_read_leniently() {
        let read = |size: Value, upd: Value| {
            serde_json::from_value::<Game>(serde_json::json!({"store": "Steam", "id": "s1", "name": "A", "size": size, "upd": upd}))
                .unwrap()
        };
        let parsed = read(serde_json::json!("123"), serde_json::json!(1.9));
        assert_eq!((parsed.size, parsed.upd), (123, 1));
        assert_eq!(read(serde_json::json!(-5), serde_json::json!(-5)).size, 0);
        assert_eq!(read(serde_json::json!(-5), serde_json::json!(-5)).upd, 0);
        assert_eq!(read(serde_json::json!("abc"), serde_json::json!(null)).size, 0);
        assert_eq!(read(serde_json::json!(true), serde_json::json!(" 7 ")).upd, 7);
        assert!(serde_json::from_value::<Game>(serde_json::json!({"store": "GOG", "id": "g1", "name": "A"})).is_err());
    }

    #[test]
    fn merge_keeps_favorites_and_collections() {
        let old_a = Game { fav: true, cols: vec!["X".into()], size: 1, ..game(Store::Steam, "s1", "A") };
        let b = game(Store::Steam, "s2", "B");
        let mut games = vec![old_a, b.clone()];
        let new_a = Game { size: 2, ..game(Store::Steam, "s1", "A") };
        let c = game(Store::Steam, "s3", "C");
        let again = Game { size: 3, ..game(Store::Steam, "s1", "A") };
        let found = vec![new_a, c.clone(), again];
        assert!(merge(&mut games, found.clone()));
        let expected_a = Game { fav: true, cols: vec!["X".into()], size: 2, ..game(Store::Steam, "s1", "A") };
        assert_eq!(games, vec![expected_a, b, c]);
        assert!(!merge(&mut games, found));
    }

    #[test]
    fn folders_remember_paths_loosely() {
        let mut folders = Folders::default();
        assert!(folders.remember(&Search::Folder(Store::Steam, PathBuf::from(r"D:\Games\")), 1));
        assert!(!folders.remember(&Search::Folder(Store::Steam, PathBuf::from("d:/games")), 3));
        assert_eq!(folders.steam_dirs, vec![r"D:\Games\".to_owned()]);
        assert!(!folders.remember(&Search::Store(Store::Epic), 0));
        assert!(!folders.epic);
        assert!(folders.remember(&Search::Store(Store::Epic), 2));
        assert!(folders.epic);
        assert!(!folders.remember(&Search::Remembered, 5));
        assert!(!folders.remember(&Search::Folder(Store::Custom, PathBuf::from(r"C:\x")), 1));
        assert!(folders.any());
        folders.hidden.push("s5".into());
        folders.forget();
        assert!(!folders.any());
        assert_eq!(folders.hidden, vec!["s5".to_owned()]);
    }

    #[test]
    fn names_sort_like_locale_compare() {
        let mut names = vec!["cafz", "Café", "Apple", "cafe", "Éclair"];
        names.sort_by(|a, b| name_order(a, b));
        assert_eq!(names, vec!["Apple", "Café", "cafe", "cafz", "Éclair"]);
    }

    #[test]
    fn visible_filters_sorts_and_searches() {
        let games = vec![
            Game { size: 5, upd: 1, fav: true, ..game(Store::Steam, "s1", "Portal 2") },
            Game { size: 9, upd: 3, cols: vec!["Horror".into()], ..game(Store::Epic, "e1", "alan wake") },
            Game { size: 5, upd: 3, ..game(Store::Custom, "x:z", "Zork") },
        ];
        let names = |filter: Filter, sort: Sort, query: &str| -> Vec<String> {
            visible(&games, &filter, sort, query).into_iter().map(|game| game.name.clone()).collect()
        };
        assert_eq!(names(Filter::All, Sort::Name, ""), ["alan wake", "Portal 2", "Zork"]);
        assert_eq!(names(Filter::All, Sort::Size, ""), ["alan wake", "Portal 2", "Zork"]);
        assert_eq!(names(Filter::All, Sort::Updated, ""), ["alan wake", "Zork", "Portal 2"]);
        assert_eq!(names(Filter::Favorites, Sort::Name, ""), ["Portal 2"]);
        assert_eq!(names(Filter::Collection("Horror".into()), Sort::Name, ""), ["alan wake"]);
        assert_eq!(names(Filter::Store(Store::Custom), Sort::Name, ""), ["Zork"]);
        assert_eq!(names(Filter::All, Sort::Name, "  PORT "), ["Portal 2"]);
        assert_eq!(
            filters(&games),
            vec![
                Filter::All,
                Filter::Favorites,
                Filter::Store(Store::Steam),
                Filter::Store(Store::Epic),
                Filter::Store(Store::Custom),
                Filter::Collection("Horror".into())
            ]
        );
    }
}
