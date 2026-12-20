//! The game library: Steam and Epic manifests, searching throwaway folders laid out like Steam and Epic, merging, filters,
//! names and sizes, the sealed library files and their JSON shape, which links and programs may be started, and cover
//! pictures. Nothing here uses the network or starts a program.
#![cfg(windows)]

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

use zanes_utilities::keystore::Keystore;
use zanes_utilities::library::art::{self, Kind, Loader, Source};
use zanes_utilities::library::launch::{self, Launch};
use zanes_utilities::library::scan::{self, Roots};
use zanes_utilities::library::{self, Filter, Folders, Game, Library, Search, Sort, Store};
use zanes_utilities::protect::{KNOWN, Protection, is_sealed};

const PW: &str = "correct horse";
const PORTAL_LAUNCH: &str =
    "com.epicgames.launcher://apps/91b9a3ac7cda40718addd961fddfadca%3A947174e4cc824f7aafaece1f54c033b9%3ASwift?action=launch&silent=true";

/// A throwaway folder under the temp folder, removed when the test ends.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("zu-library-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn path(&self, relative: &str) -> PathBuf {
        relative.split('/').filter(|part| !part.is_empty()).fold(self.0.clone(), |path, part| path.join(part))
    }

    fn file(&self, relative: &str, content: &[u8]) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Protection as the app starts it, with the keys kept plain (no Windows).
    fn plain(&self) -> Protection {
        Protection::start_with(Keystore::without_windows(&self.0))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn steam(app: &str, name: &str) -> Game {
    Game { store: Store::Steam, id: format!("s{app}"), app: app.into(), name: name.into(), dir: name.into(), ..Default::default() }
}

fn epic(item: &str, name: &str) -> Game {
    Game { store: Store::Epic, id: format!("e{item}"), name: name.into(), ..Default::default() }
}

fn sorted_ids(games: &[Game]) -> Vec<String> {
    let mut ids: Vec<String> = games.iter().map(|game| game.id.clone()).collect();
    ids.sort();
    ids
}

fn names(list: Vec<&Game>) -> Vec<String> {
    list.into_iter().map(|game| game.name.clone()).collect()
}

fn acf(appid: &str, name: &str) -> String {
    format!(
        "\"AppState\"\n{{\n\t\"appid\"\t\t\"{appid}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{name}\"\n\t\"SizeOnDisk\"\t\t\"1000\"\n\t\"LastUpdated\"\t\t\"1700000000\"\n}}\n"
    )
}

fn item(display: &str, catalog: &str, app: &str) -> String {
    serde_json::json!({
        "FormatVersion": 0,
        "DisplayName": display,
        "CatalogNamespace": "ns",
        "CatalogItemId": catalog,
        "AppName": app,
        "InstallLocation": "",
        "InstallSize": 0,
        "AppVersionString": "1.0"
    })
    .to_string()
}

fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let picture = image::RgbImage::from_pixel(width, height, image::Rgb([200, 40, 40]));
    let mut out = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
    out.into_inner()
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn old_exe() -> Game {
    library::exe_game(Path::new(r"C:\Games\a.exe"), "A", 0)
}

#[test]
fn acf_manifests_give_the_exact_game() {
    let text = concat!(
        "\u{feff}\"AppState\"\n{\n",
        "\t\"AppID\"\t\t\"620\"\n",
        "\t\"Universe\"\t\t\"1\"\n",
        "\t\"name\"\t\t\"Portal 2\"\n",
        "\t\"StateFlags\"\t\t\"4\"\n",
        "\t\"InstallDir\"\t\t\"Portal 2\"\n",
        "\t\"LastUpdated\"\t\t\"1700000000\"\n",
        "\t\"sizeondisk\"\t\t\"12884901888\"\n",
        "\t\"buildid\"\t\t\"123\"\n",
        "\t\"InstalledDepots\"\n\t{\n\t\t\"621\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"7\"\n\t\t\t\"size\"\t\t\"999\"\n\t\t}\n\t}\n",
        "\t\"UserConfig\"\n\t{\n\t\t\"name\"\t\t\"Not this one\"\n\t\t\"language\"\t\t\"english\"\n\t}\n",
        "}\n"
    );
    assert_eq!(
        scan::parse_acf(text),
        Some(Game {
            store: Store::Steam,
            id: "s620".into(),
            app: "620".into(),
            name: "Portal 2".into(),
            dir: "Portal 2".into(),
            size: 12884901888,
            upd: 1700000000,
            ..Default::default()
        })
    );
}

#[test]
fn acf_needs_an_app_id_and_a_name() {
    assert_eq!(scan::parse_acf("\"AppState\"\n{\n\t\"appid\"\t\t\"620\"\n\t\"installdir\"\t\t\"X\"\n}\n"), None);
    assert_eq!(scan::parse_acf("\"AppState\"\n{\n\t\"appid\"\t\t\"620\"\n\t\"name\"\t\t\"\"\n}\n"), None);
    assert_eq!(scan::parse_acf("\"AppState\"\n{\n\t\"name\"\t\t\"Portal 2\"\n}\n"), None);
    assert_eq!(scan::parse_acf("\"AppState\"\n{\n\t\"appid\"\t\t\"abc\"\n\t\"name\"\t\t\"Portal 2\"\n}\n"), None);

    let messy = scan::parse_acf("\"AppState\"\n{\n\t\"appid\"\t\t\"6a2b0\"\n\t\"name\"\t\t\"Portal 2\"\n}\n").unwrap();
    assert_eq!((messy.id.as_str(), messy.app.as_str()), ("s620", "620"));

    let junk = scan::parse_acf(
        "\"AppState\"\n{\n\t\"appid\"\t\t\"620\"\n\t\"name\"\t\t\"Portal 2\"\n\t\"SizeOnDisk\"\t\t\"lots\"\n\t\"LastUpdated\"\t\t\"soon\"\n}\n",
    )
    .unwrap();
    assert_eq!((junk.size, junk.upd), (0, 0));

    let no_dir = scan::parse_acf("\"AppState\"\n{\n  \"appid\"  \"620\"\n  \"name\"  \"Portal 2\"\n}\n").unwrap();
    assert_eq!(no_dir.dir, "");
}

#[test]
fn epic_items_give_the_exact_game_and_launch_link() {
    let value = serde_json::json!({
        "FormatVersion": 0,
        "bIsIncompleteInstall": false,
        "LaunchCommand": "",
        "LaunchExecutable": "Swift.exe",
        "ManifestLocation": "C:\\ProgramData\\Epic\\EpicGamesLauncher\\Data\\Manifests",
        "bIsApplication": true,
        "bIsExecutable": true,
        "AppCategories": ["public", "games", "applications"],
        "DisplayName": "Swift Racer",
        "InstallationGuid": "A1B2",
        "InstallLocation": "C:\\Games\\Swift",
        "InstallSize": 24707523317u64,
        "MandatoryAppFolderName": "Swift",
        "CatalogNamespace": "91b9a3ac7cda40718addd961fddfadca",
        "CatalogItemId": "947174e4cc824f7aafaece1f54c033b9",
        "AppName": "Swift",
        "AppVersionString": "2.47",
        "MainGameAppName": "Swift",
        "TechnicalType": "games,applications",
        "OwnershipToken": "false"
    });
    let text = format!("\u{feff}{}", serde_json::to_string_pretty(&value).unwrap());
    assert_eq!(
        scan::parse_epic_item(&text),
        Some(Game {
            store: Store::Epic,
            id: "e947174e4cc824f7aafaece1f54c033b9".into(),
            name: "Swift Racer".into(),
            dir: r"C:\Games\Swift".into(),
            size: 24707523317,
            ver: "2.47".into(),
            launch: PORTAL_LAUNCH.into(),
            ..Default::default()
        })
    );
}

#[test]
fn epic_ids_and_links_fall_back_like_the_electron_app() {
    let swift_link = "com.epicgames.launcher://apps/Swift?action=launch&silent=true";
    let game = scan::parse_epic_item(r#"{"DisplayName":"D","AppName":"Swift"}"#).unwrap();
    assert_eq!((game.id.as_str(), game.launch.as_str()), ("eSwift", swift_link));
    let game = scan::parse_epic_item(r#"{"DisplayName":"D","CatalogNamespace":"ns","AppName":"Swift"}"#).unwrap();
    assert_eq!((game.id.as_str(), game.launch.as_str()), ("eSwift", swift_link));
    assert_eq!(scan::parse_epic_item(r#"{"DisplayName":"D","CatalogItemId":"","AppName":"Swift"}"#).unwrap().id, "eSwift");

    let only_name = scan::parse_epic_item(r#"{"DisplayName":"Only Name"}"#).unwrap();
    assert_eq!(only_name.id, "eOnly Name");
    assert_eq!((only_name.launch.as_str(), only_name.dir.as_str(), only_name.ver.as_str()), ("", "", ""));
    assert_eq!(only_name.size, 0);

    assert_eq!(scan::parse_epic_item(r#"{"DisplayName":"D","CatalogItemId":5,"AppName":"A"}"#).unwrap().id, "eA");
    assert_eq!(scan::parse_epic_item(r#"{"DisplayName":"D","InstallSize":"123"}"#).unwrap().size, 123);
    assert_eq!(scan::parse_epic_item(r#"{"DisplayName":"D","InstallSize":"big"}"#).unwrap().size, 0);

    assert_eq!(scan::epic_launch_url("ns", "item", "App"), "com.epicgames.launcher://apps/ns%3Aitem%3AApp?action=launch&silent=true");
    let app_only = "com.epicgames.launcher://apps/App?action=launch&silent=true";
    assert_eq!(scan::epic_launch_url("", "item", "App"), app_only);
    assert_eq!(scan::epic_launch_url("ns", "", "App"), app_only);
    assert_eq!(scan::epic_launch_url("ns", "item", ""), "");
}

#[test]
fn epic_items_without_a_name_are_skipped() {
    for text in [r#"{"AppName":"A"}"#, r#"{"DisplayName":""}"#, r#"{"DisplayName":5}"#, "{not json", "[]", ""] {
        assert_eq!(scan::parse_epic_item(text), None, "text {text:?}");
    }
}

#[test]
fn uri_components_are_encoded_like_javascript() {
    let encoded: Vec<String> = ["ns x", "it/em", "A:B é!~*()'"].into_iter().map(scan::encode_uri_component).collect();
    assert_eq!(encoded.join("%3A"), "ns%20x%3Ait%2Fem%3AA%3AB%20%C3%A9!~*()'");
    assert_eq!(scan::encode_uri_component("abcXYZ019-_.!~*'()"), "abcXYZ019-_.!~*'()");
    assert_eq!(scan::encode_uri_component("😀"), "%F0%9F%98%80");
    assert_eq!(scan::encode_uri_component(":"), "%3A");
    assert_eq!(scan::encode_uri_component("?&="), "%3F%26%3D");
}

#[test]
fn library_folders_lists_every_steam_library() {
    let vdf = r#"
"libraryfolders"
{
  "0"
  {
    "path"    "C:\\Program Files (x86)\\Steam"
    "label"   ""
    "contentid"   "6141467513297409186"
    "totalsize"   "0"
    "apps"
    {
      "228980"    "406937344"
      "620"   "12884901888"
    }
  }
  "1"
  {
    "Path"    "D:\\SteamLibrary"
    "label"   "Games"
    "apps"
    {
    }
  }
}
"#;
    assert_eq!(scan::library_folders(vdf), [PathBuf::from(r"C:\Program Files (x86)\Steam"), PathBuf::from(r"D:\SteamLibrary")]);
    assert!(scan::library_folders("").is_empty());
}

#[test]
fn steam_scan_follows_libraryfolders_and_skips_junk() {
    let sandbox = Sandbox::new("steam");
    let root = sandbox.dir("Steam");
    let second = sandbox.dir("Library2");
    sandbox.file("Steam/steamapps/appmanifest_10.acf", acf("10", "Ten").as_bytes());
    sandbox.file("Steam/steamapps/appmanifest_40.ACF", acf("40", "Forty").as_bytes());
    sandbox.file("Steam/steamapps/appmanifest_x.acf", acf("99", "Junk").as_bytes());
    sandbox.file("Steam/steamapps/notes.txt", acf("98", "Notes").as_bytes());
    sandbox.file("Steam/steamapps/appmanifest_30.acf", format!("{}{}", acf("30", "Big"), " ".repeat(2_000_100)).as_bytes());
    let root_text = format!("{}/", root.to_string_lossy().replace('\\', "/").to_ascii_uppercase());
    let second_text = second.to_string_lossy().replace('\\', "\\\\");
    let missing_text = sandbox.path("Missing").to_string_lossy().replace('\\', "\\\\");
    let vdf = format!(
        "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{root_text}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{second_text}\"\n\t}}\n\t\"2\"\n\t{{\n\t\t\"path\"\t\t\"{missing_text}\"\n\t}}\n}}\n"
    );
    sandbox.file("Steam/steamapps/libraryfolders.vdf", vdf.as_bytes());
    sandbox.file("Library2/steamapps/appmanifest_20.acf", acf("20", "Twenty").as_bytes());
    sandbox.file("Library2/steamapps/appmanifest_10.acf", acf("10", "Ten copy").as_bytes());
    sandbox.file("Library2/appmanifest_50.acf", acf("50", "Fifty").as_bytes());

    let found = scan::scan_steam(std::slice::from_ref(&root));
    assert_eq!(sorted_ids(&found.games), ["s10", "s20", "s40", "s50"]);
    let ten = found.games.iter().find(|game| game.id == "s10").unwrap();
    assert_eq!(Some(ten.clone()), scan::parse_acf(&acf("10", "Ten")));
    assert_eq!(found.folders, 2);

    let twice = scan::scan_steam(&[root.clone(), PathBuf::from(format!("{}\\", root.display()))]);
    assert_eq!(sorted_ids(&twice.games), ["s10", "s20", "s40", "s50"]);
    assert_eq!(twice.folders, 2);

    assert_eq!(scan::scan_steam(&[]), scan::Found::default());
    let nothing = scan::scan_steam(&[sandbox.path("Missing")]);
    assert!(nothing.games.is_empty());
    assert_eq!(nothing.folders, 0);
}

#[test]
fn epic_scan_reads_every_manifest_folder() {
    let sandbox = Sandbox::new("epic");
    let root = sandbox.dir("Epic");
    sandbox.file("Epic/a.item", item("Alpha", "ia", "A").as_bytes());
    sandbox.file("Epic/Data/Manifests/c.item", item("Charlie", "ic", "C").as_bytes());
    sandbox.file("Epic/EpicGamesLauncher/Data/Manifests/d.item", item("Delta", "id", "D").as_bytes());
    sandbox.file("Epic/Manifests/B.ITEM", item("Bravo", "ib", "B").as_bytes());
    sandbox.file("Epic/Manifests/dup.item", item("Alpha copy", "ia", "A").as_bytes());
    sandbox.file("Epic/notes.txt", item("Notes", "in", "N").as_bytes());
    sandbox.file("Epic/broken.item", b"{not json");
    sandbox.file("Epic/big.item", format!("{}{}", item("Huge", "ih", "H"), " ".repeat(2_000_100)).as_bytes());

    let found = scan::scan_epic(std::slice::from_ref(&root));
    assert_eq!(sorted_ids(&found.games), ["eia", "eib", "eic", "eid"]);
    assert_eq!(found.games.iter().find(|game| game.id == "eia").unwrap().name, "Alpha");
    assert_eq!(found.folders, 1);

    let twice = scan::scan_epic(&[root.clone(), PathBuf::from(format!("{}\\", root.display()))]);
    assert_eq!(twice.folders, 1);
    assert_eq!(sorted_ids(&twice.games), ["eia", "eib", "eic", "eid"]);

    let manifests = scan::scan_epic(&[sandbox.path("Epic/Manifests")]);
    assert_eq!(sorted_ids(&manifests.games), ["eia", "eib"]);
    assert_eq!(manifests.folders, 1);

    let nothing = scan::scan_epic(&[sandbox.path("Missing")]);
    assert!(nothing.games.is_empty());
    assert_eq!(nothing.folders, 0);
}

#[test]
fn searches_scan_the_right_folders_and_say_so() {
    let sandbox = Sandbox::new("run");
    let steam_root = sandbox.dir("SteamRoot");
    sandbox.file("SteamRoot/steamapps/appmanifest_10.acf", acf("10", "Ten").as_bytes());
    let steam_extra = sandbox.dir("SteamExtra");
    sandbox.file("SteamExtra/steamapps/appmanifest_20.acf", acf("20", "Twenty").as_bytes());
    let epic_root = sandbox.dir("EpicRoot");
    let epic_extra = sandbox.dir("EpicExtra");
    sandbox.file("EpicExtra/x.item", item("Xray", "ix", "X").as_bytes());
    let empty = sandbox.dir("Empty");
    let roots = Roots { steam: vec![steam_root.clone()], epic: vec![epic_root] };

    // (a) nothing is switched on
    let quiet = scan::run(&Search::Remembered, &roots, &Folders::default());
    assert_eq!(quiet.search, Search::Remembered);
    assert!(quiet.games.is_empty());
    assert_eq!(quiet.folders, 0);
    assert_eq!((quiet.note(), quiet.toast()), (None, None));

    // (b) a Steam search adds the folders the user added
    let folders = Folders { steam_dirs: vec![steam_extra.to_string_lossy().into_owned()], ..Default::default() };
    let outcome = scan::run(&Search::Store(Store::Steam), &roots, &folders);
    assert_eq!(sorted_ids(&outcome.games), ["s10", "s20"]);
    assert_eq!(outcome.folders, 2);
    assert_eq!(outcome.note().as_deref(), Some("Found 2 Steam games in 2 folders."));
    assert_eq!(outcome.toast().as_deref(), Some("Found 2 Steam games"));

    // (c) an Epic search that finds nothing
    let outcome = scan::run(&Search::Store(Store::Epic), &roots, &Folders::default());
    assert!(outcome.games.is_empty());
    assert_eq!(outcome.folders, 1);
    assert_eq!(
        outcome.note().as_deref(),
        Some("No Epic games found on this PC. If they are in another folder, use \"Add another Epic folder\u{2026}\".")
    );
    assert_eq!(outcome.toast(), None);

    // (d) one Epic folder
    let outcome = scan::run(&Search::Folder(Store::Epic, epic_extra.clone()), &roots, &Folders::default());
    assert_eq!(sorted_ids(&outcome.games), ["eix"]);
    assert_eq!(outcome.folders, 1);
    assert_eq!(outcome.note().as_deref(), Some("Found 1 Epic game in 1 folder."));
    assert_eq!(outcome.toast().as_deref(), Some("Found 1 Epic game"));

    // (e) one Steam folder searches only that folder
    let outcome = scan::run(&Search::Folder(Store::Steam, steam_extra.clone()), &roots, &Folders::default());
    assert_eq!(sorted_ids(&outcome.games), ["s20"]);
    assert_eq!(outcome.note().as_deref(), Some("Found 1 Steam game in 1 folder."));

    // (f) folders without games
    let outcome = scan::run(&Search::Folder(Store::Steam, empty.clone()), &roots, &Folders::default());
    assert_eq!(outcome.note().as_deref(), Some(r"No Steam games found in that folder. Try C:\Program Files (x86)\Steam\steamapps."));
    assert_eq!(outcome.toast(), None);
    let outcome = scan::run(&Search::Folder(Store::Epic, empty), &roots, &Folders::default());
    assert_eq!(
        outcome.note().as_deref(),
        Some(r"No Epic games found in that folder. Try C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests.")
    );

    // (g) a quiet search only looks at the stores that are on, and at the added folders
    let folders = Folders {
        epic: true,
        steam_dirs: vec![steam_extra.to_string_lossy().into_owned()],
        epic_dirs: vec![epic_extra.to_string_lossy().into_owned()],
        ..Default::default()
    };
    let outcome = scan::run(&Search::Remembered, &roots, &folders);
    assert_eq!(sorted_ids(&outcome.games), ["eix", "s20"]);
    assert_eq!((outcome.note(), outcome.toast()), (None, None));

    // (h) Custom has nothing to search
    for search in [Search::Store(Store::Custom), Search::Folder(Store::Custom, steam_root)] {
        let outcome = scan::run(&search, &roots, &folders);
        assert!(outcome.games.is_empty());
        assert_eq!(outcome.folders, 0);
        assert_eq!((outcome.note(), outcome.toast()), (None, None));
    }

    assert_eq!(scan::STEAM_HINT, r"C:\Program Files (x86)\Steam\steamapps");
    assert_eq!(scan::EPIC_HINT, r"C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests");
    assert_eq!(scan::MAX_FILE, 2_000_000);

    let fake = sandbox.path("Fake");
    assert_eq!(Roots::fake(&fake), Roots { steam: vec![fake.clone()], epic: vec![fake] });

    let pc = Roots::this_pc();
    assert_eq!(pc.steam.len(), 1);
    assert!(pc.steam[0].is_absolute());
    assert_eq!(pc.epic.len(), 1);
    assert!(pc.epic[0].ends_with(r"Epic\EpicGamesLauncher\Data\Manifests"));
}

#[test]
fn folders_remember_forget_and_hide() {
    let mut folders = Folders::default();
    assert!(!folders.any());
    assert!(!folders.on(Store::Steam));
    assert!(folders.dirs(Store::Steam).is_empty());
    assert!(folders.dirs(Store::Custom).is_empty());

    assert!(!folders.remember(&Search::Store(Store::Steam), 0));
    assert_eq!(folders, Folders::default());
    assert!(folders.remember(&Search::Store(Store::Steam), 3));
    assert!(folders.steam);
    assert!(folders.on(Store::Steam));
    assert!(folders.any());
    assert!(!folders.remember(&Search::Store(Store::Steam), 3));

    assert!(folders.remember(&Search::Folder(Store::Epic, PathBuf::from(r"D:\Games\Epic")), 1));
    assert_eq!(folders.epic_dirs, [r"D:\Games\Epic"]);
    assert!(!folders.remember(&Search::Folder(Store::Epic, PathBuf::from("d:/games/epic/")), 2));
    assert!(!folders.epic);

    assert!(!folders.remember(&Search::Remembered, 5));
    assert!(!folders.remember(&Search::Store(Store::Custom), 5));
    assert!(!folders.remember(&Search::Folder(Store::Custom, PathBuf::from(r"C:\x")), 1));

    assert!(folders.hide(&steam("620", "Portal 2")));
    assert!(!folders.hide(&steam("620", "Portal 2")));
    assert!(!folders.hide(&library::exe_game(Path::new(r"C:\Games\a.exe"), "A", 0)));
    assert_eq!(folders.hidden, ["s620"]);
    assert!(folders.hide(&epic("ia", "A")));

    folders.forget();
    assert!(!folders.steam);
    assert!(!folders.epic);
    assert!(folders.steam_dirs.is_empty());
    assert!(folders.epic_dirs.is_empty());
    assert!(!folders.any());
    assert_eq!(folders.hidden, ["s620", "eia"]);

    let json = serde_json::to_string(&Folders {
        steam: true,
        epic: false,
        steam_dirs: vec![r"D:\SteamLibrary".into()],
        epic_dirs: vec![],
        hidden: vec!["s70".into()],
    })
    .unwrap();
    assert_eq!(json, r#"{"steam":true,"epic":false,"steamDirs":["D:\\SteamLibrary"],"epicDirs":[],"hidden":["s70"]}"#);
}

#[test]
fn removed_games_stay_out_until_searched_for() {
    let sandbox = Sandbox::new("hidden");
    let mut lib = Library::load(&sandbox.0);
    let ids = |lib: &Library| lib.games.iter().map(|game| game.id.clone()).collect::<Vec<_>>();

    lib.take_found(&Search::Store(Store::Steam), vec![steam("10", "Ten"), steam("20", "Twenty")]);
    assert!(lib.folders.steam);
    assert_eq!(ids(&lib), ["s10", "s20"]);

    lib.set_favorite("s10", true);
    lib.add_to_collection("s10", "Puzzle");

    lib.remove("s20");
    assert_eq!(ids(&lib), ["s10"]);
    assert_eq!(lib.folders.hidden, ["s20"]);
    let again = Library::load(&sandbox.0);
    assert_eq!(again.games, lib.games);
    assert_eq!(again.folders, lib.folders);

    lib.take_found(&Search::Remembered, vec![steam("10", "Ten (updated)"), steam("20", "Twenty")]);
    assert_eq!(ids(&lib), ["s10"]);
    let ten = lib.get("s10").unwrap();
    assert_eq!(ten.name, "Ten (updated)");
    assert!(ten.fav);
    assert_eq!(ten.cols, ["Puzzle"]);
    assert_eq!(lib.folders.hidden, ["s20"]);

    lib.take_found(&Search::Store(Store::Steam), vec![steam("20", "Twenty")]);
    assert_eq!(ids(&lib), ["s10", "s20"]);
    assert!(lib.folders.hidden.is_empty());
    assert!(Library::load(&sandbox.0).folders.hidden.is_empty());

    let epic_dir = sandbox.path("EpicLib");
    lib.take_found(&Search::Folder(Store::Epic, epic_dir.clone()), vec![]);
    assert!(lib.folders.epic_dirs.is_empty());
    lib.take_found(&Search::Folder(Store::Epic, epic_dir.clone()), vec![epic("ix", "Xray")]);
    assert_eq!(lib.folders.epic_dirs, [epic_dir.to_string_lossy().into_owned()]);
    assert!(!lib.folders.epic);
    assert!(lib.get("eix").is_some());

    let last = Library::load(&sandbox.0);
    assert_eq!(last.games, lib.games);
    assert_eq!(last.folders, lib.folders);
    assert!(!lib.save_failed);
}

#[test]
fn clearing_hides_store_games_but_never_custom_ones() {
    let sandbox = Sandbox::new("clear");
    let custom = old_exe();
    assert_eq!(custom.id, r"x:c:\games\a.exe");
    let mut lib = Library::load(&sandbox.0);
    lib.take_found(&Search::Store(Store::Steam), vec![steam("10", "Ten"), steam("20", "Twenty")]);
    lib.take_found(&Search::Store(Store::Epic), vec![epic("ia", "Alpha")]);
    lib.take_found(&Search::Store(Store::Custom), vec![custom.clone()]);

    lib.remove(&custom.id);
    assert!(!lib.folders.hidden.iter().any(|id| id.starts_with("x:")));
    lib.take_found(&Search::Store(Store::Custom), vec![custom]);

    lib.clear();
    assert!(lib.games.is_empty());
    let mut hidden = lib.folders.hidden.clone();
    hidden.sort();
    assert_eq!(hidden, ["eia", "s10", "s20"]);
    assert!(lib.folders.steam);
    assert!(lib.folders.epic);
    assert_eq!(fs::read_to_string(sandbox.path("library.json")).unwrap(), "[]");

    lib.take_found(&Search::Remembered, vec![steam("10", "Ten"), steam("20", "Twenty"), epic("ia", "Alpha")]);
    assert!(lib.games.is_empty());

    lib.forget_folders();
    assert!(!lib.folders.steam);
    assert!(!lib.folders.epic);
    assert!(lib.folders.steam_dirs.is_empty());
    assert!(lib.folders.epic_dirs.is_empty());
    assert!(!lib.folders.any());
    assert_eq!(lib.folders.hidden.len(), 3);
    assert_eq!(Library::load(&sandbox.0).folders, lib.folders);
}

#[test]
fn marks_and_collections_are_saved_only_when_changed() {
    let sandbox = Sandbox::new("marks");
    let mut lib = Library::load(&sandbox.0);
    assert_eq!(lib.dir(), sandbox.0.as_path());
    let games_file = sandbox.path("library.json");
    let folders_file = sandbox.path("library-folders.json");

    lib.set_favorite("nope", true);
    lib.add_to_collection("nope", "X");
    lib.remove("nope");
    assert!(!games_file.exists());
    assert!(!folders_file.exists());

    lib.take_found(&Search::Store(Store::Custom), vec![library::exe_game(Path::new(r"C:\Games\Old\old.exe"), "Old", 0)]);
    assert!(games_file.exists());
    assert!(!folders_file.exists());

    let id = r"x:c:\games\old\old.exe";
    fs::remove_file(&games_file).unwrap();
    lib.set_favorite(id, false);
    assert!(!games_file.exists());
    lib.set_favorite(id, true);
    assert!(games_file.exists());
    assert!(Library::load(&sandbox.0).get(id).unwrap().fav);

    lib.add_to_collection(id, "  Puzzle  ");
    assert_eq!(lib.get(id).unwrap().cols, ["Puzzle"]);
    fs::remove_file(&games_file).unwrap();
    lib.add_to_collection(id, "Puzzle");
    lib.add_to_collection(id, "   ");
    lib.remove_from_collection(id, "Nope");
    assert!(!games_file.exists());
    lib.remove_from_collection(id, "Puzzle");
    assert!(games_file.exists());
    assert!(Library::load(&sandbox.0).get(id).unwrap().cols.is_empty());

    assert!(lib.set_executable(id, Path::new(r"D:\Games\New\new.exe")));
    let moved = lib.get(id).unwrap();
    assert_eq!(moved.path, r"D:\Games\New\new.exe");
    assert_eq!(moved.exe, "new.exe");
    assert_eq!(moved.dir, r"D:\Games\New");
    assert_eq!(moved.id, id);

    lib.take_found(&Search::Store(Store::Steam), vec![steam("620", "Portal 2")]);
    assert!(!lib.set_executable("s620", Path::new(r"D:\Games\New\new.exe")));
    assert_eq!(lib.get("s620").unwrap().path, "");

    assert!(lib.get("nope").is_none());
}

#[test]
fn merge_updates_in_place_and_keeps_marks() {
    let mut games = vec![Game { fav: true, cols: vec!["X".into()], size: 1, ..steam("1", "A") }, steam("2", "B"), steam("3", "C")];
    let found = vec![
        Game { size: 2, name: "A new".into(), cols: vec!["Y".into()], ..steam("1", "A") },
        steam("4", "D"),
        Game { name: "A dup".into(), ..steam("1", "A") },
        steam("2", "B"),
        Game { name: "D dup".into(), ..steam("4", "D") },
    ];
    assert!(library::merge(&mut games, found));
    assert_eq!(
        games,
        [
            Game { size: 2, name: "A new".into(), fav: true, cols: vec!["X".into()], ..steam("1", "A") },
            steam("2", "B"),
            steam("3", "C"),
            steam("4", "D")
        ]
    );

    assert!(!library::merge(&mut games, vec![Game { fav: true, ..steam("2", "B") }]));
    assert!(!games[1].fav);
    assert!(!library::merge(&mut games, vec![]));
}

#[test]
fn filters_and_collections_follow_the_games() {
    let games = [
        Game { cols: vec!["Valve".into(), "Puzzle".into()], ..steam("620", "Portal 2") },
        Game { cols: vec!["Valve".into()], ..steam("70", "half-life") },
        Game { cols: vec!["Action".into()], ..epic("ec", "Éclair Quest") },
    ];
    assert_eq!(library::collections(&games), ["Action", "Puzzle", "Valve"]);
    assert_eq!(
        library::filters(&games),
        [
            Filter::All,
            Filter::Favorites,
            Filter::Store(Store::Steam),
            Filter::Store(Store::Epic),
            Filter::Collection("Action".into()),
            Filter::Collection("Puzzle".into()),
            Filter::Collection("Valve".into())
        ]
    );
    assert_eq!(library::filters(&[]), [Filter::All, Filter::Favorites]);
    assert_eq!(library::filters(&[old_exe()]), [Filter::All, Filter::Favorites, Filter::Store(Store::Custom)]);

    assert_eq!(Filter::All.title(), "All Games");
    assert_eq!(Filter::Favorites.title(), "Favorites");
    assert_eq!(Filter::Store(Store::Steam).title(), "Steam");
    assert_eq!(Filter::Store(Store::Epic).title(), "Epic Games");
    assert_eq!(Filter::Store(Store::Custom).title(), "Added manually");
    assert_eq!(Filter::Collection("Puzzle".into()).title(), "Puzzle");
    assert_eq!([Store::Steam.key(), Store::Epic.key(), Store::Custom.key()], ["Steam", "Epic", "Custom"]);
    assert_eq!(Sort::ALL, [Sort::Name, Sort::Updated, Sort::Size]);
    assert_eq!(Sort::ALL.map(Sort::title), ["Name", "Recently updated", "Size on disk"]);
}

#[test]
fn visible_sorts_filters_and_searches() {
    let games = [
        Game { size: 12884901888, upd: 1700000000, fav: true, cols: vec!["Puzzle".into(), "Valve".into()], ..steam("620", "Portal 2") },
        Game { size: 21474836480, upd: 1600000000, cols: vec!["Valve".into()], ..steam("70", "half-life") },
        Game { size: 12884901888, upd: 1700000000, ..epic("ec", "Éclair Quest") },
        library::exe_game(Path::new(r"C:\z\zeta.exe"), "zeta", 0),
    ];
    let show = |filter: Filter, sort: Sort, query: &str| names(library::visible(&games, &filter, sort, query));
    assert_eq!(show(Filter::All, Sort::Name, ""), ["Éclair Quest", "half-life", "Portal 2", "zeta"]);
    assert_eq!(show(Filter::All, Sort::Updated, ""), ["Éclair Quest", "Portal 2", "half-life", "zeta"]);
    assert_eq!(show(Filter::All, Sort::Size, ""), ["half-life", "Éclair Quest", "Portal 2", "zeta"]);
    assert_eq!(show(Filter::Favorites, Sort::Name, ""), ["Portal 2"]);
    assert_eq!(show(Filter::Store(Store::Steam), Sort::Name, ""), ["half-life", "Portal 2"]);
    assert_eq!(show(Filter::Store(Store::Custom), Sort::Name, ""), ["zeta"]);
    assert_eq!(show(Filter::Collection("Valve".into()), Sort::Name, ""), ["half-life", "Portal 2"]);
    assert!(show(Filter::Collection("Nope".into()), Sort::Name, "").is_empty());
    assert_eq!(show(Filter::All, Sort::Name, "  PORT "), ["Portal 2"]);
    assert_eq!(show(Filter::All, Sort::Name, "ÉCLAIR"), ["Éclair Quest"]);
    assert!(show(Filter::All, Sort::Name, "zzz").is_empty());
    assert!(show(Filter::Store(Store::Epic), Sort::Name, "port").is_empty());
}

#[test]
fn names_sort_case_and_accent_insensitively() {
    assert_eq!(library::name_order("apple", "Banana"), Ordering::Less);
    assert_eq!(library::name_order("École", "ecole"), Ordering::Greater);
    assert_eq!(library::name_order("ecole", "École"), Ordering::Less);
    assert_eq!(library::name_order("a", "A"), Ordering::Greater);
    assert_eq!(library::name_order("same", "same"), Ordering::Equal);
    assert_eq!(library::name_order("Zelda", "éclair"), Ordering::Greater);

    let sandbox = Sandbox::new("favs");
    let mut lib = Library::load(&sandbox.0);
    lib.games = vec![
        Game { fav: true, ..steam("1", "zeta") },
        Game { fav: true, ..steam("2", "Alpha") },
        Game { fav: true, ..steam("3", "Éclair") },
        steam("4", "Beta"),
    ];
    assert_eq!(names(lib.favorites()), ["Alpha", "Éclair", "zeta"]);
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
        ("My_Game_v1.2", "My Game"),
        ("Half-Life 2", "Half-Life 2"),
    ];
    for (input, expected) in pairs {
        assert_eq!(library::tidy(input), expected, "input {input:?}");
    }
}

#[test]
fn exe_games_get_tidy_names() {
    assert_eq!(library::default_name(Path::new(r"C:\Games\My_Cool_Game.exe")), "My Cool Game");
    assert_eq!(library::default_name(Path::new(r"C:\Games\Doom.EXE")), "Doom");
    assert_eq!(library::default_name(Path::new(r"C:\Games\super.mario.bros.exe")), "super mario bros");
    assert_eq!(library::default_name(Path::new(r"C:\Games\launcher")), "launcher");

    assert_eq!(
        library::exe_game(Path::new(r"C:\Games\My Game\Game.exe"), "  Space Game ", 1700000000),
        Game {
            store: Store::Custom,
            id: r"x:c:\games\my game\game.exe".into(),
            name: "Space Game".into(),
            dir: r"C:\Games\My Game".into(),
            size: 0,
            upd: 1700000000,
            exe: "Game.exe".into(),
            path: r"C:\Games\My Game\Game.exe".into(),
            ..Default::default()
        }
    );
    assert_eq!(library::exe_game(Path::new(r"D:\x\My_Game_v1.2.exe"), "   ", 0).name, "My Game");
}

#[test]
fn size_text_matches_javascript() {
    let pairs = [
        (0u64, ""),
        (1, "0 MB"),
        (524288, "1 MB"),
        (1572864, "2 MB"),
        (1073741823, "1024 MB"),
        (1073741824, "1.0 GB"),
        (1610612736, "1.5 GB"),
        (24707523317, "23.0 GB"),
        (1288490188, "1.2 GB"),
        (12884901888, "12.0 GB"),
    ];
    for (bytes, expected) in pairs {
        assert_eq!(library::size_text(bytes), expected, "bytes {bytes}");
    }
}

#[test]
fn hue_matches_javascript() {
    assert_eq!(library::hue(""), 7);
    assert_eq!(library::hue("A"), 282);
    assert_eq!(library::hue("Portal 2"), 325);
    assert_eq!(library::hue("Half-Life"), 215);
    assert_eq!(library::hue("\u{1F600} Smile"), 222);
    assert_eq!(library::hue("Café"), 56);
}

#[test]
fn library_files_are_sealed_and_read_back() {
    let sandbox = Sandbox::new("sealed");
    assert!(KNOWN.contains(&library::FILE));
    assert!(KNOWN.contains(&library::FOLDERS_FILE));
    assert_eq!(library::FILE, "library.json");
    assert_eq!(library::FOLDERS_FILE, "library-folders.json");

    let protection = sandbox.plain();
    let mut lib = Library::load_with(&sandbox.0, protection.clone());
    lib.take_found(&Search::Store(Store::Steam), vec![steam("620", "Portal 2")]);
    lib.set_favorite("s620", true);
    assert!(!lib.save_failed);

    for name in [library::FILE, library::FOLDERS_FILE] {
        let bytes = fs::read(sandbox.path(name)).unwrap();
        assert!(bytes.starts_with(b"ZUE2"), "{name}");
        assert!(is_sealed(&bytes), "{name}");
        assert!(!bytes.windows(6).any(|w| w == b"Portal"), "{name}");
    }

    let again = Library::load_with(&sandbox.0, protection.clone());
    assert_eq!(again.games, lib.games);
    assert_eq!(again.folders, lib.folders);
    assert!(again.folders.steam);
    drop(again);

    let expected_games = lib.games.clone();
    let expected_folders = lib.folders.clone();
    drop(lib);
    drop(protection);
    let moved = Library::load_with(&sandbox.0, sandbox.plain());
    assert_eq!(moved.games, expected_games);
    assert_eq!(moved.folders, expected_folders);

    let blind = Library::load(&sandbox.0);
    assert!(blind.games.is_empty());
    assert_eq!(blind.folders, Folders::default());
}

#[test]
fn a_plain_library_is_sealed_at_the_next_start() {
    let sandbox = Sandbox::new("upgrade");
    sandbox.file(
        "library.json",
        br#"[{"store":"Steam","id":"s620","app":"620","name":"Portal 2","dir":"Portal 2","size":12884901888,"fav":true}]"#,
    );
    sandbox.file("library-folders.json", br#"{"steam":true,"epic":false,"steamDirs":[],"epicDirs":[],"hidden":["s70"]}"#);
    assert_eq!(Library::load(&sandbox.0).games.len(), 1);

    let protection = sandbox.plain();
    for name in [library::FILE, library::FOLDERS_FILE] {
        assert!(fs::read(sandbox.path(name)).unwrap().starts_with(b"ZUE2"), "{name}");
    }
    let lib = Library::load_with(&sandbox.0, protection);
    assert_eq!(lib.games[0].id, "s620");
    assert!(lib.games[0].fav);
    assert!(lib.folders.steam);
    assert_eq!(lib.folders.hidden, ["s70"]);
}

#[test]
fn a_locked_library_is_never_overwritten() {
    let sandbox = Sandbox::new("locked");
    let protection = sandbox.plain();
    let mut lib = Library::load_with(&sandbox.0, protection.clone());
    lib.take_found(&Search::Store(Store::Steam), vec![steam("620", "Portal 2")]);
    protection.use_password(PW).unwrap();
    drop(lib);
    drop(protection);

    let locked = sandbox.plain();
    assert!(locked.status().pending);
    let before = fs::read(sandbox.path("library.json")).unwrap();

    let mut lib = Library::load_with(&sandbox.0, locked.clone());
    assert!(lib.games.is_empty());
    assert_eq!(lib.folders, Folders::default());
    lib.take_found(&Search::Store(Store::Custom), vec![old_exe()]);
    assert!(lib.save_failed);
    assert_eq!(fs::read(sandbox.path("library.json")).unwrap(), before);

    assert!(locked.unlock_with_password(PW));
    let opened = Library::load_with(&sandbox.0, locked.clone());
    assert_eq!(opened.games.iter().map(|game| game.id.as_str()).collect::<Vec<_>>(), ["s620"]);
    assert!(opened.folders.steam);
}

#[test]
fn library_json_has_the_electron_shape() {
    let sandbox = Sandbox::new("shape");
    let mut lib = Library::load(&sandbox.0);
    lib.games = vec![
        Game {
            store: Store::Steam,
            id: "s620".into(),
            app: "620".into(),
            name: "Portal 2".into(),
            dir: "Portal 2".into(),
            size: 12884901888,
            upd: 1700000000,
            fav: true,
            cols: vec!["Puzzle".into()],
            ..Default::default()
        },
        Game {
            store: Store::Epic,
            id: "e947174e4cc824f7aafaece1f54c033b9".into(),
            name: "Swift Racer".into(),
            dir: r"C:\Games\Swift".into(),
            size: 24707523317,
            ver: "2.47".into(),
            launch: PORTAL_LAUNCH.into(),
            ..Default::default()
        },
        library::exe_game(Path::new(r"C:\Games\My Game.exe"), "My Game", 1600000000),
    ];
    lib.save();
    assert!(!lib.save_failed);
    assert_eq!(
        fs::read_to_string(sandbox.path("library.json")).unwrap(),
        r#"[{"store":"Steam","id":"s620","app":"620","name":"Portal 2","dir":"Portal 2","size":12884901888,"upd":1700000000,"fav":true,"cols":["Puzzle"]},{"store":"Epic","id":"e947174e4cc824f7aafaece1f54c033b9","name":"Swift Racer","dir":"C:\\Games\\Swift","size":24707523317,"ver":"2.47","launch":"com.epicgames.launcher://apps/91b9a3ac7cda40718addd961fddfadca%3A947174e4cc824f7aafaece1f54c033b9%3ASwift?action=launch&silent=true"},{"store":"Custom","id":"x:c:\\games\\my game.exe","name":"My Game","dir":"C:\\Games","size":0,"upd":1600000000,"exe":"My Game.exe","path":"C:\\Games\\My Game.exe"}]"#
    );

    lib.folders =
        Folders { steam: true, epic: false, steam_dirs: vec![r"D:\SteamLibrary".into()], epic_dirs: vec![], hidden: vec!["s70".into()] };
    lib.save_folders();
    assert_eq!(
        fs::read_to_string(sandbox.path("library-folders.json")).unwrap(),
        r#"{"steam":true,"epic":false,"steamDirs":["D:\\SteamLibrary"],"epicDirs":[],"hidden":["s70"]}"#
    );

    let again = Library::load(&sandbox.0);
    assert_eq!(again.games, lib.games);
    assert_eq!(again.folders, lib.folders);
}

#[test]
fn electron_style_files_load_tolerantly() {
    let sandbox = Sandbox::new("tolerant");
    let swift = "com.epicgames.launcher://apps/Swift?action=launch&silent=true";
    let entries = [
        r#"{"id":"s620","fav":true,"name":"Portal 2","store":"Steam","app":"620","cols":["Puzzle"],"dir":"Portal 2","size":"12884901888","upd":1700000000.7}"#,
        r#"{"store":"GOG","id":"g1","name":"Unknown store"}"#,
        "42",
        r#""junk""#,
        "null",
        r#"{"store":"Steam","id":"","name":"No id"}"#,
        r#"{"store":"Steam","id":"s1","name":""}"#,
        r#"{"store":"Steam","id":"s620","name":"Duplicate"}"#,
        r#"{"launch":"com.epicgames.launcher://apps/Swift?action=launch&silent=true","ver":"2.47","size":24707523317,"dir":"","name":"Swift Racer","id":"eSwift","store":"Epic","extra":"ignored"}"#,
        r#"{"store":"Steam","id":"s70","app":"70","name":"Half-Life","dir":"Half-Life","size":-5,"upd":"soon"}"#,
    ];
    sandbox.file("library.json", format!("[{}]", entries.join(",")).as_bytes());

    let lib = Library::load(&sandbox.0);
    assert_eq!(lib.games.iter().map(|game| game.id.as_str()).collect::<Vec<_>>(), ["s620", "eSwift", "s70"]);
    assert_eq!(
        lib.games[0],
        Game {
            store: Store::Steam,
            id: "s620".into(),
            app: "620".into(),
            name: "Portal 2".into(),
            dir: "Portal 2".into(),
            size: 12884901888,
            upd: 1700000000,
            fav: true,
            cols: vec!["Puzzle".into()],
            ..Default::default()
        }
    );
    assert_eq!((lib.games[1].size, lib.games[1].ver.as_str(), lib.games[1].launch.as_str()), (24707523317, "2.47", swift));
    assert_eq!((lib.games[2].size, lib.games[2].upd), (0, 0));

    sandbox.file("library.json", b"{not json");
    assert!(Library::load(&sandbox.0).games.is_empty());
    sandbox.file("library.json", br#"{"games":[]}"#);
    assert!(Library::load(&sandbox.0).games.is_empty());
    sandbox.file("library-folders.json", b"nope");
    assert_eq!(Library::load(&sandbox.0).folders, Folders::default());
}

#[test]
fn play_targets_and_links() {
    assert_eq!(launch::run_url("620"), "steam://run/620");
    assert_eq!(launch::uninstall_url("620"), "steam://uninstall/620");
    assert_eq!(launch::store_page_url("620"), "https://store.steampowered.com/app/620");

    assert_eq!(launch::play_target(&steam("620", "Portal 2")), Some(Launch::Url("steam://run/620".into())));
    let with_link = Game { launch: PORTAL_LAUNCH.into(), ..epic("ec", "Swift Racer") };
    assert_eq!(launch::play_target(&with_link), Some(Launch::Url(PORTAL_LAUNCH.into())));
    assert_eq!(launch::play_target(&epic("ia", "A")), None);
    assert_eq!(launch::play_target(&old_exe()), Some(Launch::Exe(PathBuf::from(r"C:\Games\a.exe"))));
    assert_eq!(launch::play_target(&Game { store: Store::Custom, id: "x:a".into(), name: "A".into(), ..Default::default() }), None);
    assert_eq!(launch::play_target(&Game { store: Store::Steam, id: "s1".into(), name: "A".into(), ..Default::default() }), None);

    let link = "com.epicgames.launcher://apps/X?action=launch&silent=true";
    let both = Game { launch: link.into(), app: "620".into(), ..steam("620", "Portal 2") };
    assert_eq!(launch::play_target(&both), Some(Launch::Url(link.into())));
}

#[test]
fn only_safe_links_and_full_exe_paths_are_allowed() {
    const LINK: &str = "That link cannot be opened from the library.";
    const EXE: &str = "Only a full path to a .exe file can be started.";
    let sandbox = Sandbox::new("allowed");

    for good in [launch::run_url("620"), launch::uninstall_url("620"), launch::store_page_url("620"), PORTAL_LAUNCH.to_string()] {
        assert_eq!(launch::allowed(&Launch::Url(good.clone())), Ok(()), "{good}");
    }
    let long_epic = format!("com.epicgames.launcher://apps/{}", "a".repeat(3000));
    let bad = [
        "file:///C:/Windows/System32/cmd.exe",
        "cmd",
        "cmd.exe /c calc",
        "steam://run/1 x",
        "steam://run/",
        "steam://run/abc",
        "steam://install/620",
        "https://store.steampowered.com/app/620/x",
        "http://store.steampowered.com/app/620",
        "https://evil.example/app/620",
        "com.epicgames.launcher://apps/",
        "com.epicgames.launcher://apps/a b",
        "com.epicgames.launcher://apps/a\"b",
        "com.epicgames.launcher://apps/a\nb",
        long_epic.as_str(),
    ];
    for url in bad {
        assert_eq!(launch::allowed(&Launch::Url(url.into())), Err(LINK.into()), "url {:?}", url.chars().take(60).collect::<String>());
    }

    assert_eq!(launch::allowed(&Launch::Exe(PathBuf::from("game.exe"))), Err(EXE.into()));
    assert_eq!(launch::allowed(&Launch::Exe(sandbox.file("readme.txt", b"x"))), Err(EXE.into()));
    assert_eq!(launch::allowed(&Launch::Exe(sandbox.file("noext", b""))), Err(EXE.into()));
    let missing = sandbox.path("missing.exe");
    assert_eq!(launch::allowed(&Launch::Exe(missing.clone())), Err(format!("{} was not found.", missing.display())));
    let folder = sandbox.dir("folder.exe");
    assert_eq!(launch::allowed(&Launch::Exe(folder.clone())), Err(format!("{} was not found.", folder.display())));
    assert_eq!(launch::allowed(&Launch::Exe(sandbox.file("Game.EXE", b""))), Ok(()));
}

#[test]
fn start_refuses_what_allowed_rejects() {
    let sandbox = Sandbox::new("start");
    let missing = sandbox.path("missing.exe");
    assert_eq!(
        launch::start(&Launch::Exe(sandbox.file("readme.txt", b"x"))),
        Err("Only a full path to a .exe file can be started.".to_string())
    );
    assert_eq!(launch::start(&Launch::Exe(missing.clone())), Err(format!("{} was not found.", missing.display())));
    assert_eq!(
        launch::start(&Launch::Url("file:///C:/Windows/System32/cmd.exe".into())),
        Err("That link cannot be opened from the library.".to_string())
    );
}

#[test]
fn local_steam_art_is_found_in_every_layout() {
    let sandbox = Sandbox::new("local");
    let root = sandbox.dir("Steam");
    let second = sandbox.dir("Steam2");
    let lc = "Steam/appcache/librarycache";
    for relative in [
        "10_library_600x900.jpg",
        "10_header.jpg",
        "20/library_600x900.jpg",
        "20/library_header.jpg",
        "30/b9f1/library_capsule.jpg",
        "30/a1/header.jpg",
        "40/library_capsule.jpg",
        "60_library_600x900.jpg",
        "60/library_600x900.jpg",
        "60/abc/library_600x900.jpg",
        "70/library_600x900.jpg",
        "70/library_capsule.jpg",
        "80/b/header.jpg",
        "80/a/header.jpg",
    ] {
        sandbox.file(&format!("{lc}/{relative}"), b"x");
    }
    sandbox.file("Steam2/appcache/librarycache/90_header.jpg", b"x");

    let roots = [root, second.clone()];
    let find = |app: &str, kind: Kind| art::find_local(&roots, app, kind);
    let at = |relative: &str| Some(sandbox.path(&format!("{lc}/{relative}")));
    assert_eq!(find("10", Kind::Cover), at("10_library_600x900.jpg"));
    assert_eq!(find("10", Kind::Header), at("10_header.jpg"));
    assert_eq!(find("20", Kind::Cover), at("20/library_600x900.jpg"));
    assert_eq!(find("20", Kind::Header), at("20/library_header.jpg"));
    assert_eq!(find("30", Kind::Cover), at("30/b9f1/library_capsule.jpg"));
    assert_eq!(find("30", Kind::Header), at("30/a1/header.jpg"));
    assert_eq!(find("40", Kind::Cover), at("40/library_capsule.jpg"));
    assert_eq!(find("40", Kind::Header), None);
    assert_eq!(find("60", Kind::Cover), at("60_library_600x900.jpg"));
    assert_eq!(find("70", Kind::Cover), at("70/library_600x900.jpg"));
    assert_eq!(find("80", Kind::Header), at("80/a/header.jpg"));
    assert_eq!(find("90", Kind::Header), Some(sandbox.path("Steam2/appcache/librarycache/90_header.jpg")));
    assert_eq!(art::find_local(&[second], "10", Kind::Cover), None);
    assert_eq!(find("99", Kind::Cover), None);
}

#[test]
fn cdn_urls_and_cache_files() {
    assert_eq!(art::CDN, "https://cdn.cloudflare.steamstatic.com/steam/apps/");
    assert_eq!(art::CACHE_DIR, "art");
    assert_eq!(art::COVER_MAX, [300, 450]);
    assert_eq!(art::HEADER_MAX, [460, 215]);
    assert_eq!(
        art::cdn_urls("620", Kind::Cover),
        [
            "https://cdn.cloudflare.steamstatic.com/steam/apps/620/library_600x900.jpg",
            "https://cdn.cloudflare.steamstatic.com/steam/apps/620/header.jpg"
        ]
    );
    assert_eq!(art::cdn_urls("620", Kind::Header), ["https://cdn.cloudflare.steamstatic.com/steam/apps/620/header.jpg"]);
    assert_eq!(art::cache_file(Path::new(r"C:\data\art"), "620", Kind::Cover), PathBuf::from(r"C:\data\art\620-cover.bin"));
    assert_eq!(art::cache_file(Path::new(r"C:\data\art"), "620", Kind::Header), PathBuf::from(r"C:\data\art\620-header.bin"));

    assert!(art::valid_app("620"));
    assert!(art::valid_app("1234567890"));
    for bad in ["", "12345678901", "../620", "62a", " 620", "６２０"] {
        assert!(!art::valid_app(bad), "app {bad:?}");
    }
}

#[test]
fn pictures_are_decoded_and_shrunk_but_never_enlarged() {
    let size =
        |width: u32, height: u32, max: [u32; 2]| art::decode(&jpeg(width, height), max).map(|picture| (picture.width, picture.height));
    let cover = art::decode(&jpeg(600, 900), art::COVER_MAX).unwrap();
    assert_eq!((cover.width, cover.height), (300, 450));
    assert_eq!(cover.rgba.len(), 300 * 450 * 4);
    assert_eq!(cover.rgba[3], 255);
    assert_eq!(size(1000, 300, art::COVER_MAX), Some((300, 90)));
    assert_eq!(size(920, 430, art::HEADER_MAX), Some((460, 215)));
    assert_eq!(size(300, 450, art::COVER_MAX), Some((300, 450)));
    assert_eq!(size(40, 60, art::COVER_MAX), Some((40, 60)));
    assert_eq!(size(5000, 10, art::COVER_MAX), None);
    assert!(art::decode(b"not a picture", art::COVER_MAX).is_none());
    assert!(art::decode(&[], art::COVER_MAX).is_none());
}

#[test]
fn art_load_prefers_local_then_the_sealed_cache() {
    let sandbox = Sandbox::new("load");
    let root = sandbox.dir("Steam");
    let cache = sandbox.path("art");
    let protection = sandbox.plain();
    let local_cover = sandbox.file("Steam/appcache/librarycache/60/library_600x900.jpg", &jpeg(600, 900));
    sandbox.file("Steam/appcache/librarycache/40/header.jpg", &jpeg(200, 100));
    protection.write(&art::cache_file(&cache, "60", Kind::Cover), &jpeg(100, 150)).unwrap();
    protection.write(&art::cache_file(&cache, "50", Kind::Cover), &jpeg(100, 150)).unwrap();

    let source = Source { steam: vec![root], cache: Some(cache.clone()), protection: protection.clone(), download: false };
    let size = |source: &Source, app: &str, kind: Kind| art::load(source, app, kind).map(|picture| (picture.width, picture.height));

    assert!(is_sealed(&fs::read(art::cache_file(&cache, "50", Kind::Cover)).unwrap()));
    assert_eq!(size(&source, "60", Kind::Cover), Some((300, 450)));
    assert_eq!(size(&source, "50", Kind::Cover), Some((100, 150)));
    assert_eq!(size(&source, "40", Kind::Cover), Some((200, 100)));
    assert_eq!(size(&source, "40", Kind::Header), Some((200, 100)));
    assert_eq!(size(&source, "50", Kind::Header), None);
    assert_eq!(size(&source, "60", Kind::Header), None);
    assert_eq!(size(&source, "99", Kind::Cover), None);
    for bad in ["../60", "", "6a"] {
        assert_eq!(size(&source, bad, Kind::Cover), None, "app {bad:?}");
    }
    assert!(!art::cache_file(&cache, "40", Kind::Cover).exists());
    assert!(!art::cache_file(&cache, "40", Kind::Header).exists());

    let unreadable = Source { protection: Protection::none(), ..source.clone() };
    assert_eq!(size(&unreadable, "50", Kind::Cover), None);
    let no_cache = Source { cache: None, ..source.clone() };
    assert_eq!(size(&no_cache, "50", Kind::Cover), None);
    assert_eq!(size(&no_cache, "60", Kind::Cover), Some((300, 450)));

    fs::remove_file(local_cover).unwrap();
    assert_eq!(size(&source, "60", Kind::Cover), Some((100, 150)));
}

#[test]
fn the_loader_delivers_pictures_and_misses() {
    let sandbox = Sandbox::new("loader");
    sandbox.file("Steam/appcache/librarycache/10/library_600x900.jpg", &jpeg(60, 90));
    let source = Source { steam: vec![sandbox.path("Steam")], cache: None, protection: Protection::none(), download: false };
    let calls = Arc::new(AtomicUsize::new(0));
    let mut loader = Loader::new(source, 2, {
        let calls = calls.clone();
        move || {
            calls.fetch_add(1, AtomicOrdering::SeqCst);
        }
    });
    loader.request("10", Kind::Cover);
    loader.request("20", Kind::Cover);
    assert_eq!(loader.pending(), 2);

    let mut results = Vec::new();
    wait_until(|| {
        results.extend(loader.finished());
        results.len() == 2
    });
    wait_until(|| calls.load(AtomicOrdering::SeqCst) >= 2);
    results.sort_by(|a, b| a.0.cmp(&b.0));

    assert_eq!(results[0].0, "10");
    assert_eq!(results[0].1, Kind::Cover);
    let picture = results[0].2.as_ref().unwrap();
    assert_eq!((picture.width, picture.height), (60, 90));
    assert_eq!(picture.rgba.len(), 60 * 90 * 4);
    assert_eq!(results[1].0, "20");
    assert_eq!(results[1].1, Kind::Cover);
    assert!(results[1].2.is_none());
    assert_eq!(loader.pending(), 0);
    assert!(loader.finished().is_empty());
}
