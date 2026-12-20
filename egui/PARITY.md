# Rust migration checks

The native app has 14 tool entries. Home and Past scans are additional views. The comparison uses the Electron renderer and preload API, its test fixtures and the Rust backend and screen tests. The last column lists checks that still need a device, account, external service or an intentional change on a test PC.

## Windows release verification

The December 19, 2026 workspace run passed 315 native tests, 8 isolated compatibility and SSH tests, 3 optional live tests and 22 release previews. Both debug and release builds launched from the repository root. Rust formatting and Clippy passed. Before removal, the old desktop app passed its 79 tests, lint and formatting checks.

The release played a generated video, loaded FMHY and listed 102 web games. The driver preview switched to Home during the first pass and read 251 installed drivers on retry. Counts vary by PC and feed. The sample game library had its own profile. All other previews loaded no games from installed stores.

## Coverage by tool

| Tool | What the checks cover | Remaining live checks |
| --- | --- | --- |
| Chat and voice | Local server, browser protocol, joining and leaving, messages and saved state exchanged with the original Node code, server settings, Mumble startup and shutdown | Public tunnel and two people talking over the network |
| Game library | Steam and Epic manifests, executable entries, collections, favorites, sorting, filtering, artwork and launch targets | Start purchased games through installed launchers |
| Crash analyzer | Logs, Unreal reports and minidumps compared with Electron fixtures, saving history and comparing reports across launches | New game-specific crash formats |
| Game optimizer | Recommendation and INI comparisons against Electron, temporary game settings, Windows and GPU preferences on simulated hardware, backups and undo | Real registry, power plan and GPU changes, game performance |
| Media player | Local folder scanning, byte-range seeking, playback of a generated H.264 clip in WebView2, FFmpeg audio repair and cleanup, Jellyfin address validation | Jellyfin sign-in, server streaming and device-specific codecs |
| Web games | Catalog and thumbnail parsing, content filters, two independent WebView2 player launches, data folder isolation and shutdown on parent disconnect | Gameplay and compatibility across the changing catalog |
| FMHY | Directory navigation, shortcuts, site boundaries, filter rules and blocker preferences | Third-party site flows, downloads and every ad provider |
| Driver updater | Sample offers, inventory filtering, vendor/version parsing, download and helper checks. The optional inventory preview reads signed drivers via WMI | Windows Update installation, manufacturer installers, elevation and restart |
| Phone Link | Stand-in ADB and scrcpy processes, ready and unauthorized devices, controls, install arguments, mirroring, logs and cancellation | USB authorization, phone display, recording, audio and actual APK installation |
| File shredder | Temporary files, folders, junction protection, confirmation, cancellation and stats | No user files are selected. Physical erasure on storage media is outside the test |
| Encrypted vault | Create, open, import, extract, change password, reject damaged data and exchange vaults with Electron | Large real-world archives and interrupted storage devices |
| SSH terminal | Local SSH and SFTP server, host keys, authentication prompts, terminal data, transfers, rename and delete | External hosts and server-specific configurations |
| App lock | Password setup and unlock, wrong-password delays, idle lock, lock callbacks and Electron compatibility | Long-running use across sleep and resume |
| Settings | Six sections, both skins, motion, encrypted preferences, data protection, diagnostics and shortcut controls | Review reports on other Windows hardware |

## Home and profile data

**Home → Manage data** lets you clear shredder totals or reset the native profile. Reset has a separate confirmation. It closes sessions, clears preferences including SSH profiles and remembered host keys, game listings and covers, scan history, shredder totals, and the app's WebView2 browsing profiles. Converted audio copies are optional.

Reset keeps the lock and encryption keys, vaults, chat and voice data, optimizer recovery data, downloads and original games and videos. It leaves the Electron profile alone. The tests use temporary files and check cancellation, unexpected links and preservation of unrelated data.

## Repeating the checks

Run in PowerShell from the repository root. The regular build and native tests only need the Rust toolchain and the Windows C++ build tools.

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release
.\egui\tests\smoke.ps1 -Release
```

The preview script creates a unique directory, prints its location and keeps logs and app-only PNGs there. It checks the requested screen, saved fixture counts and the input file kept at the shredder prompt. If the project's FFmpeg executable exists, it also checks the playback event. WebView2 draws its own surface, so its pixels may be absent from the app's PNG.

For additional coverage, stay at the repository root. The game checks open separate windows and access public sites. The voice test uses an installed Mumble server on localhost. The inventory check only reads installed drivers.

```powershell
cargo test --locked --test web_games -- --ignored --test-threads=1
cargo test --locked --test chat -- --ignored the_real_mumble_server_starts_and_stops
.\egui\tests\smoke.ps1 -Release -Online -ReadDrivers
```

### Cross-version checks

Run `.\tests\interop.ps1` in `egui` with Node.js, npm and a full Git checkout. It extracts only the compatibility modules and test drivers from the pinned pre-cleanup commit into a temporary folder. It installs the SSH test peer there with npm lifecycle scripts disabled. It runs seven previous-version checks and the local SSH/SFTP test, then removes the folder. These eight tests are marked ignored during a normal `cargo test`. Windows CI runs both suites.

The 97 optimizer hardware cases, four INI examples and analyzer results are stored as fixed reference data in `tests/fixtures`. They run in the regular Rust suite.

The desktop UI and backend are Rust. Friends joining from a browser still use the original embedded web client. Browser content uses WebView2. Media repair, phone mirroring, voice and public tunnels use their respective external programs.
