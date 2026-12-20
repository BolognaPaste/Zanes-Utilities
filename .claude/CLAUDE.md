# Zane's Utilities: notes for Claude

What a new Claude session needs to pick up this project where the last long chat left off (2026-11-23).

## The project

- Windows desktop app with 14 tools. The shipped version is **Electron 44** (JavaScript) in the repo root. Its GitHub repo is
  `BolognaPaste/Zanes-Utilities` (public; the `gh` CLI is signed in). License: GPL-3.0-or-later.
- `main` on GitHub = `47168d3` "Release 2.7.0", tag `v2.7.0`, published as a GitHub release.
- **Native rewrite in progress:** Rust + egui in `egui/`, on the local branch **`egui`**. It is **not committed yet**: `egui/` and
  `.claude/` are untracked, and `.gitignore`, `.prettierignore`, `eslint.config.js`, `README.md` and `CHANGELOG.md` are modified. The user
  decides when to commit. `ps.zip` in the root is the user's own file; leave it alone.

## How the user likes to work

- Rebuild **one tool at a time**. The user says "Rebuild next tool" to move on. Finish each tool with tests, screenshots, docs and a
  short report.
- Work directly. For the egui conversion the user said "dont use the workflow" (the plan-and-build workflow in
  `.claude/workflows/`). Run a small workflow only when the user asks for one or turns ultracode on.
- Commit or push only when asked. On Windows use full refs: a tag named `Main` clashes with the branch `main`, so write
  `git push origin refs/heads/main:refs/heads/main`.
- Never capture the user's screen or desktop. Check windows with the app's own `--screenshot` option, or by listing window titles.
- Write in plain, short sentences. Say what was and was not verified.

## Native app (egui/) status

Rebuilt (6 of 14 tools, plus Data protection in Settings): app shell (navigation, Home, theme), **Beta Chat/VoiceChat**,
**Crash analyzer + Past scans**, **Game library**, **File shredder**, **Encrypted vault**, **App lock**, **Data protection**. Settings has
Appearance, App lock and Data protection; its FMHY buttons and Ad blocker section only shows "not rebuilt yet" notes.

Still to do (ask the user which next): game optimizer, media player, web games, FMHY, driver updater, Phone Link (scrcpy), SSH terminal.
**Undecided:** egui cannot show web pages or play video. Suggested so far: WebView2 windows through `wry` for Jellyfin, Web games
and FMHY, and mpv or the default player for local video. Ask the user before starting those tools.

Decisions already made:
- File formats match the Electron app byte for byte: `.zvault` vaults, `app-lock.json`, history JSON, sealed data files and the
  keystore (`zu-loc.bin`) in plain and password modes. Interop tests prove this (`egui/tests/fixtures/vault-interop.js`,
  `lock-interop.js` and `protect-interop.js` drive the Electron code under Node). DPAPI mode calls DPAPI directly, not Electron's
  safeStorage, so DPAPI-wrapped keys do not cross between the apps (their data folders are separate anyway).
- Data protection encrypts `history.json`, `shred-stats.json` and `settings.json` in place (`protect::KNOWN`); every new data file
  must be read and written through `Protection`. With a data password the app starts locked, writes are refused until it is
  entered, and `App::reload_saved` reads the files again afterwards. That password is also the app lock password (`AppLock` rules
  ported from lock-ipc.js). Slow password work runs one frame later (`LockPage::run_next_frame`) so "Working…" is drawn first.
- The native app keeps its data in `%APPDATA%\Zanes Utilities Native`, apart from the Electron app's data.
- Two skins: **Cyberdeck** (the default: animated neon backdrop, decoding titles, click ripples) and **Bridge** (the Electron look). The
  Skin and Motion buttons in the rail switch them, and the choice is saved in settings.json.
- Locking the app also locks an open vault (the vault's `key_wiper` hook runs the moment the lock engages).
- File dialogs run on their own thread through `pages/dialog.rs` (`Pending::open`), owned by the main window. Never call
  `rfd::FileDialog` on the UI thread: it freezes the window, and the lock screen then cannot appear.
- Every password field goes through `pages::Secret`, which wipes egui's undo history every frame (otherwise Ctrl+Z could bring a used
  password back).
- Chat (2026-11-22): same web API, events and `chat/state.json` bytes as chat-core.js/chat-server.js (`State::to_json` writes JSON by
  hand in JavaScript's key order; serde_json has `preserve_order` on for that). Loading gives every channel a message list in both apps,
  so compare files after a load, not a fresh hub. The web client files are `include_bytes!` from the repo root (`chat-web.*`, `chat-ui.js`,
  `chat.css`), so the egui crate depends on those paths. The HTTP server is our own (`chat/http.rs`, std + httparse): tiny_http was
  tried and dropped because its keep-alive connections outlive a stop, so clients hung 40 s after a server restart. The client (ureq)
  uses IPv4 only (both apps' servers are IPv4; IPv6 first cost 2 s per connect on Windows). Long polls wait on a Condvar per stream;
  lock order is hub -> stream state, never the reverse. `protect::KNOWN` now lists the chat and Mumble files, as secure-store.js does.
  A kick that lands between two polls ends the remote session with "Your session ended" (401) instead of "removed": same as Electron.
- Mumble's real server is tested by an `#[ignore]` test (`cargo test -- --ignored`); Mumble is installed on this PC
  (`C:\Program Files\Mumble\{client,server}`). cloudflared is not installed; its tests use a `.cmd` stand-in. Never open the Mumble
  client in tests (it is a window on the user's screen).
- Game library (2026-11-23): `library.json` is the same JSON array as `app.js`'s `gca-library` (`store`, `id`, `app`, `name`, `dir`,
  `size`, `upd`, `ver`, `launch`, `exe`, `path`, `fav`, `cols` in that order; `store`, `id`, `name`, `dir` and `size` are always
written, the others only when set). Reading skips bad entries and
  keeps the first of a duplicate id. `library-folders.json` (native only) is `{steam, epic, steamDirs, epicDirs, hidden}`. Both are in
  `protect::KNOWN`. Stores are opt-in: "Find Steam/Epic games" turns a store on once it finds a game, and "Add another … folder…"
  remembers a folder that had games. The stores that are on and the saved folders are searched again at start and every time the page
  opens, on a background thread, one search at a time. Searches never remove games. "Remove from this library" and "Clear library" put
  Steam and Epic ids on the `hidden` list, which those silent searches skip; a Find or Add-folder search brings them back (the Electron
  app brought them back at every start). Steam is found through the registry (HKCU `SteamPath`, then HKLM WOW6432Node `InstallPath`,
  then Program Files (x86)), and every `libraryfolders.vdf` path is searched too. Art order: Steam's own `appcache\librarycache` (old
  `<app>_<name>`, new `<app>\<name>` and hashed `<app>\<sub>\<name>` layouts), then the sealed cache in `<data>\art`, then Steam's CDN
  (ureq). 4 worker threads, thumbnails up to 300x450 (headers 460x215). Launching: only an allow-list of links (`steam://run`,
  `steam://uninstall`, the Steam store page, `com.epicgames.launcher://apps/`) and full paths to existing `.exe` files. Links open with
  ShellExecuteW inside STA COM on a short-lived thread; a `.exe` starts with `Command` from its own folder, detached, and falls back to
  ShellExecuteW (the UAC prompt) on error 740. Page tests swap in a recorder launcher, and under `cfg!(test)` the default launcher
  refuses, so no test can start anything. Page tests use `ArtMode::Off`, so they never touch the network.

## Layout of egui/

- `src/` library (testable without a window): `chat/` (`hub` = chat-core, `server` + `http` = chat-server, `remote` = chat-remote,
  `tunnel` = chat-tunnel, `voice` = mumble-ipc, `mod.rs` `Chat` = chat-ipc), `crash/` (analyzer: rules, dump, text, xml), `history.rs`,
  `library.rs` + `library/` (game library: `scan` Steam/Epic files and folders, `art` cover pictures, `launch` starting games),
  `shred.rs`, `vault.rs`, `lock.rs`, `keystore.rs` (where the data keys live: zu-loc.bin, key file + 3 decoys, DPAPI/plain/pw),
  `protect.rs` (`Protection`: sealed ZUE1/ZUE2 files, data password), `settings.rs`, `store.rs` (atomic writes, random bytes).
- `src/` binary: `main.rs`, `app.rs` (shell, routing, command-line options, the lock check at the top of every frame, `on_exit` stops
  the chat), `theme/` (`mod.rs` palettes and widgets, `backdrop.rs`, `fx.rs`), `pages/` (chat, crash, history, home, library +
  `library/` (covers, menus, quick, tests), shred, vault, lock, settings, placeholder, dialog).
- `tests/`: chat, crash_analyzer, golden (17 fixtures compared with the JavaScript analyzer), history, library, shredder, vault, lock,
  protect, settings.
  `tests/fixtures/chat-interop.js` drives chat-core/chat-server/chat-remote under Node (state files, both join directions).
  `tests/fixtures/generate-expected.js` re-records the golden file through the Electron app.

## Commands

Run these in `egui/`. Rust 1.95+, MSVC build tools, and Node on the PATH (the interop tests run the Electron code).
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (253 tests, all passing, plus 1 ignored real-Mumble test), `cargo build --release`.
- Repo root: `npm run check` (lint, Prettier, 79 node tests). All must pass before reporting.
- Testing options: `--page <home|chat|crash|hist|library|shred|vault|settings>` (`next` also opens the library),
  `--chat <settings|join|live>` (live starts the server for this PC only), `--library-dir <dir>` (a made-up folder laid out like Steam
  and Epic; it is searched at start, so use it with `--data-dir`), `--art <on|local|off>` (`local` never downloads, `off` shows coloured
  tiles), `--scan <file>`, `--compare`, `--data-dir <dir>`, `--screenshot <png>` (waits about 1.4 s, saves the window and exits),
  `--scroll <px>`, `--skin <cyberdeck|bridge>`, `--still`, `--section <lock|data>` (opens Settings at that card), `--demo-ripple`,
  `--demo-pointer x,y`, `--shred-add <path>`, `--shred-ask`, `--vault <file>` (with `ZU_VAULT_PASSWORD`).
  Put screenshots and their data folders in the session scratchpad, never in the repo.

## egui 0.37 notes (checked in the crate source)

- `eframe::App::ui(&mut self, ui, frame)`. Panels: `egui::Panel::left/right/top/bottom(id)` and `CentralPanel`, which nest inside
  any `Ui`.
- `Frame::new()`, `CornerRadius::same(u8)`, `Margin::same(i8)`, `Shadow { offset: [i8;2], blur: u8, spread: u8, color }`.
- `Modal::new(Id::unique(..))` (`Id::new` is deprecated). `TextEdit::load_state/store_state` and `TextEditState::clear_undoer`.
- `ScrollArea::vertical_scroll_offset(f32::MAX)` gives a NaN rect and panics; scroll to the end with `ui.scroll_to_cursor_animation(Some(Align::BOTTOM), ScrollAnimation::none())`
  for a few frames. `scroll_area::State::offset` is private (use `clamped_offset()`, no setter). `Ui::put` moves the cursor; for an
  overlay button use `ui.interact(rect, id, sense)` and paint it. `ui.set_max_width(x)` can exceed the parent: use `available_width().min(x)`.
- Tests use `egui_kittest` 0.37 (`Harness::builder().with_context_setup(theme::install).build_ui_state(..)`, `get_by_label`,
  `get_by_role_and_label`, `key_press_modifiers`). Labels that appear twice (a heading and a button) need the role.
- The vault's scrypt and AES crates are set to `opt-level = 3` in debug builds (Cargo.toml), otherwise the tests take minutes.

## Pitfalls already hit

- In `perl -pi -e 's|...|...|'` a `\|` becomes regex alternation, and once mangled a file's first line. Use the Edit tool for code edits.
- Git Bash heredocs keep backslashes, but PowerShell 5.1 splits native arguments at double quotes: commit with `-F <file>`.
- `.gitignore` ignores `*.log`, so test fixtures are named `.txt`.
- Shared globals break parallel tests. Keep per-window state in the egui context (as `dialog.rs` does) or per test.
- The Electron app's `vault-ipc.js` and `lock-ipc.js` export `_test` helpers, which the interop scripts use.

## Older leftovers (not requested now)

Dependabot PRs waiting for the user to merge; `THIRD_PARTY_NOTICES.md` needs a GPL update; the bundled `scrcpy/`, `cloudflared/` and
`mumble/` folders are not in git.
