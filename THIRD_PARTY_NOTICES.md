# Third-party components

Zane’s Utilities uses the libraries and programs listed below. The [project license](LICENSE) covers the project’s own code. Each dependency includes its own licensing information.

## Rust desktop application

The [Windows dependency inventory](docs/DEPENDENCIES.md) lists the package versions and license expressions reported by Cargo for the Windows x64 build, including build tools. The [lockfile](Cargo.lock) records the exact dependency versions.

| Component | Role |
| --- | --- |
| [eframe and egui](https://github.com/emilk/egui) | Desktop application and controls |
| [wry](https://github.com/tauri-apps/wry) and [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) | Video, games and embedded web pages |
| [windows-rs](https://github.com/microsoft/windows-rs) | Windows system interfaces |
| [russh](https://github.com/Eugeny/russh), [russh-sftp](https://github.com/AspectUnk/russh-sftp) and [vt100](https://crates.io/crates/vt100) | Terminal and file transfers |
| [adblock](https://crates.io/crates/adblock) | Network request filtering and cosmetic rules |
| [redb](https://github.com/cberner/redb) | Transactional storage for encrypted profile records |

## External programs and services

The standalone Windows executable does not bundle FFmpeg, ADB, scrcpy, Mumble, cloudflared or the WebView2 runtime. Use the documentation and license files for the exact builds installed on your PC.

The web directory downloads filter rules from uBlock Origin, EasyList, EasyPrivacy and Peter Lowe’s list. The browser and game catalog display third-party content. Those sources retain their own terms and attribution.

The optional compatibility test uses Node.js and a temporary copy of [ssh2](https://github.com/mscdex/ssh2) as a loopback test server. Neither ships with the application.
