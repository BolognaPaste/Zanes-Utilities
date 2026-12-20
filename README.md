# Zane's Utilities

Windows desktop app (Electron) with 14 tools: chat and voice host, game library, crash analyzer, game optimizer, media player,
web games, FMHY browser, driver updater, phone mirroring, file shredder, encrypted vault, SSH terminal, app lock and settings.

## Run it

```
npm install
npm start
```

Needs Windows 10 or 11 (x64) and Node 22 or newer. The bundled `scrcpy/`, `cloudflared/` and `mumble/` folders are not in git; put them next to
`main.js` as before.

## Check it

| Command                                 | What it does                                                                                             |
| --------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| `npm test`                              | Unit and characterization tests (Node's built-in runner, no extra packages). Runs on any OS.             |
| `npm run test:e2e`                      | Starts the real app with a throwaway profile and clicks through it (Playwright). Run on Windows.         |
| `npm run lint` / `npm run format:check` | ESLint and Prettier.                                                                                     |
| `npm run typecheck`                     | TypeScript check of the new modules (`logger.js`, `diagnostics.js`, `scripts/`, `test/`).                |
| `npm run baseline`                      | Writes timing numbers to `baseline/` (module load cost, PowerShell spawn cost on Windows).               |
| `npm run verify:binaries`               | Compares bundled binaries against `binaries.sha256.json`. Create or refresh the file with `-- --update`. |
| `npm run sbom`                          | CycloneDX list of shipped npm packages.                                                                  |
| `npm run check`                         | Lint, format check and unit tests together.                                                              |

## Logs and diagnostics

The app keeps a small rotating log in Electron's logs folder (`app.getPath('logs')`, normally `%APPDATA%\Zanes Utilities\logs`). Paths, your user
name, LAN addresses, tunnel hosts, long hex strings and `password=` style values are redacted before anything is written. Nothing is sent anywhere.

`window.appDiag.exportBundle()` asks where to save a JSON file with versions, hardware class, startup timings, loaded tools and the redacted log.
The native app has its own local report in **Settings → Diagnostics**.

## Layout (today)

- `main.js`, `preload.js`: window, trusted-sender IPC gate, lazy loading of tool modules.
- `*-ipc.js`: main-process side of each tool. `*-ui.js`, `app.js`, `index.html`: renderer side.
- `chat-*.js`, `mumble-ipc.js`: chat hub, HTTP server, tunnel, remote client, Mumble.
- `keystore.js`, `secure-store.js`, `secure-ls.js`: encrypted state at rest.
- `ps/`: PowerShell scripts for system queries.
- `test/unit`: characterization tests. `tests/e2e`: Electron smoke tests. `scripts/`: baseline and binary hash tools.

## Native rewrite (Rust + egui)

`egui/` holds a rewrite of the app as a native Windows program in Rust with [egui](https://github.com/emilk/egui), so it no longer needs
Electron or Node to run. All 14 tools have native entries. This alpha build lives alongside the original Electron app.

See the [Rust migration checks](egui/PARITY.md) for coverage by tool, live checks and how to repeat them.
Use **Home → Manage data** to clear shredding stats or reset the native profile. Reset keeps your app lock, encryption keys,
vaults, chat and voice data, optimizer backups and original files. It asks before removing converted audio copies.

Rebuilt so far: the app shell (navigation, Home, theme), **Beta Chat/VoiceChat**, the **Game crash analyzer** with **Past scans**, the
**File shredder**, the **Encrypted vault**, the **App lock**, the **Game library**, the **Game optimizer**, **Media player**, **Web games**, **FMHY**,
**Driver updater**, **Phone Link**, **SSH terminal**, **Data protection** and **Settings**.

**Settings** opens with `cargo run -- --page settings` from `egui/`. Pick a theme preview to switch looks. Add
`--section appearance`, `--section lock`, `--section data`, `--section fmhy`, `--section blocker` or `--section diagnostics`
to open a specific panel. Shortcut edits stay in the form until you choose **Save links** or **Reset edits**.

**Diagnostics** previews the JSON report before you copy it or save it as a new file. It lists the build, Windows and
processor details, memory, app timing and installed tools. The report excludes logs, paths, account names and setting values.
Nothing is uploaded. Use **Refresh** for a new snapshot.

**SSH terminal** opens with `cargo run -- --page ssh` from `egui/`. Enter a server, port and user name. Choose a password or
private key. On first connection, compare the displayed fingerprint with one obtained independently from the server owner.
The app refuses a changed key. After verifying a legitimate change, use **Forget** under **Trusted servers** to review it again.
Profiles and fingerprints are saved in the native app's settings. Passwords, passphrases and private key contents are excluded.
The native app starts with its own list of profiles and trusted hosts.

Open up to six tabs. Drag to select text and press Ctrl+C to copy. With no selection, Ctrl+C interrupts the remote command.
Use Ctrl+V to paste, Shift+Page Up or Shift+Page Down to scroll, and the font buttons to resize the terminal. Ctrl+L remains
the app lock shortcut. Locking or quitting closes connections. Switching tools leaves them open.

Choose **Files** for SFTP on the same connection. Select rows with the checkboxes and click a folder name to open it.
Downloads keep both copies on a name conflict. Uploads skip existing names unless you explicitly choose replacement.
Replacing files requires server support for atomic rename. Recursive transfers skip symbolic links and Windows reparse points.
Deleting a folder requires that it be empty. Cancelling a transfer keeps completed files.

**Phone Link** opens with `cargo run -- --page phone` from `egui/`. It looks for scrcpy and ADB in the native profile,
the app bundle, the original `%APPDATA%\zanes-utilities\scrcpy` folder and PATH. If the tools are missing, select
**Open scrcpy folder**, extract the complete [scrcpy Windows release](https://github.com/Genymobile/scrcpy/releases)
into that folder and click **Refresh**.
Connect your Android phone with a USB data cable and approve USB debugging for this PC. Select a ready device and
choose **Start mirroring**. The scrcpy window stays open while you use other tools and closes when the app locks or exits.

The native app remembers your device and mirror settings, including recording. Screenshots and recordings go to
`Downloads\ZanesUtilities` as PNG and MKV files. **Install APK** asks you to confirm the file and device before installation.
The phone list refreshes every three seconds while the page is open. App previews using `--screenshot` skip device commands.

**Driver updater** opens with `cargo run -- --page drivers` from `egui/`. The Windows Update tab checks for driver updates
offered to this PC. A startup check runs by default. Automatic installation is off by default and only applies to startup checks.
The last scan time, count and up to three names are saved with your settings. Select up to 150 updates and confirm to request
administrator approval. Installation accepts the selected driver licenses. Windows is asked for a restore point by default.
If the request fails, installation continues with a warning. The app shows each result and any restart required, then scans again.

Use **Installed drivers** to search by device, maker, class or version and filter by age. **Manufacturers** checks public release
information for NVIDIA, AMD and Intel and offers manual support links where comparison is unavailable. A newer version alone does
not establish model compatibility. For supported GeForce cards, the optional download goes to `Downloads\ZanesUtilities`.
Windows checks the NVIDIA Corporation signature after download and again when you choose **Run installer**.

**FMHY** opens the directory in WebView2 with `cargo run -- --page fmhy` from `egui/`. Select an empty shortcut or **Edit links**
to configure four sites under **Settings → FMHY shortcuts**. Leave a name blank to use the hostname. Clear both fields to remove
a shortcut. Each shortcut reuses its own pop-out. External directory links share a fifth window. Locking or quitting closes them.

Filtering is on by default for pop-outs. The Rust adblock engine uses network rules and site-specific hiding selectors from six
uBlock lists, EasyList, EasyPrivacy and Peter Lowe’s list. It does not run filter scriptlets. Saved lists refresh after a week.
Use **Settings → Ad blocker → Update filter lists now** to retry failed downloads. Built-in blocking is used until a compiled cache is available.
Reload a pop-out after changing the filters. The directory has its own WebView2 profile. Pop-outs share a separate profile.
WebView2 manages cookies and other site data outside encrypted settings.

**Media player** opens with `cargo run -- --page media` from `egui/`. Choose a folder for local videos or enter a Jellyfin address.
Sign in through Jellyfin. The player uses Microsoft Edge WebView2 inside the app. Server addresses can include a base path.
Use **Change server** to return to local videos. This clears the saved address. Sign out in Jellyfin to end your session.
WebView2 keeps Jellyfin site data in the app data folder separately from encrypted settings.

Local browsing includes subfolders up to eight levels deep and lists up to 5,000 videos. Use **Refresh** after adding files.
Filter by title or relative path, switch between cards and rows, and choose **Play next** to follow the filtered order.
You can also pass `--video "C:\Videos\Example.mp4"` to open a file directly. Switching pages pauses a local video. Locking closes it.
Codec support depends on WebView2 and Windows. Use **Open in default player** for unsupported formats.

For generated thumbnails and **Fix audio**, put `ffmpeg.exe` beside the executable. Builds in this checkout also look for the
Electron project's existing `node_modules/ffmpeg-static/ffmpeg.exe`. Audio repair copies the picture and converts the first
audio track to stereo AAC in a temporary MP4. The original is unchanged. Closing the video removes the temporary copy.

**Web games** opens GameMonetize games and Coolmath Games in separate player windows using the Microsoft Edge WebView2 Runtime.
From `egui/`, run `cargo run -- --page games`. Search titles, categories and tags or choose one of 17 categories. The catalog caches
results for 30 minutes. Refresh fetches a new list. Featured games remain listed if the feed is unavailable, but playing needs internet.

The category, ad blocking and adult filter are saved with your settings. Games marked 18+ are hidden until you confirm. The ad filter
is on by default and changes apply to newly opened windows. Close a player with **Close game** or the window's close button. Locking
or exiting the app closes all players. WebView2 manages site data separately under `%LOCALAPPDATA%\Zanes Utilities Native`, with
different profiles for GameMonetize and Coolmath. With `--data-dir`, both player profiles stay in the selected folder.
These profiles are outside the app's encrypted settings.

Run `cargo test --test web_games -- --ignored` to check the live catalog, a thumbnail and both player sites. This opens player windows.

The **Game optimizer** reads hardware through Windows APIs in the background. Choose Best looks, Balanced or Smoothest play under
Recommendations. The app remembers the goal. From `egui/`, run `cargo run -- --page optimizer` or add
`--opt-specs tests/fixtures/optimizer-pc.json` to preview a sample laptop with changes disabled.

- **My games** writes recommended settings to existing Unreal Engine `GameUserSettings.ini` files. Launch the game once and close
  it before applying. Undo restores the first originals, including games removed from the list. The game list and backup index are
  encrypted with app data. The original INI copies are plain `.bak` files in the native data folder under `optimizer-games`.
- **Windows tweaks** can enable Game Mode, disable background capture and switch to High performance. Undo restores the original
  Windows values and active power plan. A failed restore keeps its backup for retry.
- **Graphics chip** manages Windows GPU preferences separately. On PCs with multiple adapters, My games also offers to select the
  high-performance GPU. Use Remove under Graphics chip to clear a preference. Neither Undo button changes GPU preferences.

The chat speaks the same web API as the Electron app's chat server and serves the same web client (`chat-web.html`, `chat-web.js`,
`chat-ui.js` and `chat.css`, built into the program). Friends join from a browser, from the Electron app or from the native app, and the
native app can join a server run by either one. Its saved chat (`chat/state.json`) has the same format too. The internet link (cloudflared)
and voice (Mumble) work as in the Electron app: you provide those programs and the app starts them.

The vault and the app lock use the same files as the Electron app (`.zvault` and `app-lock.json`), so a vault or a lock password made in
either one works in the other. Locking the native app also locks an open vault. Data protection encrypts what the app saves in the
Electron app's format, with the keys protected by Windows or by your own password.

The game library finds your installed Steam and Epic games and lists game `.exe` files you add. It finds Steam through Windows and
searches every Steam library that Steam lists, on any drive. Favorites, collections, filters, sort, search, the right-click menu and
Properties work as in the Electron app, and the library is saved in the same format (the Electron app's `gca-library` storage). Play
starts Steam and Epic games through their launchers and starts other games directly from their own folder, with no `.bat` launcher.
Steam artwork comes from Steam's own cache on this PC or from Steam's servers; downloaded pictures are kept encrypted. The stores and
folders you searched are checked again at start and each time you open the page. Home shows your favorites for one-click launch.

```
cd egui
cargo run --release
```

Needs Rust 1.95 or newer and the Visual Studio C++ build tools. The native app keeps its data in `%APPDATA%\Zanes Utilities Native`, apart
from the Electron app's data. Scan history, shredding totals, settings, the chat and the game library are stored encrypted there (see Data
protection in Settings).

It has two looks, switched with the **Skin** button at the foot of the navigation rail and remembered between starts:

- **Cyberdeck** (the default) draws a neon waterfront at the window's resolution behind every page. Move the pointer to shift the
  skyline, click the Home sky for fireworks, or click the logo for a larger ripple. Hover over the Home ticker to pause it or drag
  it to scroll. Choose **View skyline** in the sidebar to hide the tools and press **Esc** to return. You can also start in this
  view with `--skin cyberdeck --skyline`. Adding `--screenshot harbor.png` requests a 1920 × 1080 preview at 100% display scaling.
- **Bridge**: the starship look of the Electron app, with a still starfield.

The **Motion** button next to it turns every moving effect off. The animation only runs while the window has the focus.

| Command                                                        | What it does                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| -------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `cargo test`                                                   | All tests. The shredder, vault, lock, data protection, chat and library tests only touch throwaway temp folders (the chat ones also open servers on this PC only). The library tests never start a game or use the network. Some need Node: they swap files with `vault-ipc.js`, `lock-ipc.js`, `secure-store.js` and `chat-core.js`, and join servers with `chat-server.js` and `chat-remote.js`. `cargo test -- --ignored` also starts a real Mumble server, if Mumble is installed. |
| `cargo clippy --all-targets -- -D warnings`                    | Lints.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `cargo fmt --check`                                            | Formatting.                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `node egui/tests/fixtures/generate-expected.js`                | Run from the repo root. Re-records `expected.json` by running the fixtures through the Electron app.                                                                                                                                                                                                                                                                                                                                                                                   |
| `cargo run -- --page crash --scan <file>`                      | Opens straight on a page and scans a file. `--screenshot <png>` saves a picture and exits.                                                                                                                                                                                                                                                                                                                                                                                             |
| `cargo run -- --page chat --chat settings`                     | Opens the chat with its server settings open. `--chat join` opens the join form; `--chat live` also starts the server for this PC only.                                                                                                                                                                                                                                                                                                                                                |
| `cargo run -- --page library --library-dir <folder> --art off` | Opens the game library on a made-up folder laid out like Steam (`steamapps\appmanifest_*.acf`) and Epic (`Manifests\*.item`) and searches it. `--art local` uses only pictures already on this PC; `--art off` shows coloured tiles. Add `--data-dir <folder>` too: without it the made-up games are added to your real library.                                                                                                                                                       |
| `cargo run -- --skin bridge --still`                           | Shows a skin, or switches motion off, for one run without saving it.                                                                                                                                                                                                                                                                                                                                                                                                                   |

## Licence

GNU General Public License v3.0 or later (`GPL-3.0-or-later`). The full text is in `LICENSE`; bundled third-party components are listed in
`THIRD_PARTY_NOTICES.md`.
