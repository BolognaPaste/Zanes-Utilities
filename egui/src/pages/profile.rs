//! Home's data controls. The profile may contain unrelated files, recovery backups and vaults.
use super::shred::ShredPage;
use crate::theme;
use eframe::egui::{Context, Id, Modal};
use std::{fs, io, os::windows::fs::MetadataExt, path::Path, thread, time::Duration};

#[derive(Default)]
pub struct Profile {
    pub open: bool,
    confirm: bool,
    audio: bool,
    pub result: Option<String>,
}

impl Profile {
    pub fn show(&mut self, ctx: &Context, shred: &mut ShredPage, busy: bool) -> Option<bool> {
        if !self.open {
            return None;
        }
        let mut action = None;
        let mut cancel = false;
        let modal = Modal::new(Id::unique("profile-data")).frame(theme::card().fill(theme::pal().window)).show(ctx, |ui| {
            ui.set_width(440.);
            if self.confirm {
                theme::title(ui, "Reset app data?");
                ui.label("This closes active sessions and permanently deletes settings, saved SSH hosts, your game list and artwork, remembered folders, past scans, shredding stats, Jellyfin sign-in and browsing data for web games and FMHY.");
                ui.add_space(8.);
                ui.label(theme::muted("Keeps your password, vaults, chat, voice, optimizer backups, games, downloads and original media."));
                ui.add_space(8.);
                ui.checkbox(&mut self.audio, "Also delete converted audio copies");
                if busy {
                    ui.label(theme::muted("Wait for running tasks to finish before resetting."));
                }
                ui.horizontal(|ui| {
                    cancel = ui.button("Cancel").clicked();
                    if ui.add_enabled(!busy, theme::danger_button("Delete app data")).clicked() {
                        action = Some(self.audio);
                    }
                });
            } else {
                theme::title(ui, "Manage data");
                if let Some(message) = &self.result { ui.label(message); }
                ui.add_enabled_ui(!busy, |ui| shred.totals_view(ui));
                ui.separator();
                ui.horizontal(|ui| {
                    cancel = ui.button("Close").clicked();
                    if ui.button("Reset app data…").clicked() {
                        self.result = None;
                        self.confirm = true;
                    }
                });
            }
        });
        if cancel || modal.should_close() || action.is_some() {
            *self = Self::default();
        }
        action
    }
}

// Only descend through real directories, including on Windows where a junction isn't a symlink.
fn exists(path: &Path, directory: bool) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_attributes() & 0x400 != 0 || m.is_dir() != directory => Err(io::Error::other("Unexpected link or file type")),
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    if exists(path, false)? {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn clear_cache(dir: &Path, matches: impl Fn(&str) -> bool) -> io::Result<()> {
    if exists(dir, true)? {
        for item in fs::read_dir(dir)? {
            let item = item?;
            if item.file_name().to_str().is_some_and(&matches) {
                remove_file(&item.path())?;
            }
        }
    }
    Ok(())
}

fn browser(root: &Path, folder: &str) -> io::Result<()> {
    let mut path = root.to_owned();
    for part in folder.split('/').chain(["EBWebView"]) {
        path.push(part);
        if !exists(&path, true)? {
            return Ok(());
        }
    }
    // WebView2 sometimes holds its database open briefly after the window closes.
    for _ in 0..20 {
        if fs::remove_dir_all(&path).is_ok() || !exists(&path, true)? {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    fs::remove_dir_all(path)
}

#[cfg(test)]
fn reset(dir: &Path, games: &Path, audio: bool) -> Vec<String> {
    reset_with(dir, games, audio, &zanes_utilities::protect::Protection::none())
}

pub fn reset_with(dir: &Path, games: &Path, audio: bool, profile: &zanes_utilities::protect::Protection) -> Vec<String> {
    let mut failed = Vec::new();
    let marker = if profile.is_database() { zanes_utilities::protect::DATABASE_FILE } else { zanes_utilities::keystore::LOC };
    if !exists(dir, true).unwrap_or(false) || !exists(&dir.join(marker), false).unwrap_or(false) {
        return vec!["unrecognized profile".into()];
    }
    if profile.is_database() && (profile.dir() != Some(dir) || profile.reset_profile().is_err()) {
        return vec!["encrypted profile".into()];
    }
    for name in ["history.json", "settings.json", "library.json", "library-folders.json", "shred-stats.json"] {
        for file in [name.to_owned(), format!("{name}.tmp")] {
            if remove_file(&dir.join(&file)).is_err() {
                failed.push(file);
            }
        }
    }
    if clear_cache(&dir.join("art"), |s| {
        let name = s.strip_suffix(".tmp").unwrap_or(s);
        name.strip_suffix("-cover.bin")
            .or_else(|| name.strip_suffix("-header.bin"))
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()))
    })
    .is_err()
    {
        failed.push("game artwork".into());
    }
    if audio
        && clear_cache(&dir.join("video-audio-fixed"), |s| {
            s.strip_suffix(".mp4").is_some_and(|id| id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit()))
        })
        .is_err()
    {
        failed.push("converted audio".into());
    }
    for folder in ["LocalPlayer", "Jellyfin", "FMHY/Directory", "FMHY/Sites"] {
        if browser(dir, folder).is_err() {
            failed.push(folder.into());
        }
    }
    match exists(games, true) {
        Ok(true) => {
            for folder in ["Coolmath", "WebGames"] {
                if browser(games, folder).is_err() {
                    failed.push(folder.into());
                }
            }
        }
        Err(_) => failed.push("game browser data".into()),
        Ok(false) => {}
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn reset_requires_confirmation_and_can_be_cancelled() {
        let mut h =
            Harness::builder().with_size([900., 700.]).with_accessibility_check(false).with_context_setup(theme::install).build_ui_state(
                |ui, (dialog, shred, request): &mut (Profile, ShredPage, Option<bool>)| {
                    if let Some(audio) = dialog.show(ui.ctx(), shred, false) {
                        *request = Some(audio);
                    }
                },
                (Profile { open: true, ..Default::default() }, ShredPage::new(std::path::PathBuf::new()), None),
            );
        h.run_steps(4);
        h.get_by_label("Reset app data…").click();
        h.run_steps(4);
        assert_eq!(h.state().2, None);
        h.get_by_label("Cancel").click();
        h.run_steps(4);
        assert!(!h.state().0.open);
        assert_eq!(h.state().2, None);
        h.state_mut().0.open = true;
        h.run_steps(4);
        h.get_by_label("Reset app data…").click();
        h.run_steps(4);
        h.get_by_label("Also delete converted audio copies").click();
        h.run_steps(3);
        h.get_by_label("Delete app data").click();
        h.run_steps(4);
        assert_eq!(h.state().2, Some(true));
    }

    #[test]
    fn reset_only_removes_native_data_and_respects_audio_choice() {
        let dir = std::env::temp_dir().join(format!("zu-reset-{:016x}", getrandom::u64().unwrap()));
        fs::create_dir(&dir).unwrap();
        let remove = [
            "settings.json",
            "library.json.tmp",
            "library-folders.json",
            "history.json",
            "shred-stats.json",
            "art/123-header.bin",
            "WebGames/EBWebView/a",
            "Coolmath/EBWebView/b",
            "FMHY/Sites/EBWebView/file",
            "Jellyfin/EBWebView/db",
        ];
        let keep = [
            "app-lock.json",
            "art/notes.txt",
            "chat/state.json",
            "optimizer-backup.json",
            "private.zuv",
            "WebGames/other",
            "video-audio-fixed/original.mp4",
        ];
        let audio = "video-audio-fixed/abcdef0123456789.mp4";
        for f in remove.into_iter().chain(keep).chain([audio]) {
            let p = dir.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "example").unwrap();
        }
        assert!(!reset(&dir, &dir, true).is_empty());
        assert!(dir.join("settings.json").exists());
        fs::write(dir.join("zu-loc.bin"), "keys").unwrap();
        assert!(reset(&dir, &dir, false).is_empty());
        assert!(remove.iter().all(|f| !dir.join(f).exists()));
        assert!(dir.join(audio).exists());
        assert!(reset(&dir, &dir, true).is_empty());
        assert!(!dir.join(audio).exists());
        assert!(keep.iter().all(|f| dir.join(f).is_file()));
        assert!(dir.join("zu-loc.bin").is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reset_never_enters_browser_junctions() {
        let dir = std::env::temp_dir().join(format!("zu-link-{:016x}", getrandom::u64().unwrap()));
        let target = dir.join("other");
        fs::create_dir_all(target.join("EBWebView")).unwrap();
        fs::write(dir.join("zu-loc.bin"), "keys").unwrap();
        let link = dir.join("WebGames");
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&target).output().unwrap().status.success());
        assert_eq!(reset(&dir, &dir, false), ["WebGames"]);
        assert!(target.join("EBWebView").exists());
        fs::remove_dir(link).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
