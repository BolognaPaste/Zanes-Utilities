//! The game library's right-click menu, the "Add games" panel, its file pickers and dialogs (Properties, New collection, Add games).
//! Ported from app.js (openMenu, act, props, addExes).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use eframe::egui::{
    self, Align, Button, CornerRadius, FontId, Grid, Id, Image, Key, Label, Layout, Modal, RichText, ScrollArea, TextEdit, Ui, vec2,
};
use zanes_utilities::history;
use zanes_utilities::library::launch::{self, Launch};
use zanes_utilities::library::{self, Game, Search, Store, art, scan};

use super::LibraryPage;
use crate::pages::dialog::{Paths, Pending};
use crate::theme;

const INTRO: &str = "Find your Steam and Epic games once and the library finds them again from then on, re-checking every time you open this page. Nothing is uploaded; files are read on this PC.";
const HELP: &str = r#"Steam is found through Windows, and every Steam library it lists is searched, on any drive. Epic games are read from C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests. If you keep games in another folder, use "Add another Steam folder" or "Add another Epic folder". Games you remove stay out of the library until you search again. Play starts a game through Steam or the Epic Games Launcher, which must be installed and signed in."#;
const OTHER_GAMES: &str = "Other games: add a game yourself by choosing its .exe file (you can pick several at once). Nothing is scanned or re-checked; the library only lists the files you add. Play starts the .exe from its own folder.";

/// The right-click menu's dialogs and the file picker that is open.
#[derive(Default)]
pub(super) struct Menus {
    /// The dialog that is open.
    pub(super) dialog: Option<Dialog>,
    /// The file picker that is open, and what its answer is for.
    picking: Option<(Pick, Paths)>,
    /// Put the keyboard in the dialog's first field (or its Close button) on its next frame.
    focus: bool,
}

/// A dialog of the Game library page.
pub(super) enum Dialog {
    /// The Properties dialog for this game id.
    Properties(String),
    /// "New collection" for this game id, with the name typed so far.
    NewCollection { id: String, name: String },
    /// Naming the .exe files that were just picked.
    AddExes(Vec<ExeRow>),
}

/// One .exe file that is about to be added, with the name it will get.
pub(super) struct ExeRow {
    /// The program.
    pub(super) path: PathBuf,
    /// The name typed for it.
    pub(super) name: String,
    /// The file's modified time in unix seconds, or 0.
    pub(super) upd: i64,
}

/// What a file picker was opened for.
enum Pick {
    /// A folder to search for the store's games.
    Folder(Store),
    /// Programs to add as games.
    Exes,
    /// The program of one game that was added by hand, and whether to play it afterwards.
    Executable { id: String, then_play: bool },
}

/// "" for one, "s" for any other number.
fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// True for a file that ends in ".exe". A file named just ".exe" has no extension and is rejected, so a game never gets an empty name.
fn is_exe(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

/// A file's modified time in unix seconds, or 0 when it cannot be read (Electron: Math.round(mtimeMs / 1000)).
fn modified_secs(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs_f64().round() as i64)
}

/// The text of the menu entry that copies the game's location.
fn copy_label(store: Store) -> &'static str {
    match store {
        Store::Steam => "Copy install folder name",
        Store::Custom => "Copy executable path",
        Store::Epic => "Copy install path",
    }
}

/// What that menu entry copies (app.js act('copy')).
fn copy_value(game: &Game) -> String {
    match game.store {
        Store::Custom if !game.path.is_empty() => game.path.clone(),
        Store::Custom if !game.exe.is_empty() => game.exe.replace('/', "\\"),
        _ => game.dir.clone(),
    }
}

/// The rows of the Properties dialog.
fn properties(game: &Game) -> Vec<(&'static str, String)> {
    let mut rows = vec![("Name", game.name.clone()), ("Store", game.store.title().to_owned())];
    if !game.app.is_empty() {
        rows.push(("Steam app ID", game.app.clone()));
    }
    if !game.exe.is_empty() {
        rows.push(("Main executable", game.exe.replace('/', "\\")));
    }
    rows.push(("Install folder", if game.dir.is_empty() { "-".to_owned() } else { game.dir.clone() }));
    let size = library::size_text(game.size);
    rows.push(("Size on disk", if size.is_empty() { "-".to_owned() } else { size }));
    if game.upd > 0 {
        // A junk huge value must not overflow.
        let updated = history::local_time(game.upd.saturating_mul(1000));
        if !updated.is_empty() {
            rows.push(("Last updated", updated));
        }
    }
    if !game.ver.is_empty() {
        rows.push(("Version", game.ver.clone()));
    }
    rows.push(("Collections", if game.cols.is_empty() { "None".to_owned() } else { game.cols.join(", ") }));
    rows.push(("Favorite", if game.fav { "Yes" } else { "No" }.to_owned()));
    rows
}

/// Opens a file dialog on its own thread. Every picker of this page goes through here.
fn open_picker(ctx: &egui::Context, show: impl FnOnce(rfd::FileDialog) -> Option<Vec<PathBuf>> + Send + 'static) -> Paths {
    // Tests never show a real dialog; theirs answers "cancelled" at once.
    Pending::open(ctx, move |dialog| if cfg!(test) { None } else { show(dialog) })
}

impl LibraryPage {
    /// Opens a dialog and puts the keyboard in it.
    pub(super) fn open_dialog(&mut self, dialog: Dialog) {
        self.menus.dialog = Some(dialog);
        self.menus.focus = true;
    }

    /// True while one of the library's dialogs is open.
    pub(super) fn dialog_open(&self) -> bool {
        self.menus.dialog.is_some()
    }

    /// Offers the picked programs for naming. Files that are not .exe files, and the same file twice, are left out.
    pub(super) fn add_exes(&mut self, paths: Vec<PathBuf>) {
        let mut seen = HashSet::new();
        let rows: Vec<ExeRow> = paths
            .into_iter()
            .filter(|path| is_exe(path) && seen.insert(path.to_string_lossy().to_lowercase()))
            .map(|path| ExeRow { name: library::default_name(&path), upd: modified_secs(&path), path })
            .collect();
        if rows.is_empty() {
            self.note.clear();
        } else {
            self.open_dialog(Dialog::AddExes(rows));
        }
    }

    /// Takes the program picked for a game added by hand, and plays the game when asked to.
    pub(super) fn executable_picked(&mut self, ctx: &egui::Context, id: &str, path: PathBuf, then_play: bool) {
        if !is_exe(&path) {
            self.toasts.add("Choose a .exe file.", false);
            return;
        }
        // Play only when the program was set: a game that is gone, or not added by hand, must not come back to the picker.
        if self.library.set_executable(id, &path) && then_play {
            self.play(ctx, id);
        }
    }

    /// Searches the folder that was picked.
    pub(super) fn folder_picked(&mut self, ctx: &egui::Context, store: Store, dir: PathBuf) {
        self.search(ctx, Search::Folder(store, dir));
    }

    /// Asks for the .exe of a game that was added by hand, then plays it if `then_play`.
    pub(super) fn pick_executable(&mut self, ctx: &egui::Context, id: &str, then_play: bool) {
        if self.menus.picking.is_some() {
            return;
        }
        let pending = open_picker(ctx, |dialog| {
            dialog.set_title("Set executable path").add_filter("Programs", &["exe"]).pick_file().map(|p| vec![p])
        });
        self.menus.picking = Some((Pick::Executable { id: id.to_owned(), then_play }, pending));
    }

    /// Asks for a folder to search for one store's games.
    fn pick_folder(&mut self, ctx: &egui::Context, store: Store) {
        if self.menus.picking.is_some() {
            return;
        }
        let (hint, title) = match store {
            Store::Epic => (scan::EPIC_HINT, "Choose the Epic manifests folder"),
            _ => (scan::STEAM_HINT, "Choose a Steam library folder"),
        };
        self.note = format!("Choose your {} folder: {hint}", store.key());
        let pending = open_picker(ctx, move |dialog| dialog.set_title(title).pick_folder().map(|dir| vec![dir]));
        self.menus.picking = Some((Pick::Folder(store), pending));
    }

    /// Asks for game programs to add.
    fn pick_exes(&mut self, ctx: &egui::Context) {
        if self.menus.picking.is_some() {
            return;
        }
        let pending = open_picker(ctx, |dialog| dialog.set_title("Add game .exe files").add_filter("Programs", &["exe"]).pick_files());
        self.menus.picking = Some((Pick::Exes, pending));
    }

    /// Acts on what a file picker answered. An empty answer means it was cancelled.
    fn picked(&mut self, ctx: &egui::Context, pick: Pick, paths: Vec<PathBuf>) {
        let first = paths.first().cloned();
        match pick {
            Pick::Folder(store) => match first {
                Some(dir) => self.folder_picked(ctx, store, dir),
                // Electron clears the note when the picker is cancelled.
                None => self.note.clear(),
            },
            Pick::Exes => self.add_exes(paths),
            Pick::Executable { id, then_play } => {
                if let Some(path) = first {
                    self.executable_picked(ctx, &id, path, then_play);
                }
            }
        }
    }

    /// Adds the named programs to the library and says so.
    fn add_rows(&mut self, rows: Vec<ExeRow>) {
        let games: Vec<Game> = rows.iter().map(|row| library::exe_game(&row.path, &row.name, row.upd)).collect();
        let n = games.len();
        if n == 0 {
            return;
        }
        // Searching for Custom games remembers nothing; the games are only merged in.
        self.library.take_found(&Search::Store(Store::Custom), games);
        let added = format!("Added {n} game{}", plural(n));
        self.note = format!("{added} to the library.");
        self.toasts.add(added, true);
    }

    /// The right-click menu of one tile.
    pub(super) fn tile_menu(&mut self, ctx: &egui::Context, response: &egui::Response, id: &str) {
        if !response.context_menu_opened() && !response.secondary_clicked() {
            return;
        }
        let Some(game) = self.library.get(id).cloned() else { return };
        let others: Vec<String> = library::collections(&self.library.games).into_iter().filter(|name| !game.cols.contains(name)).collect();
        response.context_menu(|ui| self.menu_items(ui, ctx, &game, &others));
    }

    /// The entries of the right-click menu, in the order and wording of the Electron app.
    fn menu_items(&mut self, ui: &mut Ui, ctx: &egui::Context, game: &Game, others: &[String]) {
        let id = game.id.as_str();
        ui.set_min_width(200.0);
        let playable = launch::play_target(game).is_some() || game.store == Store::Custom;
        // No "▶" in front: neither Segoe UI nor egui's built-in fonts have it, so it would be drawn as an empty box.
        if ui.add_enabled(playable, Button::new("Play")).clicked() {
            self.play(ctx, id);
            ui.close();
        }
        if ui.button(if game.fav { "Remove from Favorites" } else { "Add to Favorites" }).clicked() {
            self.library.set_favorite(id, !game.fav);
            ui.close();
        }
        ui.menu_button("Add to", |ui| {
            for name in others {
                if ui.button(name.as_str()).clicked() {
                    self.library.add_to_collection(id, name);
                    ui.close();
                }
            }
            if ui.button("New collection\u{2026}").clicked() {
                self.open_dialog(Dialog::NewCollection { id: id.to_owned(), name: String::new() });
                ui.close();
            }
        });
        ui.menu_button("Remove from", |ui| {
            if game.cols.is_empty() {
                ui.add_enabled(false, Button::new("Not in any collection"));
            }
            for name in &game.cols {
                if ui.button(name.as_str()).clicked() {
                    self.library.remove_from_collection(id, name);
                    ui.close();
                }
            }
        });
        ui.menu_button("Manage", |ui| {
            if ui.button(copy_label(game.store)).clicked() {
                ctx.copy_text(copy_value(game));
                self.toasts.add("Copied", true);
                ui.close();
            }
            if game.store == Store::Custom && ui.button("Set executable path\u{2026}").clicked() {
                self.pick_executable(ctx, id, false);
                ui.close();
            }
            if !game.app.is_empty() {
                if ui.button("Open Steam store page").clicked() {
                    self.launch(ctx, Launch::Url(launch::store_page_url(&game.app)), "Could not open the Steam store page.".to_owned());
                    ui.close();
                }
                if ui.button("Uninstall\u{2026}").clicked() {
                    self.launch(ctx, Launch::Url(launch::uninstall_url(&game.app)), "Could not open Steam.".to_owned());
                    ui.close();
                }
            }
            if ui.button("Remove from this library").clicked() {
                self.library.remove(id);
                ui.close();
            }
        });
        ui.separator();
        if ui.button("Properties\u{2026}").clicked() {
            self.open_dialog(Dialog::Properties(id.to_owned()));
            ui.close();
        }
    }

    /// The buttons and help text of the Add games panel. The note under it is drawn by the page.
    pub(super) fn add_games_panel(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let idle = !self.searching() && self.menus.picking.is_none();
        ui.add(Label::new(RichText::new(INTRO).size(13.5)).wrap());
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(idle, theme::primary_button("Find Steam games").min_size(vec2(0.0, 32.0))).clicked() {
                self.search(&ctx, Search::Store(Store::Steam));
            }
            if ui.add_enabled(idle, theme::primary_button("Find Epic games").min_size(vec2(0.0, 32.0))).clicked() {
                self.search(&ctx, Search::Store(Store::Epic));
            }
        });
        ui.horizontal_wrapped(|ui| {
            for store in [Store::Steam, Store::Epic] {
                let button = Button::new(format!("Add another {} folder\u{2026}", store.key())).min_size(vec2(0.0, 32.0));
                if ui.add_enabled(idle, button).clicked() {
                    self.pick_folder(&ctx, store);
                }
            }
            if ui.add_enabled(idle, Button::new("Forget saved folders").min_size(vec2(0.0, 32.0))).clicked() {
                self.library.forget_folders();
                self.note = "Saved folders cleared.".to_owned();
            }
        });
        ui.add_space(6.0);
        ui.add(Label::new(theme::muted(HELP).size(12.5)).wrap());
        ui.add(Label::new(theme::muted(OTHER_GAMES).size(12.5)).wrap());
        if ui.add_enabled(idle, theme::primary_button("Add game .exe files\u{2026}").min_size(vec2(0.0, 32.0))).clicked() {
            self.pick_exes(&ctx);
        }
    }

    /// The open dialog, and the answers of the file pickers.
    pub(super) fn show_dialogs(&mut self, ctx: &egui::Context) {
        // A picker that was cancelled, or cancelled by the app lock, answers "nothing picked".
        if let Some(answer) = self.menus.picking.as_ref().and_then(|(_, pending)| pending.poll())
            && let Some((pick, _)) = self.menus.picking.take()
        {
            self.picked(ctx, pick, answer.unwrap_or_default());
        }
        let Some(dialog) = self.menus.dialog.take() else { return };
        let focus = std::mem::take(&mut self.menus.focus);
        let still_open = match dialog {
            Dialog::Properties(id) => self.properties_dialog(ctx, id, focus),
            Dialog::NewCollection { id, name } => self.collection_dialog(ctx, id, name, focus),
            Dialog::AddExes(rows) => self.exes_dialog(ctx, rows, focus),
        };
        // A dialog opened while this one was drawn takes its place.
        if self.menus.dialog.is_none() {
            self.menus.dialog = still_open;
        }
    }

    /// The Properties dialog. It closes when the game is gone.
    fn properties_dialog(&mut self, ctx: &egui::Context, id: String, focus: bool) -> Option<Dialog> {
        let game = self.library.get(&id)?.clone();
        let header = self.covers.get(ctx, &game.app, art::Kind::Header);
        let rows = properties(&game);
        let mut close = false;
        let modal = Modal::new(Id::unique("library-properties")).frame(theme::card().fill(theme::pal().window)).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new("Properties").font(FontId::new(20.0, theme::display())));
            ui.add_space(6.0);
            if let Some(picture) = header {
                let radius = CornerRadius::same(theme::pal().radius_inset);
                ui.add(Image::from_texture(picture).max_width(ui.available_width()).corner_radius(radius));
                ui.add_space(6.0);
            }
            Grid::new("library-properties-grid").num_columns(2).spacing(vec2(18.0, 6.0)).max_col_width(300.0).show(ui, |ui| {
                for (key, value) in &rows {
                    ui.label(theme::muted(*key).size(13.0));
                    ui.add(Label::new(RichText::new(value).size(13.5)).wrap().selectable(true));
                    ui.end_row();
                }
            });
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = ui.add(Button::new("Close").min_size(vec2(100.0, 34.0)));
                if focus {
                    button.request_focus();
                }
                close = button.clicked();
            });
        });
        if close || modal.should_close() { None } else { Some(Dialog::Properties(id)) }
    }

    /// The "New collection" dialog. It closes when the game is gone.
    fn collection_dialog(&mut self, ctx: &egui::Context, id: String, mut name: String, focus: bool) -> Option<Dialog> {
        self.library.get(&id)?;
        let (mut create, mut cancel) = (false, false);
        let modal = Modal::new(Id::unique("library-collection")).frame(theme::card().fill(theme::pal().window)).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new("New collection").font(FontId::new(20.0, theme::display())));
            ui.add_space(6.0);
            let field = ui.add(TextEdit::singleline(&mut name).hint_text("Collection name").char_limit(40).desired_width(f32::INFINITY));
            if focus {
                field.request_focus();
            }
            create = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                create |= ui.add(theme::primary_button("Create").min_size(vec2(100.0, 34.0))).clicked();
                cancel = ui.add(Button::new("Cancel").min_size(vec2(100.0, 34.0))).clicked();
            });
        });
        if create {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                self.library.add_to_collection(&id, trimmed);
                return None;
            }
            // An empty name: stay open, with the keyboard back in the field.
            self.menus.focus = true;
        } else if cancel || modal.should_close() {
            return None;
        }
        Some(Dialog::NewCollection { id, name })
    }

    /// The dialog that names the programs about to be added.
    fn exes_dialog(&mut self, ctx: &egui::Context, mut rows: Vec<ExeRow>, focus: bool) -> Option<Dialog> {
        if rows.is_empty() {
            return None;
        }
        let n = rows.len();
        let max_height = ctx.content_rect().height() * 0.5;
        let (mut add, mut cancel) = (false, false);
        let modal = Modal::new(Id::unique("library-exes")).frame(theme::card().fill(theme::pal().window)).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new("Add games").font(FontId::new(20.0, theme::display())));
            ui.add_space(6.0);
            ui.label(theme::muted("Name each game as you want it to appear in the library.").size(13.0));
            ui.add_space(4.0);
            ScrollArea::vertical().id_salt("library-exes").max_height(max_height).auto_shrink([false, true]).show(ui, |ui| {
                for (i, row) in rows.iter_mut().enumerate() {
                    ui.add(Label::new(theme::muted(row.path.display().to_string()).size(12.5)).wrap());
                    let edit =
                        TextEdit::singleline(&mut row.name).id_salt(("library-exe-name", i)).char_limit(80).desired_width(f32::INFINITY);
                    let field = ui.add(edit);
                    if focus && i == 0 {
                        field.request_focus();
                    }
                    add |= field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                }
            });
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                add |= ui.add(theme::primary_button(&format!("Add {n} game{}", plural(n))).min_size(vec2(130.0, 34.0))).clicked();
                cancel = ui.add(Button::new("Cancel").min_size(vec2(100.0, 34.0))).clicked();
            });
        });
        if add {
            self.add_rows(rows);
            None
        } else if cancel || modal.should_close() {
            None
        } else {
            Some(Dialog::AddExes(rows))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use zanes_utilities::library::Library;
    use zanes_utilities::library::scan::Roots;
    use zanes_utilities::protect::Protection;

    use super::*;
    use crate::pages::library::ArtMode;

    /// A throwaway folder under the temp folder, removed when the test ends.
    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("zu-library-menus-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn page(sandbox: &Sandbox) -> LibraryPage {
        LibraryPage::new(&sandbox.0, Protection::none(), Roots::default(), ArtMode::Off)
    }

    #[test]
    fn only_exe_files_are_offered_once_each() {
        let sandbox = Sandbox::new("exes");
        let mut page = page(&sandbox);
        let exe = sandbox.0.join("My_Game_v1.2.exe");
        fs::write(&exe, b"").unwrap();
        page.add_exes(vec![exe.clone(), sandbox.0.join("MY_GAME_V1.2.EXE"), sandbox.0.join("readme.txt"), sandbox.0.join(".exe")]);
        let Some(Dialog::AddExes(rows)) = &page.menus.dialog else { panic!("the naming dialog should be open") };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, exe);
        assert_eq!(rows[0].name, "My Game");
        assert!(rows[0].upd > 0);
        assert!(page.dialog_open());

        page.menus.dialog = None;
        page.note = "old".into();
        page.add_exes(vec![sandbox.0.join("readme.txt")]);
        assert!(page.menus.dialog.is_none());
        assert_eq!(page.note, "");
    }

    #[test]
    fn added_games_are_merged_and_announced() {
        let sandbox = Sandbox::new("added");
        let mut page = page(&sandbox);
        page.add_rows(vec![ExeRow { path: PathBuf::from(r"C:\Games\Space\space_game.exe"), name: "  Space Game ".into(), upd: 5 }]);
        let game = page.library.get(r"x:c:\games\space\space_game.exe").expect("the game was added");
        assert_eq!(game.store, Store::Custom);
        assert_eq!(game.name, "Space Game");
        assert_eq!(game.path, r"C:\Games\Space\space_game.exe");
        assert_eq!(game.exe, "space_game.exe");
        assert_eq!(game.dir, r"C:\Games\Space");
        assert_eq!(game.upd, 5);
        assert_eq!(page.toasts.texts(), vec!["Added 1 game"]);
        assert_eq!(page.note, "Added 1 game to the library.");
        assert_eq!(Library::load(&sandbox.0).games.len(), 1);
    }

    #[test]
    fn a_picked_executable_must_be_an_exe() {
        let sandbox = Sandbox::new("picked");
        let mut page = page(&sandbox);
        let old = library::exe_game(Path::new(r"C:\Games\Old\old.exe"), "Old", 0);
        let id = old.id.clone();
        page.library.take_found(&Search::Store(Store::Custom), vec![old]);
        let ctx = egui::Context::default();

        page.executable_picked(&ctx, &id, PathBuf::from(r"C:\Games\New\notes.txt"), false);
        assert_eq!(page.toasts.texts(), vec!["Choose a .exe file."]);
        assert_eq!(page.library.get(&id).unwrap().path, r"C:\Games\Old\old.exe");

        page.executable_picked(&ctx, &id, PathBuf::from(r"C:\Games\New\New.EXE"), false);
        let game = page.library.get(&id).unwrap();
        assert_eq!(game.path, r"C:\Games\New\New.EXE");
        assert_eq!(game.exe, "New.EXE");
        assert_eq!(game.dir, r"C:\Games\New");
        assert_eq!(game.id, id);
    }

    #[test]
    fn copy_and_properties_follow_the_store() {
        assert_eq!(copy_label(Store::Steam), "Copy install folder name");
        assert_eq!(copy_label(Store::Custom), "Copy executable path");
        assert_eq!(copy_label(Store::Epic), "Copy install path");

        let steam = Game { store: Store::Steam, dir: "Portal 2".into(), ..Default::default() };
        assert_eq!(copy_value(&steam), "Portal 2");
        let custom = Game {
            store: Store::Custom,
            path: r"C:\Games\a.exe".into(),
            exe: "a.exe".into(),
            dir: r"C:\Games".into(),
            ..Default::default()
        };
        assert_eq!(copy_value(&custom), r"C:\Games\a.exe");
        let exe_only = Game { store: Store::Custom, exe: "bin/game.exe".into(), dir: "x".into(), ..Default::default() };
        assert_eq!(copy_value(&exe_only), r"bin\game.exe");
        let neither = Game { store: Store::Custom, dir: r"D:\Stuff".into(), ..Default::default() };
        assert_eq!(copy_value(&neither), r"D:\Stuff");

        let portal = Game {
            store: Store::Steam,
            id: "s620".into(),
            app: "620".into(),
            name: "Portal 2".into(),
            dir: "Portal 2".into(),
            size: 12_884_901_888,
            fav: true,
            cols: vec!["Puzzle".into()],
            ..Default::default()
        };
        let expected = [
            ("Name", "Portal 2"),
            ("Store", "Steam"),
            ("Steam app ID", "620"),
            ("Install folder", "Portal 2"),
            ("Size on disk", "12.0 GB"),
            ("Collections", "Puzzle"),
            ("Favorite", "Yes"),
        ];
        let expected: Vec<(&str, String)> = expected.iter().map(|(key, value)| (*key, (*value).to_owned())).collect();
        assert_eq!(properties(&portal), expected);

        let epic = Game { store: Store::Epic, name: "Epic".into(), upd: 1_700_000_000, ver: "1.0".into(), ..Default::default() };
        let rows = properties(&epic);
        assert!(rows.iter().any(|(key, _)| *key == "Last updated"));
        assert!(rows.contains(&("Version", "1.0".to_owned())));

        let bare = Game { store: Store::Custom, name: "Bare".into(), ..Default::default() };
        let rows = properties(&bare);
        assert!(rows.contains(&("Install folder", "-".to_owned())));
        assert!(rows.contains(&("Size on disk", "-".to_owned())));
        assert!(rows.contains(&("Collections", "None".to_owned())));
        assert!(rows.contains(&("Favorite", "No".to_owned())));

        assert!(is_exe(Path::new("a.EXE")));
        assert!(!is_exe(Path::new("a.exe.txt")));
        assert!(!is_exe(Path::new("a")));
        assert!(!is_exe(Path::new(".exe")));
    }
}
