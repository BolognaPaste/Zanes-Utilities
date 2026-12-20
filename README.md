<div align="center">

<img src="egui/assets/icon.png" width="86" alt="">

# Zane’s Utilities

**A Windows desktop toolkit for the games you play and the PC you play them on.**

[![Windows build](https://github.com/BolognaPaste/Zanes-Utilities/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/BolognaPaste/Zanes-Utilities/actions/workflows/ci.yml)
![Rust](https://img.shields.io/badge/Rust-1.95%2B-53e8d2?style=flat-square&logo=rust&logoColor=white&labelColor=11192e)
![egui](https://img.shields.io/badge/egui-0.37-ab91ff?style=flat-square&labelColor=11192e)
[![License](https://img.shields.io/badge/License-GPL--3.0--or--later-ff95bb?style=flat-square&labelColor=11192e)](LICENSE)

[**Get the app**](#get-the-app) · [**Explore the tools**](#the-14-tools) · [**Screenshots**](#inside-the-app) · [**User guide**](docs/GUIDE.md) · [**Changelog**](CHANGELOG.md)

<img src="docs/home.png" width="100%" alt="Zane’s Utilities Home in Cyberdeck, with a neon waterfront above quick access to games, crash reports and PC tools">

<sub>Cyberdeck · Move the pointer to shift the skyline. Click the sky for fireworks.</sub>

</div>

## Get the app

**[3.0.0 Alpha 1 · Cyberdeck](https://github.com/BolognaPaste/Zanes-Utilities/releases/tag/v3.0.0-alpha.1)** is the first native Rust prerelease. All 14 tools run without Node or Electron. Prefer the previous stable version? [Get 2.7.0](https://github.com/BolognaPaste/Zanes-Utilities/releases/tag/v2.7.0).

### Windows x64

| Download | Getting started |
| --- | --- |
| [**Standalone EXE**](https://github.com/BolognaPaste/Zanes-Utilities/releases/download/v3.0.0-alpha.1/Zanes.Utilities.3.0.0-alpha.1.exe) | Save the executable in a folder of your choice and open it. |
| [**Portable ZIP**](https://github.com/BolognaPaste/Zanes-Utilities/releases/download/v3.0.0-alpha.1/Zanes.Utilities.3.0.0-alpha.1.Windows-x64.zip) | Extract the app, screenshots and offline guides together. Open `zanes-utilities.exe`. |

[SHA-256 checksums](https://github.com/BolognaPaste/Zanes-Utilities/releases/download/v3.0.0-alpha.1/SHA256SUMS.txt) · [Release notes](CHANGELOG.md) · [Development builds](https://github.com/BolognaPaste/Zanes-Utilities/actions/workflows/ci.yml?query=branch%3Amain)

### Build from source

Install [Rust 1.95 or newer](https://rustup.rs/) and the [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with **Desktop development with C++**. In PowerShell, run the following commands.

```powershell
git clone https://github.com/BolognaPaste/Zanes-Utilities.git
cd Zanes-Utilities
cargo run --locked --release
```

After the first build, launch it directly from the repository folder.

```powershell
.\egui\target\release\zanes-utilities.exe
```

<details>
<summary><strong>Cargo commands for development</strong></summary>

Run these in the repository root. The workspace selects the desktop app automatically.

| Command | Result |
| --- | --- |
| `cargo run` | Open the debug build |
| `cargo run --release -- --page library` | Launch directly into the game library |
| `cargo build --release` | Build the optimized executable in `egui\target\release` |
| `cargo test` | Run the native test suite |
| `cargo fmt --check` | Check source formatting |
| `cargo clippy --all-targets -- -D warnings` | Check code and tests for warnings |

</details>

## The 14 tools

| | Tool | What you can do |
| --: | --- | --- |
| 01 | **Game library** | Bring Steam, Epic and standalone games together. Pin favorites to Home. |
| 02 | **Crash analyzer** | Drop in a log, minidump or Unreal report. Compare findings across two crashes in Past scans. |
| 03 | **Game optimizer** | Choose visual quality, balance or frame rate. Review recommendations and undo supported changes. |
| 04 | **Chat & voice** | Host a room, invite friends through a browser or join another server. Add voice with Mumble. |
| 05 | **Media player** | Browse local videos, play a filtered queue or sign in to Jellyfin. |
| 06 | **Web games** | Play in separate windows with the same ad filter lists as FMHY. |
| 07 | **FMHY** | Explore the directory, save four shortcuts and manage filters for pop-out windows. |
| 08 | **Driver updater** | Search installed drivers, compare manufacturer versions and review Windows Update offers. |
| 09 | **Phone Link** | Mirror an Android phone over USB, control it, record the display or take screenshots. |
| 10 | **SSH terminal** | Work in up to six tabs, verify host keys and transfer files with SFTP. |
| 11 | **Encrypted vault** | Store files and folders in a password-protected `.zvault` archive. |
| 12 | **File shredder** | Review selected items and confirm permanent deletion. |
| 13 | **App lock** | Set an idle timeout or lock the app with <kbd>Ctrl</kbd> + <kbd>L</kbd>. |
| 14 | **Settings** | Change the theme, manage data protection and preview a local diagnostics report. |

## Inside the app

<table>
  <tr>
    <td width="50%"><a href="docs/optimizer.png"><img src="docs/optimizer.png" alt="Balanced graphics recommendations for sample hardware"></a><br><strong>Game optimizer</strong><br>See which settings to lower first.</td>
    <td width="50%"><a href="docs/history.png"><img src="docs/history.png" alt="Two sample crash reports compared side by side"></a><br><strong>Past scans</strong><br>Find out whether two crashes have a cause in common.</td>
  </tr>
  <tr>
    <td><a href="docs/phone.png"><img src="docs/phone.png" alt="Phone Link mirroring, recording and phone controls"></a><br><strong>Phone Link</strong><br>Set the resolution and frame rate before connecting.</td>
    <td><a href="docs/settings.png"><img src="docs/settings.png" alt="Bridge theme with a starfield and motion turned off"></a><br><strong>Bridge</strong><br>Switch to a quieter starfield or turn motion off entirely.</td>
  </tr>
</table>

**Try it with sample data.** From the repository folder, preview the optimizer on a sample laptop. The preview disables system changes and uses a separate profile.

```powershell
.\egui\target\release\zanes-utilities.exe --page optimizer --opt-specs .\egui\tests\fixtures\optimizer-pc.json --data-dir "$env:TEMP\zu-demo"
```

## Optional components

| To use | You’ll need |
| --- | --- |
| Web games, FMHY and video playback | [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) |
| Generated video thumbnails and **Fix audio** | [FFmpeg](https://ffmpeg.org/download.html) with `ffmpeg.exe` beside the app |
| Phone Link | [scrcpy for Windows](https://github.com/Genymobile/scrcpy/releases) with ADB. Use **Open scrcpy folder** in Phone Link. |
| Voice chat | [Mumble](https://www.mumble.info/downloads/) and its server component for hosting |
| A public chat link | [cloudflared](https://github.com/cloudflare/cloudflared/releases) |

## Your data

Your encrypted profile lives in `%APPDATA%\Zanes Utilities Native\Zanes.zudb`. The default key is bound to this PC and Windows account. **Before changing PCs or reinstalling Windows**, turn on **Settings → App lock**, close the app and copy the database. Keep the password safe. There is no password reset.

The first run imports the previous native profile. The old Electron profile, WebView2 sessions, external tools, media files, downloads and `.zvault` files stay separate. See the [profile guide](docs/GUIDE.md) for details.

**Home → Manage data** clears shredding totals or resets the native profile. The [user guide](docs/GUIDE.md) explains what a reset preserves, where recordings go and how to undo optimizer changes.

---

<div align="center">

[**Testing & compatibility**](egui/PARITY.md) · [**Report an issue**](https://github.com/BolognaPaste/Zanes-Utilities/issues) · [**Third-party components**](THIRD_PARTY_NOTICES.md) · [**GPL-3.0-or-later**](LICENSE)

</div>
