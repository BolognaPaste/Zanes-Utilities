# Changelog

[Download the Windows build](https://github.com/BolognaPaste/Zanes-Utilities/releases/tag/v3.0.0) · [User guide](docs/GUIDE.md) · [All releases](https://github.com/BolognaPaste/Zanes-Utilities/releases)

## [3.0.0 · Cyberdeck](https://github.com/BolognaPaste/Zanes-Utilities/releases/tag/v3.0.0) — 2026-12-28

**WINDOWS x64　·　14 TOOLS　·　FIRST STABLE RUST RELEASE**

Launch a favorite game, find out why it crashed, and compare the last two reports from one desktop app. Version 3 replaces the Electron desktop with a native Rust executable.

[Download the EXE](https://github.com/BolognaPaste/Zanes-Utilities/releases/download/v3.0.0/Zanes.Utilities.3.0.0.exe)　·　[Portable ZIP](https://github.com/BolognaPaste/Zanes-Utilities/releases/download/v3.0.0/Zanes.Utilities.3.0.0.Windows-x64.zip)　·　[SHA-256 checksums](https://github.com/BolognaPaste/Zanes-Utilities/releases/download/v3.0.0/SHA256SUMS.txt)

---

### 01　Your desktop after dark

Move the pointer to shift the skyline. Click the sky to launch fireworks, or choose **View skyline** to watch the waterfront without the panels. For a quieter desktop, switch off **Motion** or try the **Bridge** theme.

Home now gives each tool a one-line introduction. Pin up to six favorite games for quick access.

### 02　One encrypted profile

Settings, saved SSH hosts, chat, scan history, game artwork and optimizer backups now live in **`Zanes.zudb`**. The app verifies the imported records before removing the old files.

| How you use the app | How to protect your profile |
| --- | --- |
| On this PC | The default uses your Windows account and hardware ID. |
| Across PCs | Enable **Settings → App lock** on the original PC. Close the app, then copy the database to an empty profile folder. |
| At a shared desk | Set an idle timeout or press **Ctrl+L** to lock the app. |

> [!IMPORTANT]
> Enable App lock **before** replacing hardware or reinstalling Windows. Keep your password safe. There is no password reset. Browser sessions, downloads, external tools and vault files stay separate.

### 03　Same filters, separate game windows

GameMonetize and Coolmath now share FMHY’s nine filter lists. Each player shows its blocking mode and how many requests it blocked. The lists refresh weekly, and basic blocking works while the first download finishes.

Open **Settings → Ad blocker** to refresh the lists or change either switch. Reopen games after changing the switch.

### 04　Coming from 2.7?

| What you want to do | Where to start |
| --- | --- |
| Tune a game | **Game optimizer** recommends graphics settings and lets you undo game and Windows changes separately. |
| Track down a recurring crash | **Crash analyzer** ranks likely causes. **Past scans** compares two reports side by side. |
| Take a break | **Media player** opens local videos and Jellyfin. **Phone Link** mirrors Android over USB. |
| Work remotely | **SSH terminal** supports six tabs, host verification and file transfers. |

### 05　Upgrade notes

- **Alpha 1 users** should back up `%APPDATA%\Zanes Utilities Native` before the first launch. Existing native profiles migrate automatically after any required password prompt.
- **2.7 users** keep their separate Electron profile. Existing `.zvault` files can be opened directly.
- **Windows requirements** include the WebView2 Runtime for games, FMHY and video playback. The ZIP includes the app and offline guides. Optional tools are separate.
- **Dependency update** brings `cookie` to 0.18.3 for [GHSA-8wcq-xq25-7fhm](https://github.com/advisories/GHSA-8wcq-xq25-7fhm).

---

[User guide](https://github.com/BolognaPaste/Zanes-Utilities/blob/v3.0.0/docs/GUIDE.md)　·　[Changes since Alpha 1](https://github.com/BolognaPaste/Zanes-Utilities/compare/v3.0.0-alpha.1...v3.0.0)　·　[Complete 2.7 → 3.0 history](https://github.com/BolognaPaste/Zanes-Utilities/compare/v2.7.0...v3.0.0)

## [3.0.0-alpha.1 · Cyberdeck](https://github.com/BolognaPaste/Zanes-Utilities/releases/tag/v3.0.0-alpha.1) — 2026-12-20

**14 tools · Windows x64 · First native Rust release**

Launch a favorite game, compare two crash reports, or mirror an Android phone without leaving your desktop toolkit. Version 3 brings all 14 tools into a single Rust executable with a new interactive waterfront.

![Cyberdeck Home with a neon city, suspension bridge and quick-launch cards](docs/home.png)

### 🌆 Take Cyberdeck for a spin

Move the pointer to shift the skyline. Click the sky over Home to launch fireworks, drag the status ticker to catch a number, or choose **View skyline** to hide the panels. Press **Esc** to return. Prefer a quieter desktop? Switch to **Bridge** or turn off **Motion**.

### 🎮 From the first launch to the last crash

| Tool | What changed |
| --- | --- |
| **Game library** | Pin up to six favorites to Home. Launch Steam, Epic and standalone games directly. Removed games stay out until you search again. |
| **Game optimizer** | Choose Best looks, Balanced or Smoothest play. Review recommendations for your hardware and undo Windows tweaks and Unreal settings independently. |
| **Crash analyzer** | Drop in a minidump, log or XML report. Pick two of your last 30 scans to compare faulting modules, exception codes and likely causes. |

### 🎬 Watch, play and stay connected

- **Media player** browses local video folders and Jellyfin. Filter a queue, switch to fullscreen or use FFmpeg to repair audio in a temporary copy.
- **Web games** opens every game in its own player window. Coolmath and GameMonetize keep separate browser profiles.
- **FMHY** gives you four shortcuts, reusable pop-out windows and weekly filter updates.
- **Chat & voice** lets friends join from a browser. Host voice with Mumble or use cloudflared for an optional public chat link.

### 🛠️ Your PC, phone and servers

- **Driver updater** searches installed drivers, compares manufacturer versions and shows the result of each selected Windows Update installation.
- **Phone Link** mirrors Android over USB. Control the phone, capture a screenshot or record an MKV with scrcpy.
- **SSH terminal** supports six tabs, host fingerprint checks, private keys, keyboard-interactive sign-in and SFTP transfers.

### 🔐 Privacy and fixes

- **Encrypted vault** opens existing `.zvault` files. Locking the app also locks an open vault.
- **App lock** works with <kbd>Ctrl</kbd> + <kbd>L</kbd> or an idle timer. It stays responsive while a file picker is open. Undo can no longer recover a cleared password.
- **File shredder** checks both the configured and resolved Windows paths so a protected folder is still recognized through a junction or short name.
- **Settings** adds theme previews, filter controls and a local diagnostics preview. **Home → Manage data** lets you clear shredding totals or reset the native profile.
- **Chat** ignores delayed responses from a session you’ve left, so reconnecting no longer lets an old request take over the new session.

### 📦 Moving from 2.7.0

This is an **alpha**. It uses a separate profile at `%APPDATA%\Zanes Utilities Native`. Your old profile stays in place. Add your game folders again and open existing vault files directly.

The desktop app runs without Electron or Node.js. Web features and video playback use Microsoft Edge WebView2. FFmpeg, scrcpy with ADB, Mumble and cloudflared are optional and supplied separately. See the [setup guide](docs/GUIDE.md) for details.

<details>
<summary><strong>For contributors · Building and testing</strong></summary>

The repository root is now a Cargo workspace. Run `cargo run --release` to open the app or `cargo build --locked --release` to produce the Windows executable under `egui/target/release`. The desktop build no longer includes the Electron shell, npm packages or installer scripts.

The native suite checks 97 optimizer configurations, four INI examples and 17 crash analyzer fixtures. Separate [compatibility checks](egui/PARITY.md) exercise vaults, passwords, encrypted data, chat and SSH. The [Windows workflow](https://github.com/BolognaPaste/Zanes-Utilities/actions/workflows/ci.yml) checks formatting, runs Clippy and tests, then builds the executable.

</details>

[Compare all changes from 2.7.0](https://github.com/BolognaPaste/Zanes-Utilities/compare/v2.7.0...v3.0.0-alpha.1)

---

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
