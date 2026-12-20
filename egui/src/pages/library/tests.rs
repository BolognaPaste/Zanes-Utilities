//! Page tests for the game library, drawn in egui_kittest without a window. Nothing here starts a game, opens a file dialog or uses the
//! network: the launcher is a recorder and art is off.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::accesskit::Role;
use eframe::egui::{self, Key};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use zanes_utilities::library::launch::Launch;
use zanes_utilities::library::scan::Roots;
use zanes_utilities::library::{FILE, Filter, Game, Library, Search, Sort, Store};
use zanes_utilities::protect::Protection;

use super::menus::Dialog;
use super::{ArtMode, Launcher, LibraryPage};
use crate::theme;

/// One Steam game's manifest, as Steam writes it.
const ACF: &[u8] = b"\"AppState\"\n{\n\t\"appid\"\t\t\"620\"\n\t\"name\"\t\t\"Portal 2\"\n\t\"installdir\"\t\t\"Portal 2\"\n\t\"SizeOnDisk\"\t\t\"12884901888\"\n\t\"LastUpdated\"\t\t\"1700000000\"\n}\n";

/// A throwaway folder under the temp folder, removed when the test ends.
struct Sandbox {
    root: PathBuf,
    data: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("zu-library-ui-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        Self { root, data }
    }

    /// Writes a file under the sandbox, creating its folders, and returns its path.
    fn file(&self, parts: &[&str], content: &[u8]) -> PathBuf {
        let path = parts.iter().fold(self.root.clone(), |path, part| path.join(part));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    /// The made-up Steam folder of this sandbox.
    fn steam(&self) -> PathBuf {
        self.root.join("steam")
    }

    /// Saves games into the data folder before the page opens, so the page starts with them (and the Add games panel closed).
    fn seed(&self, games: Vec<Game>) {
        Library::load(&self.data).take_found(&Search::Store(Store::Custom), games);
    }

    /// The page on this sandbox with art off and a launcher that only records.
    fn page(&self) -> (LibraryPage, Record) {
        let roots = Roots { steam: vec![self.steam()], epic: Vec::new() };
        let mut page = LibraryPage::new(&self.data, Protection::none(), roots, ArtMode::Off);
        let seen = record(&mut page);
        (page, seen)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// What the recorder launcher was asked to start.
type Record = Arc<Mutex<Vec<Launch>>>;
/// The library page in a test harness.
type Deck = Harness<'static, LibraryPage>;

/// Swaps the launcher for one that writes down what would have started.
fn record(page: &mut LibraryPage) -> Record {
    let seen: Record = Arc::default();
    let log = Arc::clone(&seen);
    let launcher: Launcher = Arc::new(move |target: &Launch| {
        log.lock().unwrap().push(target.clone());
        Ok(())
    });
    page.launcher = launcher;
    seen
}

/// The whole page in a window-less test harness, drawn the way the app draws it.
fn harness(page: LibraryPage) -> Deck {
    let mut harness =
        Harness::builder().with_size([1100.0, 800.0]).with_accessibility_check(false).with_context_setup(theme::install).build_ui_state(
            |ui, page: &mut LibraryPage| {
                let ctx = ui.ctx().clone();
                page.poll(&ctx);
                page.show(ui);
            },
            page,
        );
    harness.run_steps(3);
    harness
}

/// The Home card's quick launch row in a small harness.
fn home(page: LibraryPage) -> Deck {
    let mut harness =
        Harness::builder().with_size([700.0, 300.0]).with_accessibility_check(false).with_context_setup(theme::install).build_ui_state(
            |ui, page: &mut LibraryPage| {
                let ctx = ui.ctx().clone();
                page.poll(&ctx);
                page.home_preview(ui);
            },
            page,
        );
    harness.run_steps(3);
    harness
}

/// Draws frames until the searches have finished.
fn settle(harness: &mut Deck) {
    let started = Instant::now();
    harness.step();
    while harness.state().busy() {
        assert!(started.elapsed() < Duration::from_secs(5), "the search did not finish");
        std::thread::sleep(Duration::from_millis(5));
        harness.step();
    }
    harness.run_steps(3);
}

/// Draws frames until the launcher has been called `count` times.
fn wait_for(harness: &mut Deck, seen: &Record, count: usize) {
    let started = Instant::now();
    harness.step();
    while seen.lock().unwrap().len() < count {
        assert!(started.elapsed() < Duration::from_secs(5), "the launcher was not called");
        std::thread::sleep(Duration::from_millis(5));
        harness.step();
    }
    harness.run_steps(2);
}

/// The messages showing in the corner.
fn toasts(harness: &Deck) -> Vec<String> {
    harness.state().toasts.texts().into_iter().map(str::to_owned).collect()
}

/// Where a game's tile starts, from the left.
fn tile_left(harness: &Deck, name: &str) -> f32 {
    harness.get_by_role_and_label(Role::Button, name).rect().left()
}

/// Three games: two from Steam and one from Epic.
fn games() -> Vec<Game> {
    vec![
        Game {
            store: Store::Steam,
            id: "s620".into(),
            app: "620".into(),
            name: "Portal 2".into(),
            dir: "Portal 2".into(),
            size: 12_884_901_888,
            upd: 1_700_000_000,
            ..Default::default()
        },
        Game {
            store: Store::Steam,
            id: "s70".into(),
            app: "70".into(),
            name: "Half-Life".into(),
            dir: "Half-Life".into(),
            size: 1_073_741_824,
            upd: 1_600_000_000,
            ..Default::default()
        },
        Game {
            store: Store::Epic,
            id: "eabc123".into(),
            name: "Swift Racer".into(),
            dir: r"C:\Games\SwiftRacer".into(),
            size: 53_687_091_200,
            upd: 0,
            launch: "com.epicgames.launcher://apps/ns%3Aabc123%3ASwift?action=launch&silent=true".into(),
            ..Default::default()
        },
    ]
}

#[test]
fn tiles_show_the_count_and_follow_search_filter_and_sort() {
    let sandbox = Sandbox::new("grid");
    // Seeded before the page opens, so the Add games panel stays closed and the grid is not pushed down.
    sandbox.seed(games());
    let (page, _seen) = sandbox.page();
    let mut harness = harness(page);

    assert!(!harness.state().adding);
    harness.get_by_role_and_label(Role::Button, "Portal 2");
    harness.get_by_role_and_label(Role::Button, "Half-Life");
    harness.get_by_role_and_label(Role::Button, "Swift Racer");
    harness.get_by_label("(3)");

    // Name order is the default.
    assert!(tile_left(&harness, "Half-Life") < tile_left(&harness, "Portal 2"));
    assert!(tile_left(&harness, "Portal 2") < tile_left(&harness, "Swift Racer"));

    harness.state_mut().sort = Sort::Updated;
    harness.run_steps(3);
    assert!(tile_left(&harness, "Portal 2") < tile_left(&harness, "Half-Life"));
    assert!(tile_left(&harness, "Half-Life") < tile_left(&harness, "Swift Racer"));

    harness.state_mut().sort = Sort::Size;
    harness.run_steps(3);
    assert!(tile_left(&harness, "Swift Racer") < tile_left(&harness, "Portal 2"));
    assert!(tile_left(&harness, "Portal 2") < tile_left(&harness, "Half-Life"));
    harness.state_mut().sort = Sort::Name;
    harness.run_steps(3);

    // The search ignores case and the spaces around the words.
    harness.state_mut().query = "  PORT ".into();
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::Button, "Portal 2");
    assert!(harness.query_by_role_and_label(Role::Button, "Half-Life").is_none());
    assert!(harness.query_by_role_and_label(Role::Button, "Swift Racer").is_none());
    harness.get_by_label("(1)");

    harness.state_mut().query = "zzz".into();
    harness.run_steps(3);
    harness.get_by_label("No games match.");
    harness.get_by_label("(0)");
    assert!(harness.query_by_role_and_label(Role::Button, "Portal 2").is_none());
    harness.state_mut().query.clear();
    harness.run_steps(3);

    harness.state_mut().filter = Filter::Store(Store::Epic);
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::Button, "Swift Racer");
    assert!(harness.query_by_role_and_label(Role::Button, "Portal 2").is_none());
    assert!(harness.query_by_role_and_label(Role::Button, "Half-Life").is_none());
    harness.get_by_label("(1)");

    // A filter that no longer exists goes back to All Games.
    harness.state_mut().filter = Filter::Collection("Gone".into());
    harness.run_steps(3);
    assert_eq!(harness.state().filter, Filter::All);
    harness.get_by_label("(3)");
}

#[test]
fn a_favorite_set_from_the_menu_is_saved() {
    let sandbox = Sandbox::new("fav");
    sandbox.seed(games());
    let (page, _seen) = sandbox.page();
    let mut harness = harness(page);

    harness.get_by_role_and_label(Role::Button, "Portal 2").click_secondary();
    harness.run_steps(3);
    harness.get_by_label("Add to Favorites").click();
    harness.run_steps(3);

    assert!(harness.state().library.get("s620").unwrap().fav);
    assert!(Library::load(&sandbox.data).get("s620").unwrap().fav);
    assert!(!harness.state().library.get("s70").unwrap().fav);

    // The entry now offers to take the favorite away.
    harness.get_by_role_and_label(Role::Button, "Portal 2").click_secondary();
    harness.run_steps(3);
    harness.get_by_label("Remove from Favorites");
    assert!(harness.query_by_label("Add to Favorites").is_none());
    harness.key_press(Key::Escape);
    harness.run_steps(3);
}

#[test]
fn properties_opens_and_closes() {
    let sandbox = Sandbox::new("props");
    sandbox.seed(games());
    let (page, _seen) = sandbox.page();
    let mut harness = harness(page);

    harness.get_by_role_and_label(Role::Button, "Portal 2").click_secondary();
    harness.run_steps(3);
    harness.get_by_label("Properties\u{2026}").click();
    harness.run_steps(3);
    assert!(matches!(harness.state().menus.dialog, Some(Dialog::Properties(ref id)) if id == "s620"));
    harness.get_by_label("Properties");
    harness.get_by_label("Steam app ID");
    harness.get_by_label("620");
    harness.get_by_label("12.0 GB");

    harness.get_by_role_and_label(Role::Button, "Close").click();
    harness.run_steps(3);
    assert!(harness.state().menus.dialog.is_none());
    assert!(harness.query_by_label("Steam app ID").is_none());

    // Escape closes it too.
    harness.state_mut().open_dialog(Dialog::Properties("s620".into()));
    harness.run_steps(3);
    harness.get_by_label("Steam app ID");
    harness.key_press(Key::Escape);
    harness.run_steps(3);
    assert!(harness.state().menus.dialog.is_none());
    assert!(harness.query_by_label("Steam app ID").is_none());
}

#[test]
fn clear_library_needs_a_second_click_and_hides_the_found_games() {
    let sandbox = Sandbox::new("clear");
    sandbox.seed(games());
    let (page, _seen) = sandbox.page();
    let mut harness = harness(page);

    harness.get_by_label("Clear library").click();
    harness.run_steps(3);
    harness.get_by_label("Click again to confirm");
    assert!(harness.query_by_label("Clear library").is_none());
    assert_eq!(harness.state().library.games.len(), 3);

    // The 4 s limit is passed by setting the moment by hand, so the test does not wait.
    harness.state_mut().clear_armed_until = Some(Instant::now());
    harness.run_steps(3);
    harness.get_by_label("Clear library");
    assert_eq!(harness.state().library.games.len(), 3);

    harness.get_by_label("Clear library").click();
    harness.run_steps(3);
    harness.get_by_label("Click again to confirm").click();
    harness.run_steps(3);
    harness.get_by_label("No games loaded");
    assert!(harness.query_by_label("Clear library").is_none());
    assert!(harness.query_by_label("Click again to confirm").is_none());
    assert!(harness.state().library.games.is_empty());

    assert_eq!(fs::read_to_string(sandbox.data.join(FILE)).unwrap(), "[]");
    let mut hidden = Library::load(&sandbox.data).folders.hidden;
    hidden.sort();
    assert_eq!(hidden, ["eabc123", "s620", "s70"]);
}

#[test]
fn play_from_the_menu_and_enter_go_to_the_launcher() {
    let sandbox = Sandbox::new("play");
    sandbox.seed(games());
    let (page, seen) = sandbox.page();
    let mut harness = harness(page);

    harness.get_by_role_and_label(Role::Button, "Portal 2").click_secondary();
    harness.run_steps(3);
    harness.get_by_label("Play").click();
    harness.run_steps(3);
    wait_for(&mut harness, &seen, 1);
    assert_eq!(*seen.lock().unwrap(), vec![Launch::Url("steam://run/620".into())]);
    assert!(toasts(&harness).iter().any(|text| text == "Starting Portal 2"));

    harness.get_by_role_and_label(Role::Button, "Portal 2").focus();
    harness.run_steps(2);
    assert!(harness.get_by_role_and_label(Role::Button, "Portal 2").is_focused());
    harness.key_press(Key::Enter);
    harness.run_steps(2);
    wait_for(&mut harness, &seen, 2);
    // Enter plays once, not twice.
    harness.run_steps(5);
    assert_eq!(*seen.lock().unwrap(), vec![Launch::Url("steam://run/620".into()), Launch::Url("steam://run/620".into())]);
}

#[test]
fn a_search_finds_games_turns_the_store_on_and_queues_once() {
    let sandbox = Sandbox::new("search");
    sandbox.file(&["steam", "steamapps", "appmanifest_620.acf"], ACF);
    let (page, _seen) = sandbox.page();
    let mut harness = harness(page);
    // An empty library opens the Add games panel.
    assert!(harness.state().adding);
    let ctx = harness.ctx.clone();

    // The same search asked for twice runs once.
    harness.state_mut().search(&ctx, Search::Store(Store::Steam));
    harness.state_mut().search(&ctx, Search::Store(Store::Steam));
    assert!(harness.state().busy());
    assert!(harness.state().queue.is_empty());
    settle(&mut harness);
    harness.get_by_role_and_label(Role::Button, "Portal 2");
    assert!(harness.state().library.folders.steam);
    assert_eq!(harness.state().note, "Found 1 Steam game in 1 folder.");
    harness.get_by_label("Found 1 Steam game in 1 folder.");
    assert!(toasts(&harness).iter().any(|text| text == "Found 1 Steam game"));
    let saved = Library::load(&sandbox.data);
    assert!(saved.folders.steam);
    assert_eq!(saved.games.len(), 1);

    // A second search waits behind the first one, and a repeat of it is ignored.
    harness.state_mut().search(&ctx, Search::Store(Store::Steam));
    harness.state_mut().search(&ctx, Search::Store(Store::Epic));
    harness.state_mut().search(&ctx, Search::Store(Store::Epic));
    assert_eq!(harness.state().queue.len(), 1);
    assert_eq!(harness.state().queue[0], Search::Store(Store::Epic));
    settle(&mut harness);
    assert_eq!(
        harness.state().note,
        "No Epic games found on this PC. If they are in another folder, use \"Add another Epic folder\u{2026}\"."
    );
    assert!(!harness.state().library.folders.epic);
    assert_eq!(harness.state().library.games.len(), 1);

    // A removed game stays out of the quiet search that runs whenever the page is opened.
    harness.state_mut().library.remove("s620");
    harness.state_mut().rescan(&ctx);
    settle(&mut harness);
    assert!(harness.state().library.games.is_empty());
    assert!(harness.query_by_role_and_label(Role::Button, "Portal 2").is_none());
    assert_eq!(harness.state().library.folders.hidden, ["s620"]);

    // Searching for it on purpose brings it back.
    harness.state_mut().search(&ctx, Search::Store(Store::Steam));
    settle(&mut harness);
    harness.get_by_role_and_label(Role::Button, "Portal 2");
    assert!(harness.state().library.folders.hidden.is_empty());
}

#[test]
fn a_new_collection_is_named_in_its_dialog() {
    let sandbox = Sandbox::new("collection");
    sandbox.seed(games());
    let (page, _seen) = sandbox.page();
    let mut harness = harness(page);

    harness.state_mut().open_dialog(Dialog::NewCollection { id: "s620".into(), name: String::new() });
    harness.run_steps(3);
    harness.get_by_label("New collection");
    // The dialog put the keyboard in its field.
    harness.event(egui::Event::Text("Puzzle".to_owned()));
    harness.run_steps(3);
    assert!(matches!(harness.state().menus.dialog, Some(Dialog::NewCollection { ref name, .. }) if name == "Puzzle"));

    harness.get_by_role_and_label(Role::Button, "Create").click();
    harness.run_steps(3);
    assert!(harness.state().menus.dialog.is_none());
    assert_eq!(harness.state().library.get("s620").unwrap().cols, ["Puzzle"]);
    assert_eq!(Library::load(&sandbox.data).get("s620").unwrap().cols, ["Puzzle"]);

    // Cancel leaves the game as it was.
    harness.state_mut().open_dialog(Dialog::NewCollection { id: "s70".into(), name: String::new() });
    harness.run_steps(3);
    harness.event(egui::Event::Text("Racing".to_owned()));
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::Button, "Cancel").click();
    harness.run_steps(3);
    assert!(harness.state().menus.dialog.is_none());
    assert!(harness.state().library.get("s70").unwrap().cols.is_empty());
}

#[test]
fn picked_exe_files_are_named_and_added() {
    let sandbox = Sandbox::new("exes");
    let exe = sandbox.file(&["games", "My_Game_v1.2.exe"], b"");
    let txt = sandbox.file(&["games", "readme.txt"], b"hi");
    let (page, _seen) = sandbox.page();
    let mut harness = harness(page);

    // A file that is not a program opens nothing.
    harness.state_mut().add_exes(vec![txt.clone()]);
    harness.run_steps(3);
    assert!(harness.state().menus.dialog.is_none());
    assert!(harness.state().note.is_empty());

    harness.state_mut().add_exes(vec![exe.clone(), txt.clone(), exe.clone()]);
    harness.run_steps(3);
    harness.get_by_label("Name each game as you want it to appear in the library.");
    harness.get_by_label(&exe.display().to_string());
    assert!(harness.query_by_label(&txt.display().to_string()).is_none());
    if let Some(Dialog::AddExes(rows)) = &harness.state().menus.dialog {
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "My Game");
        assert_eq!(rows[0].path, exe);
    } else {
        panic!("the Add games dialog is not open");
    }

    harness.get_by_role_and_label(Role::Button, "Add 1 game").click();
    harness.run_steps(3);
    assert!(harness.state().menus.dialog.is_none());
    let library = &harness.state().library;
    assert_eq!(library.games.len(), 1);
    let game = &library.games[0];
    assert_eq!(game.store, Store::Custom);
    assert_eq!(game.name, "My Game");
    assert_eq!(game.id, format!("x:{}", exe.to_string_lossy().to_lowercase()));
    assert_eq!(game.path, exe.to_string_lossy());
    assert_eq!(game.exe, "My_Game_v1.2.exe");
    assert!(game.upd > 0);
    assert!(toasts(&harness).iter().any(|text| text == "Added 1 game"));
    assert_eq!(harness.state().note, "Added 1 game to the library.");
    harness.get_by_role_and_label(Role::Button, "My Game");
    let saved = Library::load(&sandbox.data);
    assert_eq!(saved.games.len(), 1);
    assert_eq!(saved.games[0], harness.state().library.games[0]);
}

#[test]
fn picked_files_and_folders_are_used_without_a_dialog() {
    let sandbox = Sandbox::new("picked");
    sandbox.file(&["steam", "steamapps", "appmanifest_620.acf"], ACF);
    let exe = sandbox.file(&["old", "Old.exe"], b"");
    let txt = sandbox.file(&["old", "notes.txt"], b"x");
    sandbox.seed(vec![Game { store: Store::Custom, id: "x:old".into(), name: "Old Game".into(), ..Default::default() }]);
    let (page, seen) = sandbox.page();
    let mut harness = harness(page);
    let ctx = harness.ctx.clone();

    // A file that is not a program is refused.
    harness.state_mut().executable_picked(&ctx, "x:old", txt, true);
    harness.run_steps(3);
    assert!(toasts(&harness).iter().any(|text| text == "Choose a .exe file."));
    assert!(harness.state().library.get("x:old").unwrap().path.is_empty());
    assert!(seen.lock().unwrap().is_empty());

    harness.state_mut().executable_picked(&ctx, "x:old", exe.clone(), true);
    wait_for(&mut harness, &seen, 1);
    let game = harness.state().library.get("x:old").unwrap();
    assert_eq!(game.path, exe.to_string_lossy());
    assert_eq!(game.exe, "Old.exe");
    assert_eq!(game.dir, exe.parent().unwrap().to_string_lossy());
    assert_eq!(*seen.lock().unwrap(), vec![Launch::Exe(exe.clone())]);
    assert!(toasts(&harness).iter().any(|text| text == "Starting Old Game"));

    // A picked folder is searched, and remembered, but a folder does not turn the whole store on.
    harness.state_mut().folder_picked(&ctx, Store::Steam, sandbox.steam());
    settle(&mut harness);
    harness.get_by_role_and_label(Role::Button, "Portal 2");
    let folders = &harness.state().library.folders;
    assert_eq!(folders.steam_dirs, vec![sandbox.steam().to_string_lossy().into_owned()]);
    assert!(!folders.steam);
    assert_eq!(harness.state().note, "Found 1 Steam game in 1 folder.");
}

#[test]
fn home_quick_launch_plays_a_favorite() {
    let sandbox = Sandbox::new("home");
    let mut favorite = games();
    favorite[0].fav = true;
    sandbox.seed(favorite);
    let (page, seen) = sandbox.page();
    let mut harness = home(page);
    harness.get_by_role_and_label(Role::Button, "Play Portal 2").click();
    harness.run_steps(3);
    wait_for(&mut harness, &seen, 1);
    assert_eq!(*seen.lock().unwrap(), vec![Launch::Url("steam://run/620".into())]);
    assert!(toasts(&harness).iter().any(|text| text == "Starting Portal 2"));
    assert!(harness.query_by_role_and_label(Role::Button, "Play Half-Life").is_none());

    let sandbox = Sandbox::new("home-nofav");
    sandbox.seed(games());
    let (page, _seen) = sandbox.page();
    let harness = home(page);
    harness.get_by_label("No favorites yet. Right-click a game in the library and choose Add to Favorites.");

    let sandbox = Sandbox::new("home-empty");
    let (page, _seen) = sandbox.page();
    let harness = home(page);
    harness.get_by_label("No games yet. Add your games in the Game library.");
}
