# Changelog

All notable changes to Zane's Utilities. Format follows [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]

### Repository cleanup

- Added a root Cargo workspace. Run `cargo run --release` from the repository root to open the app.
- The Rust app in `egui/` is now the only desktop build. Removed the old Electron app, installer configuration, npm setup and PowerShell helpers.
- Moved the browser chat client and icon into native assets. Local builds can use `egui/tools/ffmpeg.exe`.
- Added a Windows CI build, a downloadable executable artifact and an isolated test against the previous version.
- Added a screenshot gallery and [user guide](docs/GUIDE.md).

### Native rewrite (Rust + egui)

Added

- `egui/` now includes all 14 tools in Rust with egui (`zanes-utilities` 3.0.0-alpha.1). It runs without Electron or Node.
- Settings has interactive theme previews, separate sections for FMHY shortcuts and ad blocking, and a diagnostics preview
  with local JSON export. Home counts the native tools directly from navigation.
- App shell: navigation for all 14 tools, Home page with live scan numbers, and the same dark theme as the Electron app.
- SSH terminal with six tabs, host fingerprint verification, saved profiles, password and private key authentication,
  keyboard-interactive prompts, a resizable color terminal and SFTP file transfers.
- Phone Link with Android device selection, scrcpy mirroring, quick controls, screenshots, recording and confirmed APK installs.
- Driver updater with native Windows Update scans, selected updates, restore point requests, installation reports, searchable
  installed drivers, manufacturer comparisons and signature checks for NVIDIA downloads.
- FMHY directory and four customizable shortcuts with reusable WebView2 pop-outs, navigation controls, ad and tracker filtering,
  weekly filter updates and an offline cache.
- Media player with embedded Jellyfin, local video scanning, artwork, card and list views, search, fullscreen playback,
  automatic queue advance, optional FFmpeg audio conversion and a Windows default player fallback.
- Game crash analyzer: minidumps, crash logs and XML reports (Unreal CrashContext, Windows Error Reporting, Event Log exports, DxDiag), with
  the same rules and wording as `crash-core.js` and `xml-deep.js`. Files are read on a background thread and can be dropped onto the window.
- Past scans: the last 30 scans, comparison of two scans, delete and clear.
- File shredder: the same five passes, protected folders and wording as `shred-ipc.js`. Creation times, attributes and hidden data streams
  are handled with direct Windows calls, so the PowerShell helper is gone. Files and folders can be dropped onto the page.
- The shredder guard also checks where a path really leads, so a link or short (8.3) name pointing into a protected folder is refused.
- Cyberdeck now draws a layered skyline, suspension bridge and animated water behind every page. Click the Home sky for fireworks,
  drag the status ticker or choose **View skyline** for an unobstructed view. Press **Esc** to return. The updated cards and
  navigation retain quick launch, pointer effects and click ripples. The sidebar still offers the Bridge skin and Motion controls.
- Encrypted vault: the same `.zvault` format as `vault-ipc.js` (scrypt, AES-256-GCM in 1 MB chunks, encrypted file names), so vaults move
  freely between the two apps. Create, open, add files and folders (also by dropping them on the page), extract, remove, change password,
  lock, and the lock after 10 minutes without a vault task. The idle lock runs on its own timer, so it fires even when the window is
  minimised.
- App lock: the same `app-lock.json` format and scrypt hash as `lock-ipc.js`, so a password set in either app unlocks the other. The
  app starts locked when a password is set and locks from the padlock in the menu, Ctrl+L, Settings, or after 1 to 60 minutes without
  keyboard or mouse use. Wrong passwords are throttled as in the original (a 5 s wait from the fifth, doubling up to 5 minutes). While
  locked nothing of the app is drawn, and an open vault is locked too (its keys are wiped the moment the lock engages).
- Data protection: scan history, shredding totals and settings are encrypted twice with AES-256-GCM, in the same file format as
  `secure-store.js` (an inner layer, and an outer layer that pads every file to a multiple of 4 KB to hide its size). The keys sit in a
  random place under the data folder next to three decoys and move to a new place at every start, as in `keystore.js`. Windows (DPAPI)
  protects them, or a password of your own. With a password, the app starts locked, nothing is read or written until it is entered, and
  it is the app lock password too. Plain files from earlier builds are encrypted at the next start.
- Settings page: Appearance (skin and motion), App lock (turn on, change password, auto-lock, turn off) and Data protection (switch
  between the Windows account and a password).
- File dialogs now open on their own thread, still tied to the main window, so the window keeps drawing while one is open. A dialog that
  is open when the app locks has its answer thrown away.
- Beta Chat/VoiceChat: the chat server with the same rules, wording and web API as `chat-core.js` and `chat-server.js`, serving the same
  web client, so friends join from a browser, the Electron app or the native app. Channels, messages (with day breaks, grouping and
  links), members, typing, unread counts, deleting messages, removing people, server and host names, channel editing and the join
  password. The internet link starts cloudflared and the voice section runs Mumble's server and opens Mumble, as in the Electron app.
  "Join a friend's server" connects to a server run by either app and keeps the same identity on the next join. The saved chat
  (`chat/state.json`) has the same format, byte for byte, and is encrypted by data protection with the other chat and Mumble files. The
  server, the internet link and the voice server stop when the app closes.
- Game library: finds installed Steam games (Steam is found through Windows, and every Steam library it lists is searched, on any drive)
  and Epic games, and lists game `.exe` files you add, each with a name you choose. Favorites, collections, filters, sort, search, the
  right-click menu, Properties and the two-click "Clear library" work with the same wording as `app.js`. The library is saved as
  `library.json` in the same shape as `app.js`'s `gca-library` storage and is encrypted by data protection, with the saved folders.
  Play opens Steam and Epic games through `steam://` and Epic launcher links and starts other games' `.exe` directly from its own
  folder (the Electron app could only save a `.bat` launcher for them). Only Steam, Epic and Steam store links and full `.exe` paths
  can be opened. Steam artwork comes from Steam's cache on this PC or from Steam's servers, and downloaded pictures are kept encrypted.
  The stores and folders you searched are checked again at start and each time the page opens. Home shows up to six favorites for
  one-click launch.
- Game optimizer with native Windows hardware detection, gaming ratings, tips, three recommendation goals, Windows tweaks,
  per-game GPU preferences and automatic Unreal Engine settings. Separate undo controls restore Windows settings and original
  game files. Tests compare ratings and settings with the Electron app across 97 hardware configurations, compare INI edits
  byte for byte and exercise apply and undo with a simulated registry, power plans and temporary game files.
- Web games with GameMonetize categories, search, featured games, thumbnail loading, ad blocking and opt-in adult listings.
  GameMonetize and Coolmath each open in a separate WebView2 player with reload and fullscreen controls. Locking or closing the
  main app closes its players.
- A golden test runs 17 fixture files through both analyzers and requires identical results. The shredder tests shred
  real files in throwaway temp folders. A vault test, a lock test and a data protection test swap files (and, for data protection, key
  files and passwords) with the Electron code in both directions. The chat tests swap state files with `chat-core.js` both ways, have the
  Electron chat client join the native server and the native client join the Electron server, and run the internet link against a
  stand-in for cloudflared. The game library tests parse Steam and Epic files, search throwaway folders laid out like Steam and Epic, and
  check merging, filters, sorting, names, sizes and the encrypted library files. They never start a game or use the network.
  Page tests click through the shredder, vault, lock, settings, chat, game library, game optimizer and web games.

Fixed

- Home: a long value on a tool card no longer runs into its label.
- The navigation list scrolls when the window is too short to show it all.
- Password fields: Ctrl+Z can no longer bring back a password the app has already used and cleared (egui keeps an undo history for
  every text field, password fields included). Found in a security review of the app lock.
- Auto-lock while a file dialog was open: the dialog used to freeze the window, so the lock screen could not appear and the dialog's
  answer (for example a folder to extract vault files into) was still acted on. Found in the same review.
- Data protection: when the keys cannot start, an encrypted file is no longer replaced by an empty plain one (the Electron app
  still does this). The note for a forgotten data password now says to delete both `zu-loc.bin` and `app-lock.json`: deleting
  only the first, as the Electron app advises, leaves the app locked with the same password.
- Password fields with a Show button were about 12 px wider than their space, so each one pushed its Settings card a little wider and
  the card's right edge ran off the window.
- Chat, internet link: the error shown under the switch is replaced when a later attempt fails for another reason (the Electron app kept
  the first message, for example "Start the server first." after the server had started).
- Chat, joining a friend's server: the app connects over IPv4 only, as both apps' servers listen on IPv4. Trying an IPv6 address first
  (for `localhost` or a PC name) cost about two seconds per connection on Windows before it was refused.
- Game library: a game you remove, or a library you clear, now stays out until you search for that store or folder again. The Electron
  app searched its saved folders again 1.5 s after every start and brought those games back.

## [2.7.0] - 2026-10-28

Follows the V2.6.1 release.

### Phase 0: baseline and safety net (no user-visible change)

Added

- Git history with an untouched import of v1.0.0 as the first commit (QA-1).
- README, CHANGELOG, LICENSE, THIRD_PARTY_NOTICES (draft), EditorConfig, Prettier, ESLint flat config, tsconfig for type-checking the new modules (QA-1).
- 66 characterization tests in `test/unit` locking current behaviour of: crash dump parser and rule base, INI editor, driver version compare, ChatHub, vault (full round trip, tamper detection), shredder path guard, app-lock throttling, SFTP path helpers, logger and diagnostics (QA-2).
- Playwright for Electron smoke tests: launch, open every tool, lock and unlock, delete all data, security baseline, performance recording (QA-3).
- `npm run baseline` and a performance recording test for cold start, memory and PowerShell spawn cost (QA-4).
- Local rotating redacted log (`logger.js`) and a diagnostics bundle (`diagnostics.js`) reachable through `window.appDiag.exportBundle()`; the Settings button arrives with PLT-6 in Phase 1 (QA-5).
- GitHub Actions CI (Ubuntu and Windows), Dependabot, `npm audit` gate, CycloneDX SBOM, hash-verification script for bundled binaries (QA-6).

Changed

- Runtime dependencies pinned to the exact versions already in `package-lock.json` (QA-6).
- `package.json` `build.files` now includes `logger.js` and `diagnostics.js`.
- Small `_test` export seams added to `lock-ipc`, `shred-ipc`, `vault-ipc`, `vendor-sources` and `optimizer-ipc`. They add exports only; no logic changed.
- `main.js` now records startup timings and module load times and writes them to the local log. It logs uncaught errors with the non-intrusive `uncaughtExceptionMonitor` event, so crash behaviour is unchanged.

### Theme, build and startup fixes

Changed

- New starship-bridge theme (`cyber.css`, `cyber.js`) layered over the original styles.

Fixed

- App icons moved to `build/`, where `main.js`, the FMHY pop-out window and `package.json` look for them. The window had no icon and packaging pointed at missing files.
- The shredder's metadata helper moved to `ps/shred-meta.ps1`, where `shred-ipc.js` reads it. Before, it never started, so file attributes, hidden streams and creation dates were left as they were.
- `npm run build` no longer rebuilds native modules (`npmRebuild: false`). The only ones are ssh2's optional add-ons, which need a C++ toolchain and fall back to JavaScript.
- The main window stays hidden until its first paint and uses the theme background, so it no longer flashes at startup.

### Licence

Changed

- Licensed under the GNU General Public License v3.0 or later (`GPL-3.0-or-later`). `LICENSE` holds the full GPL v3 text and `package.json` declares it. Before, `LICENSE` was a placeholder and `package.json` said `UNLICENSED`.

### Heavy work on worker threads

Changed

- The ad blocker parses its filter lists on a worker thread (`adblock-worker.js`). Before, the parse froze the whole app for 2-4 seconds the first time ad blocking was used and at every weekly list refresh; the main process now stalls for well under 0.1 s. The build itself takes about a second longer in the background.
- The crash analyzer reads and scans files on a Web Worker (`crash-worker.js`), using the analyzer code moved unchanged from `app.js` into `crash-core.js`. A 25 MB log used to freeze the window for about 0.75 s; it now stays responsive. If a worker cannot start, the scan runs on the page as before.
