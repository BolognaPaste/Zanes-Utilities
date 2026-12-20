//! File shredder: the protected-folder guard (ported from test/unit/shredder-guard.test.js), real shredding inside a
//! throwaway folder, the running totals and the texts.
#![cfg(windows)]

use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use zanes_utilities::shred::{
    Event, Failure, NAME_CHARS, Outcome, PASSES, Pass, Protected, Stats, Totals, count_text, is_protected, rand_name, shred, size_text,
};

/// A throwaway folder under the temp folder. Everything the tests shred lives in one of these.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("zu-shred-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert!(!is_protected(&root), "the temp folder must be shreddable for these tests");
        Self(root)
    }

    fn path(&self, relative: &str) -> PathBuf {
        relative.split('/').filter(|part| !part.is_empty()).fold(self.0.clone(), |path, part| path.join(part))
    }

    fn file(&self, relative: &str, content: &[u8]) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Shreds paths, refusing anything outside this sandbox so a mistake in a test can never reach real files.
    fn shred(&self, paths: &[PathBuf]) -> (Outcome, Vec<Event>) {
        assert!(paths.iter().all(|p| p.starts_with(&self.0) && *p != self.0), "tests only shred inside their sandbox");
        let mut events = Vec::new();
        let outcome = shred(paths, &AtomicBool::new(false), |event| events.push(event));
        (outcome, events)
    }

    /// The names left directly inside a folder of the sandbox.
    fn names(&self, relative: &str) -> Vec<String> {
        let mut names: Vec<String> =
            fs::read_dir(self.path(relative)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A junction (a folder link that needs no special rights) at `link` pointing to `target`.
fn junction(link: &Path, target: &Path) {
    let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
    assert!(made.status.success(), "mklink failed: {}", String::from_utf8_lossy(&made.stderr));
}

// ---------------------------------------------------------------------------------------------------------------------
// The guard

/// A made-up PC, so the guard is tested without touching real system folders.
fn fake_pc() -> Protected {
    let env = |key: &str| {
        Some(
            match key {
                "SystemRoot" => r"X:\fake\Windows",
                "ProgramFiles" => r"X:\fake\Program Files",
                "ProgramData" => r"X:\fake\ProgramData",
                "USERPROFILE" => r"X:\fake\Users\sam",
                "APPDATA" => r"X:\fake\Users\sam\AppData\Roaming",
                "LOCALAPPDATA" => r"X:\fake\Users\sam\AppData\Local",
                _ => return None,
            }
            .to_owned(),
        )
    };
    Protected::new(env, Some(PathBuf::from(r"X:\fake\Users\sam")))
}

fn covered(path: &str) -> bool {
    fake_pc().covers(Path::new(path))
}

#[test]
fn the_overwrite_scheme_is_five_passes() {
    assert_eq!(PASSES, [Pass::Fill(0x00), Pass::Fill(0xff), Pass::Random, Pass::Fill(0xaa), Pass::Random]);
}

#[test]
fn drive_roots_the_home_folder_and_its_parent_are_protected() {
    for path in [r"X:\", "x:", "X:/", r"Q:\", r"X:\fake\Users\sam", r"X:\fake\Users\sam\", r"X:\fake\Users"] {
        assert!(covered(path), "{path} should be protected");
    }
}

#[test]
fn a_folder_that_contains_a_protected_folder_is_protected_too() {
    assert!(covered(r"X:\fake"));
    assert!(covered(r"X:\fake\Users\sam\AppData"));
}

#[test]
fn windows_and_program_folders_are_protected() {
    for path in [
        r"X:\fake\Windows",
        r"x:\FAKE\windows\System32\cmd.exe",
        "X:/fake/Windows/",
        r"X:\fake\Program Files",
        r"X:\fake\ProgramData",
        r"X:\fake\Users\sam\AppData\Roaming",
        r"X:\fake\Users\sam\AppData\Local",
    ] {
        assert!(covered(path), "{path} should be protected");
    }
    // Only the Windows folder protects what is inside it; a program's own folder can be shredded.
    assert!(!covered(r"X:\fake\Program Files\Some App\data.bin"));
    assert!(!covered(r"X:\fake\Users\sam\AppData\Roaming\Game\save.dat"));
    // A name that merely starts the same is a different folder.
    assert!(!covered(r"X:\fake\WindowsOld\file.txt"));
}

#[test]
fn a_normal_file_inside_a_user_work_folder_is_not_protected() {
    assert!(!covered(r"X:\fake\Users\sam\Documents\scratch\secret.txt"));
    assert!(!covered(r"X:\fake\Users\other"));
}

#[test]
fn odd_spellings_of_a_protected_path_are_still_protected() {
    assert!(covered(r"\\?\X:\fake\Windows\notepad.exe"));
    assert!(covered(r"X:\fake\Users\sam\Documents\.."));
    assert!(covered(r"X:\fake\Program Files\App\..\"));
    assert!(!covered(r"X:\fake\Users\sam\Documents\..\..\other"));
}

#[test]
fn the_windows_folder_is_protected_even_when_the_environment_does_not_name_it() {
    let bare = Protected::new(|_| None, None);
    assert!(bare.covers(Path::new(r"C:\Windows\System32\drivers")));
    assert!(bare.covers(Path::new(r"C:\")));
    assert!(!bare.covers(Path::new(r"C:\Stuff\file.txt")));
}

#[test]
fn a_link_that_leads_to_a_protected_folder_is_protected() {
    let sandbox = Sandbox::new("guard-link");
    let vip = sandbox.dir("vip");
    let link = sandbox.path("link");
    junction(&link, &vip);
    let guard = Protected::new(|key| (key == "ProgramFiles").then(|| vip.to_string_lossy().into_owned()), None);
    assert!(guard.covers(&vip));
    assert!(guard.covers(&link));
    assert!(!guard.covers(&sandbox.dir("other")));
    fs::remove_dir(&link).unwrap();
}

#[test]
fn protected_folders_configured_through_an_alias_also_cover_their_real_paths() {
    // Exercise different spellings of the same location even on volumes without 8.3 names.
    let sandbox = Sandbox::new("guard-alias");
    let real = sandbox.dir("real");
    let programs = sandbox.dir("real/Programs");
    let system = sandbox.dir("real/Windows");
    let child = sandbox.file("real/Windows/example.txt", b"fixture");
    let alias = sandbox.path("alias");
    let second = sandbox.path("second");
    junction(&alias, &real);
    junction(&second, &programs);
    let guard = Protected::new(
        |key| match key {
            "ProgramFiles" => Some(alias.join("Programs").to_string_lossy().into_owned()),
            "SystemRoot" => Some(alias.join("Windows").to_string_lossy().into_owned()),
            _ => None,
        },
        None,
    );
    assert!(guard.covers(&alias.join("Programs")));
    assert!(guard.covers(&programs));
    assert!(guard.covers(&second));
    assert!(guard.covers(&real));
    assert!(guard.covers(&system));
    assert!(guard.covers(&child));
    assert!(!guard.covers(&sandbox.dir("real/Other")));
    assert!(!guard.covers(&sandbox.dir("real/Programs/Example")));
}

#[test]
fn this_pc_protects_its_real_folders() {
    let home = std::env::home_dir().expect("a home folder");
    assert!(is_protected(&home));
    assert!(is_protected(home.parent().unwrap()));
    assert!(is_protected(Path::new(&std::env::var("SystemRoot").unwrap()).join("System32").join("cmd.exe").as_path()));
    assert!(!is_protected(&home.join("Documents").join("scratch").join("secret.txt")));
}

// ---------------------------------------------------------------------------------------------------------------------
// Scrambled names

#[test]
fn scrambled_names_have_the_requested_length_and_use_only_lowercase_letters_and_digits() {
    for len in [0, 1, 8, 200] {
        let name = rand_name(len).unwrap();
        assert_eq!(name.len(), len);
        assert!(name.bytes().all(|b| NAME_CHARS.contains(&b)), "{name}");
    }
}

#[test]
fn scrambled_names_use_every_character_equally_often() {
    // 360,000 draws give 10,000 per character; 6% is six standard deviations. A byte % 36 puts a-d about 12.5% over.
    let mut counts = [0u32; 256];
    for byte in rand_name(360_000).unwrap().bytes() {
        counts[usize::from(byte)] += 1;
    }
    for c in NAME_CHARS {
        let n = counts[usize::from(*c)];
        assert!(n.abs_diff(10_000) < 600, "{} came up {n} times", char::from(*c));
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Shredding

#[test]
fn a_file_is_shredded_and_nothing_is_left_behind() {
    let sandbox = Sandbox::new("file");
    let file = sandbox.file("secret.txt", b"abc");
    let keep = sandbox.file("keep.txt", b"keep me");

    let (outcome, events) = sandbox.shred(std::slice::from_ref(&file));
    assert_eq!(outcome, Outcome { files: 1, folders: 0, bytes: 3, failed: vec![], cancelled: false });
    assert_eq!(events.first(), Some(&Event::File { name: "secret.txt".to_owned(), index: 1, count: 1, pass: 1, done: 0, total: 15 }));
    assert_eq!(events.last(), Some(&Event::Folders));
    // No renamed leftover either: only the untouched neighbour remains.
    assert_eq!(sandbox.names(""), ["keep.txt"]);
    assert_eq!(fs::read(keep).unwrap(), b"keep me");
}

#[test]
fn a_folder_is_shredded_with_everything_inside_it() {
    let sandbox = Sandbox::new("tree");
    sandbox.file("top/a.txt", b"12345");
    sandbox.file("top/empty.bin", b"");
    sandbox.file("top/inner/deep/b.bin", &[7u8; 5000]);
    sandbox.dir("top/inner/hollow");
    let locked = sandbox.file("top/read-only.txt", b"cannot write me");
    let mut permissions = fs::metadata(&locked).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&locked, permissions).unwrap();
    // A hidden data stream attached to a file, as downloads have.
    fs::write(format!("{}:secret", sandbox.path("top/a.txt").display()), b"hidden stream").unwrap();

    let (outcome, _) = sandbox.shred(&[sandbox.path("top")]);
    assert_eq!(outcome.failed, vec![]);
    assert_eq!((outcome.files, outcome.folders, outcome.bytes), (4, 4, 5 + 5000 + 15));
    assert!(!outcome.cancelled);
    assert!(sandbox.names("").is_empty());
}

#[test]
fn an_item_listed_twice_or_inside_a_listed_folder_is_shredded_once() {
    let sandbox = Sandbox::new("twice");
    let inner = sandbox.file("top/a.txt", b"12345");
    let top = sandbox.path("top");
    let (outcome, _) = sandbox.shred(&[top.clone(), inner, top]);
    assert_eq!(outcome, Outcome { files: 1, folders: 1, bytes: 5, failed: vec![], cancelled: false });
}

#[test]
fn a_link_is_removed_without_touching_what_it_points_at() {
    let sandbox = Sandbox::new("link");
    let precious = sandbox.file("outside/precious.txt", b"do not shred");
    sandbox.file("top/a.txt", b"12345");
    junction(&sandbox.path("top/link"), &sandbox.path("outside"));

    let (outcome, _) = sandbox.shred(&[sandbox.path("top")]);
    assert_eq!(outcome, Outcome { files: 1, folders: 1, bytes: 5, failed: vec![], cancelled: false });
    assert_eq!(sandbox.names(""), ["outside"]);
    assert_eq!(fs::read(precious).unwrap(), b"do not shred");
}

#[test]
fn a_file_in_use_is_reported_and_its_folder_is_kept() {
    let sandbox = Sandbox::new("busy");
    let busy = sandbox.file("top/busy.txt", b"in use");
    sandbox.file("top/free.txt", b"free");
    // Another program holding the file open without allowing it to be deleted or renamed.
    const SHARE_READ_WRITE: u32 = 3;
    let holder = fs::OpenOptions::new().read(true).share_mode(SHARE_READ_WRITE).open(&busy).unwrap();

    let (outcome, _) = sandbox.shred(&[sandbox.path("top")]);
    assert_eq!((outcome.files, outcome.folders, outcome.bytes), (1, 0, 4));
    // The file is listed once under its real name; the folder that still holds it is not listed again.
    assert_eq!(outcome.failed.len(), 1, "{:?}", outcome.failed);
    assert_eq!(outcome.failed[0].path, busy);
    assert!(!outcome.failed[0].error.is_empty());
    assert_eq!(sandbox.names("top"), ["busy.txt"]);
    drop(holder);
}

#[test]
fn missing_and_protected_items_are_reported_and_the_rest_is_still_shredded() {
    let sandbox = Sandbox::new("missing");
    let real = sandbox.file("real.txt", b"12345");
    let missing = sandbox.path("never-existed.txt");
    // A drive root is always protected; this one does not exist, so nothing could happen to it anyway.
    let root = PathBuf::from(r"Q:\");

    let mut events = Vec::new();
    let outcome = shred(&[missing.clone(), root.clone(), real], &AtomicBool::new(false), |event| events.push(event));
    assert_eq!((outcome.files, outcome.bytes), (1, 5));
    assert_eq!(outcome.failed.len(), 2);
    assert_eq!(outcome.failed[0].path, missing);
    assert_eq!(outcome.failed[1], Failure { path: root, error: "This is a protected system location.".to_owned() });
    assert!(sandbox.names("").is_empty());
}

#[test]
fn stopping_leaves_the_current_file_under_its_real_name_and_keeps_the_folders() {
    let sandbox = Sandbox::new("stop");
    sandbox.file("top/a.txt", b"12345");
    sandbox.file("top/b.txt", b"67890");
    let stop = AtomicBool::new(false);
    // Stop as soon as the first file is announced, before anything is written.
    let outcome = shred(&[sandbox.path("top")], &stop, |_| stop.store(true, Ordering::Relaxed));
    assert_eq!(outcome, Outcome { files: 0, folders: 0, bytes: 0, failed: vec![], cancelled: true });
    assert_eq!(sandbox.names("top"), ["a.txt", "b.txt"]);
    assert_eq!(fs::read(sandbox.path("top/a.txt")).unwrap(), b"12345");
}

// ---------------------------------------------------------------------------------------------------------------------
// Totals and texts

#[test]
fn totals_add_up_survive_a_reload_and_can_be_reset() {
    let sandbox = Sandbox::new("stats");
    let file = sandbox.path("nested/shred-stats.json");
    let mut stats = Stats::load(&file);
    assert_eq!(stats.totals, Totals::default());
    assert!(stats.totals.is_empty());

    stats.record(&Outcome { files: 2, folders: 1, bytes: 1500, ..Outcome::default() }, 1000);
    stats.record(&Outcome { files: 1, bytes: 500, ..Outcome::default() }, 2000);
    // A shred that removed nothing does not count and does not move the date.
    stats.record(&Outcome { cancelled: true, ..Outcome::default() }, 3000);
    assert!(!stats.save_failed);
    assert_eq!(Stats::load(&file).totals, Totals { bytes: 2000, files: 3, folders: 1, last: 2000 });

    stats.reset();
    assert!(!stats.save_failed && stats.totals.is_empty());
    assert!(!file.exists());
    stats.reset();
    assert!(!stats.save_failed, "resetting twice is fine");
}

#[test]
fn a_damaged_or_partial_totals_file_loads_what_it_can() {
    let sandbox = Sandbox::new("stats-bad");
    assert_eq!(Stats::load(sandbox.file("a.json", b"{not json")).totals, Totals::default());
    assert_eq!(Stats::load(sandbox.file("b.json", br#"{"files":4,"extra":true}"#)).totals, Totals { files: 4, ..Totals::default() });
}

#[test]
fn sizes_read_like_the_original() {
    for (bytes, text) in [
        (0, "0 B"),
        (1, "1 B"),
        (1023, "1023 B"),
        (1024, "1.00 KB"),
        (1152, "1.13 KB"),
        (1536, "1.50 KB"),
        (10_240, "10.0 KB"),
        (10_291, "10.0 KB"),
        (102_400, "100 KB"),
        (104_806, "102 KB"),
        (1_048_575, "1024 KB"),
        (1_048_576, "1.00 MB"),
        (5_368_709, "5.12 MB"),
        (123_456_789, "118 MB"),
        (1_099_511_627_776, "1.00 TB"),
        (1 << 50, "1024 TB"),
        (1 << 53, "8192 TB"),
    ] {
        assert_eq!(size_text(bytes), text, "{bytes} bytes");
    }
}

#[test]
fn counts_have_thousands_separators() {
    for (n, text) in [(0, "0"), (999, "999"), (1000, "1,000"), (12_345, "12,345"), (1_234_567, "1,234,567")] {
        assert_eq!(count_text(n), text);
    }
}

#[test]
fn the_result_sentence_matches_the_original_wording() {
    let one = Outcome { files: 1, bytes: 3, ..Outcome::default() };
    assert_eq!(one.summary(), "Shredded 1 file (3 B, 5 passes each).");
    let many = Outcome { files: 12, folders: 1, bytes: 1536, ..Outcome::default() };
    assert_eq!(many.summary(), "Shredded 12 files and 1 folder (1.50 KB, 5 passes each).");
    let stopped = Outcome { files: 0, folders: 2, bytes: 0, cancelled: true, ..Outcome::default() };
    assert_eq!(stopped.summary(), "Stopped. Shredded 0 files and 2 folders (0 B, 5 passes each).");
}
