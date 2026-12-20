# Using Zane’s Utilities

[Back to the README](../README.md) · [Testing and compatibility](../egui/PARITY.md)

## Getting around

Home shows favorite games, recent activity and links to your tools. Use the Home button in the sidebar to return here. In Cyberdeck, hover over the ticker to pause it or drag it to scroll. Choose **View skyline** for the full scene and press **Esc** to return. **Skin** switches between Cyberdeck and Bridge. **Motion** turns the animated effects on or off.

You can start on a specific page. From the repository root, use `cargo run --release -- --page ssh` or launch the executable with the same `--page ssh` arguments. Available page names include `home`, `chat`, `library`, `crash`, `history`, `optimizer`, `media`, `games`, `fmhy`, `drivers`, `phone`, `shred`, `vault`, `ssh` and `settings`. For App lock, use `--page settings --section lock`.

## Games and crash reports

**Game library** finds games from Steam and Epic and accepts standalone executables. Right-click a game to add it to Favorites, organize it into a collection or see its properties. Steam and Epic games use their launchers. The app checks remembered locations again at startup and when you open the library.

Drop a crash log, Windows minidump or Unreal report into **Crash analyzer**. The report lists likely causes and supporting evidence. Use **Past scans** to select two reports and choose **Compare selected**. Look at the faulting module and exception code before deciding whether the crashes share a cause.

**Game optimizer** offers three goals. Start with **Balanced** and review the suggested resolution and frame rate.

- **My games** edits existing Unreal Engine `GameUserSettings.ini` files. Launch the game once and close it before applying changes. Undo restores the first backup, including backups for games you later remove from the list.
- **Windows tweaks** handles Game Mode, background capture and the power plan. Undo restores their previous values. A failed restore keeps the backup for another attempt.
- **Graphics chip** manages Windows GPU choices separately. Use **Remove** there to clear a preference. The other Undo buttons leave GPU choices alone.

## Media and web apps

**Media player** can scan local video folders up to eight levels deep and list up to 5,000 videos. Filter by file name or path. **Play next** follows the filtered order. Use **Refresh** after adding files.

For thumbnails and **Fix audio**, place `ffmpeg.exe` beside the desktop executable. Local Cargo builds also recognize `egui/tools/ffmpeg.exe`. Repair copies the video stream and converts the first audio track to stereo AAC in a temporary MP4. Closing the video removes that copy. Your source file stays intact.

For Jellyfin, enter the server address including any base path. Use **Change server** to remove the remembered address. Sign out through Jellyfin to end that browser session.

**Web games** opens each game in a separate window. GameMonetize and Coolmath have separate WebView2 profiles. Featured games remain visible if the online catalog is unavailable. Playing requires internet access. Blocking changes apply to newly opened players.

**FMHY** has four configurable shortcuts. Choose **Settings → FMHY shortcuts**, edit the addresses and save the links. Leave a name blank to display the hostname. Each shortcut reuses its own window. Change filter preferences in **Settings → Ad blocker** and reload open sites to apply them. Lists refresh weekly. Locking or quitting closes pop-outs and game windows.

## Devices and drivers

In **Phone Link**, choose **Open scrcpy folder**, extract the full Windows scrcpy bundle with ADB and click **Refresh**. Connect an Android phone over a USB data cable and approve debugging on the phone. Select the device and click **Start mirroring**. The app remembers settings, including recording. Screenshots and recordings go to `Downloads\ZanesUtilities`. **Install APK** asks you to confirm the file and device. Locking or exiting closes the mirror.

**Driver updater** checks Windows Update at startup by default. Automatic installation is off by default. Review the offered drivers before selecting them. Installation requests administrator approval and accepts the selected driver licenses. Windows is asked for a restore point by default. If that request fails, installation can continue with a warning.

Use **Installed drivers** to search by device, manufacturer, class or version. **Manufacturers** compares available release information from NVIDIA, AMD and Intel. Check model compatibility before installing. Supported NVIDIA downloads go to `Downloads\ZanesUtilities`. Windows checks the signature after download and before launch.

## Chat, voice and SSH

**Chat** can host a room or join another server. Friends can open the host address in a browser. Use a password before creating a public link with cloudflared. Mumble provides voice chat separately. The browser client is embedded in the Rust executable.

**SSH terminal** supports six tabs. Verify the host fingerprint with the server owner on first connection. If it changes, the app refuses the connection. After confirming a legitimate change, choose **Forget** under **Trusted servers** and connect again. Saved profiles exclude passwords, passphrases and key contents.

- Drag to select text. **Ctrl+C** copies a selection or interrupts the remote command if nothing is selected. **Ctrl+V** pastes.
- **Shift+Page Up** and **Shift+Page Down** scroll terminal history. **Ctrl+L** locks the app. Switching pages keeps connections open. Locking or quitting closes them.
- **Files** opens SFTP on the current connection. Downloads preserve both files on a name conflict. Uploads skip existing files unless you choose replacement, which needs server support for atomic rename. Cancelling keeps completed files.

## Privacy and storage

**App lock** protects access to the app. Configure it under **Settings → App lock**. **Data protection** controls the keys for saved data. The native profile lives in `%APPDATA%\Zanes Utilities Native`. The default game browser profiles live in `%LOCALAPPDATA%\Zanes Utilities Native`. WebView2 manages site storage separately from encrypted preferences. Use `--data-dir <folder>` for an isolated profile, including game browser data.

**Encrypted vault** stores files in a password-protected `.zvault`. Locking the app locks an open vault. **File shredder** permanently deletes the items you confirm. Review the full selection before proceeding.

**Home → Manage data** offers separate controls for clearing shredding totals and resetting the native profile. Reset clears settings, trusted SSH hosts, game lists, covers, past scans, shredding stats and browser sessions. It keeps your app lock, encryption keys, vaults, downloads, original files, chat and voice data, and optimizer backups. Converted audio copies have their own checkbox. The older desktop profile stays separate.

**Settings → Diagnostics** previews a local JSON report before you copy or save it. The app does not upload the report.
