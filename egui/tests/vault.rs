//! Encrypted vault: the cases of test/unit/vault.test.js against the Rust port, more around adding and extracting,
//! and a test that swaps vault files with the Electron app's own code in both directions.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use zanes_utilities::vault::{
    CHUNK, Entry, Error, HEADER, LOG_N, OVERHEAD, Vault, check_password, chunk_aad, index_text, new_vault_path, parse_index, record_bytes,
    safe_parts, seal, strength, unseal, weak_password,
};

const PW: &str = "correct horse battery staple";
/// The lowest scrypt cost the format allows, so most tests take milliseconds instead of seconds.
const FAST: u8 = 14;

/// A throwaway folder under the temp folder, removed when the test ends.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("zu-vault-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn path(&self, relative: &str) -> PathBuf {
        relative.split('/').fold(self.0.clone(), |path, part| path.join(part))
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
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Bytes that look random but are the same every run.
fn noise(len: usize, mut seed: u32) -> Vec<u8> {
    (0..len)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        })
        .collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

fn go() -> AtomicBool {
    AtomicBool::new(false)
}

fn ids(vault: &Vault) -> Vec<String> {
    vault.files().iter().map(|file| file.id.clone()).collect()
}

fn names(vault: &Vault) -> Vec<&str> {
    let mut names: Vec<&str> = vault.files().iter().map(|file| file.name.as_str()).collect();
    names.sort_unstable();
    names
}

fn message(result: Result<impl std::fmt::Debug, Error>) -> String {
    result.expect_err("this should fail").to_string()
}

// ---------------------------------------------------------------------------------------------------------------------
// The pieces

#[test]
fn weak_password_rejects_short_alphabets_digits_only_common_and_sequential_passwords() {
    for pw in ["aaaaaaaaaaaa", "123456789012", "password", "abcdefghijkl", "qwertyuiop", "Password123!", "12 34 56 78 90"] {
        assert!(weak_password(pw), "{pw}");
    }
    for pw in [PW, "tr0ub4dor&3-plus-words", "Zebra Kettle 91 Orbit"] {
        assert!(!weak_password(pw), "{pw}");
    }
}

#[test]
fn a_new_password_must_be_long_and_hard_to_guess() {
    assert_eq!(message(check_password("", false)), "Enter the password.");
    assert_eq!(message(check_password("short", true)), "Use at least 12 characters. A long passphrase of several words is best.");
    assert_eq!(
        message(check_password("passwordpassword1", true)),
        "That password is too easy to guess. Use a longer passphrase made of several unrelated words."
    );
    assert_eq!(message(check_password(&"x".repeat(513), false)), "That password is too long (512 characters at most).");
    // Opening only needs something typed; the strict rules are for new passwords.
    assert!(check_password("short", false).is_ok());
    assert!(check_password(PW, true).is_ok());
}

#[test]
fn the_strength_meter_counts_length_case_digits_and_symbols() {
    assert_eq!(strength(""), (0, "Enter a password"));
    assert_eq!(strength("abc"), (0, ""));
    assert_eq!(strength("abcdefgh"), (1, "Weak"));
    assert_eq!(strength("abcdefghijkl"), (2, "Fair"));
    assert_eq!(strength("Abcdefghijkl"), (3, "Good"));
    assert_eq!(strength("Abcdefghijk1"), (4, "Strong"));
    assert_eq!(strength("Abcdefghij1!"), (5, "Very strong"));
}

#[test]
fn safe_parts_neutralises_traversal_reserved_names_and_illegal_characters() {
    assert_eq!(safe_parts("a/../b"), ["a", "_", "b"]);
    assert_eq!(safe_parts("CON.txt"), ["_CON.txt"]);
    assert_eq!(safe_parts("dir/na<me>?.txt."), ["dir", "na_me__.txt"]);
    assert_eq!(safe_parts(".."), ["_"]);
    assert_eq!(safe_parts("a//b\\c:d"), ["a", "_", "b_c_d"]);
    assert_eq!(safe_parts("lpt1"), ["_lpt1"]);
    assert_eq!(safe_parts("tab\there. "), ["tab_here"]);
}

#[test]
fn record_bytes_accounts_for_the_28_bytes_of_overhead_per_1_mb_chunk() {
    assert_eq!(record_bytes(0), 0);
    assert_eq!(record_bytes(1), 1 + OVERHEAD);
    assert_eq!(record_bytes(CHUNK), CHUNK + OVERHEAD);
    assert_eq!(record_bytes(CHUNK + 1), CHUNK + 1 + 2 * OVERHEAD);
}

#[test]
fn chunk_records_round_trip_and_are_bound_to_chunk_index_and_last_chunk_flag() {
    let key: [u8; 32] = noise(32, 1).try_into().unwrap();
    let id: [u8; 16] = noise(16, 2).try_into().unwrap();
    let data = noise(1000, 3);
    let record = seal(&key, &chunk_aad(&id, 3, true), &data).unwrap();
    assert_eq!(record.len() as u64, 1000 + OVERHEAD);
    assert_eq!(*unseal(&key, &chunk_aad(&id, 3, true), &record).unwrap(), data);
    assert!(unseal(&key, &chunk_aad(&id, 4, true), &record).is_none(), "moved chunk");
    assert!(unseal(&key, &chunk_aad(&id, 3, false), &record).is_none(), "truncation flag");
    let mut bad = record.clone();
    bad[20] ^= 1;
    assert!(unseal(&key, &chunk_aad(&id, 3, true), &bad).is_none(), "flipped bit");
    assert!(unseal(&key, &chunk_aad(&id, 3, true), &record[..20]).is_none(), "too short to be a record");
    // Every record gets a fresh nonce, so sealing the same data twice gives different bytes.
    assert_ne!(seal(&key, b"", &data).unwrap(), seal(&key, b"", &data).unwrap());
}

#[test]
fn parse_index_accepts_a_valid_index_and_rejects_out_of_range_or_malformed_entries() {
    let ok = Entry { id: "a".repeat(32), name: "x.txt".to_owned(), size: 10, mtime: 1, off: HEADER };
    let size = HEADER + record_bytes(10);
    assert_eq!(parse_index(&index_text(std::slice::from_ref(&ok)), size).unwrap(), vec![ok.clone()]);
    assert_eq!(
        index_text(std::slice::from_ref(&ok)),
        format!(r#"{{"v":1,"files":[{{"id":"{}","name":"x.txt","size":10,"mtime":1,"off":128}}]}}"#, ok.id)
    );

    let damaged = |text: &str, size: u64| assert_eq!(message(parse_index(text, size)), "The vault index is damaged.", "{text}");
    damaged(&index_text(std::slice::from_ref(&ok)), size - 1);
    damaged(r#"{"v":2,"files":[]}"#, size);
    damaged(r#"{"v":1}"#, size);
    damaged("not json", size);
    damaged(&index_text(&[Entry { id: "zz".to_owned(), ..ok.clone() }]), size);
    damaged(&index_text(&[Entry { id: "A".repeat(32), ..ok.clone() }]), size);
    damaged(&index_text(&[Entry { off: 5, ..ok.clone() }]), size);
    damaged(&index_text(&[Entry { name: String::new(), ..ok.clone() }]), size);
    damaged(&index_text(&[Entry { name: "n".repeat(1025), ..ok.clone() }]), u64::MAX);
    damaged(&index_text(&[Entry { size: u64::MAX, ..ok.clone() }]), u64::MAX);
    damaged(r#"{"v":1,"files":[{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","name":"x","size":1.5,"mtime":0,"off":128}]}"#, 1 << 20);
    // A missing or odd modified time is read as "unknown", as in the original.
    let loose = r#"{"v":1,"files":[{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","name":"x","size":0,"mtime":"soon","off":128}]}"#;
    assert_eq!(parse_index(loose, HEADER).unwrap()[0].mtime, 0);
}

#[test]
fn a_new_vault_gets_the_zvault_extension_without_overwriting_anything() {
    let sandbox = Sandbox::new("path");
    assert_eq!(new_vault_path(&sandbox.path("a.zvault")).unwrap(), sandbox.path("a.zvault"));
    assert_eq!(new_vault_path(&sandbox.path("A.ZVAULT")).unwrap(), sandbox.path("A.ZVAULT"));
    assert_eq!(new_vault_path(&sandbox.path("plain")).unwrap(), sandbox.path("plain.zvault"));
    assert_eq!(new_vault_path(&sandbox.path("notes.txt")).unwrap(), sandbox.path("notes.txt.zvault"));
    sandbox.file("taken.zvault", b"x");
    assert_eq!(message(new_vault_path(&sandbox.path("taken"))), "taken.zvault already exists. Choose another name.");
}

// ---------------------------------------------------------------------------------------------------------------------
// Whole vaults

#[test]
fn full_round_trip_create_add_lock_reopen_extract_replace_remove_change_password() {
    let sandbox = Sandbox::new("roundtrip");
    let file = sandbox.path("v.zvault");
    let big = noise(CHUNK as usize + 4321, 7);
    let small = b"hello vault".to_vec();
    let big_path = sandbox.file("big.bin", &big);
    let small_path = sandbox.file("small.txt", &small);

    assert!(Vault::create_with_cost(&file, "short", FAST).is_err(), "weak or short password refused");
    assert!(!file.exists());
    let mut vault = Vault::create_with_cost(&file, PW, FAST).unwrap();
    assert_eq!((vault.name().as_str(), vault.files().len(), vault.bytes()), ("v.zvault", 0, 0));

    let added = vault.add(&[big_path, small_path.clone()], &go(), &mut |_| {}).unwrap();
    assert_eq!((added.added, added.replaced, added.failed.len()), (2, 0, 0));
    assert_eq!(names(&vault), ["big.bin", "small.txt"]);
    assert_eq!(vault.bytes(), big.len() as u64 + small.len() as u64);

    let on_disk = fs::read(&file).unwrap();
    assert!(!contains(&on_disk, &small), "plaintext must not appear in the container");
    assert!(!contains(&on_disk, b"small.txt"), "file names must not appear in the container");
    assert!(!contains(&on_disk, &big[..64]));

    // Locking is dropping the vault; reopening needs the password again.
    drop(vault);
    assert_eq!(message(Vault::open(&file, "wrong password here")), "Wrong password, or the vault file is damaged.");
    let mut vault = Vault::open(&file, PW).unwrap();
    assert_eq!(vault.files().len(), 2);

    let out = sandbox.dir("out");
    let extracted = vault.extract(&ids(&vault), &out, &go(), &mut |_| {}).unwrap();
    assert_eq!((extracted.count, extracted.bytes, extracted.cancelled), (2, vault.bytes(), false));
    assert_eq!(fs::read(out.join("big.bin")).unwrap(), big);
    assert_eq!(fs::read(out.join("small.txt")).unwrap(), small);
    // The modified time comes back too (to the millisecond the index keeps).
    let kept = |path: &Path| fs::metadata(path).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    assert_eq!(kept(&out.join("small.txt")), kept(&small_path));

    // Adding a file with the same name replaces it, and the old copy's data leaves the file.
    let before = fs::metadata(&file).unwrap().len();
    fs::write(&small_path, b"v2").unwrap();
    let replaced = vault.add(std::slice::from_ref(&small_path), &go(), &mut |_| {}).unwrap();
    assert_eq!((replaced.added, replaced.replaced), (1, 1));
    assert_eq!(vault.files().len(), 2);
    assert!(fs::metadata(&file).unwrap().len() < before, "the vault was compacted");

    // Remove one file.
    let small_id = vault.files().iter().find(|f| f.name == "small.txt").unwrap().id.clone();
    assert_eq!(vault.remove(std::slice::from_ref(&small_id), &go(), &mut |_| {}).unwrap(), 1);
    assert_eq!(names(&vault), ["big.bin"]);
    assert_eq!(message(vault.remove(&[small_id], &go(), &mut |_| {})), "Nothing was selected.");

    // Change the password, then reopen with the new one only.
    let new = "a totally different passphrase 42";
    assert_eq!(
        message(vault.change_password_with_cost("not the password", new, FAST, &go(), &mut |_| {})),
        "The current password is wrong."
    );
    assert!(vault.change_password_with_cost(PW, "weak", FAST, &go(), &mut |_| {}).is_err());
    vault.change_password_with_cost(PW, new, FAST, &go(), &mut |_| {}).unwrap();
    // The unlocked vault keeps working with its new keys.
    assert_eq!(vault.extract(&ids(&vault), &sandbox.dir("out-live"), &go(), &mut |_| {}).unwrap().count, 1);
    drop(vault);
    assert!(Vault::open(&file, PW).is_err());
    let vault = Vault::open(&file, new).unwrap();

    let out2 = sandbox.dir("out2");
    assert_eq!(vault.extract(&ids(&vault), &out2, &go(), &mut |_| {}).unwrap().count, 1);
    assert_eq!(fs::read(out2.join("big.bin")).unwrap(), big, "data survives re-keying");
    // No temporary file is left next to the vault.
    let left: Vec<String> = fs::read_dir(&sandbox.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(!left.iter().any(|name| name.contains(".tmp-")), "{left:?}");
}

#[test]
fn tampering_is_detected_a_flipped_byte_in_the_header_or_in_the_data_fails_cleanly() {
    let sandbox = Sandbox::new("tamper");
    let file = sandbox.path("t.zvault");
    let source = sandbox.file("a.txt", &noise(5000, 9));
    Vault::create_with_cost(&file, PW, FAST).unwrap().add(&[source], &go(), &mut |_| {}).unwrap();
    let pristine = fs::read(&file).unwrap();

    let mut header = pristine.clone();
    header[60] ^= 0xff;
    fs::write(&file, &header).unwrap();
    assert_eq!(message(Vault::open(&file, PW)), "Wrong password, or the vault file is damaged.");

    // The scrypt cost and the salt are authenticated too.
    let mut salt = pristine.clone();
    salt[20] ^= 1;
    fs::write(&file, &salt).unwrap();
    assert!(Vault::open(&file, PW).is_err());

    let mut pointer = pristine.clone();
    pointer[113] ^= 1;
    fs::write(&file, &pointer).unwrap();
    assert_eq!(message(Vault::open(&file, PW)), "The vault index pointer is damaged.");

    let mut index = pristine.clone();
    let last = index.len() - 1;
    index[last] ^= 1;
    fs::write(&file, &index).unwrap();
    assert_eq!(message(Vault::open(&file, PW)), "The vault index failed its integrity check. The file is damaged or was changed.");

    // Layout: header, the original (now superseded) empty-index record, then file chunk records, then the live index.
    let first_chunk = HEADER as usize + index_text(&[]).len() + OVERHEAD as usize;
    let mut data = pristine.clone();
    data[first_chunk + 10] ^= 0xff;
    fs::write(&file, &data).unwrap();
    let vault = Vault::open(&file, PW).expect("header and index are intact so it opens");
    let out = sandbox.dir("o");
    let extracted = vault.extract(&ids(&vault), &out, &go(), &mut |_| {}).unwrap();
    assert_eq!(extracted.count, 0);
    assert_eq!(extracted.failed.len(), 1);
    assert_eq!(extracted.failed[0].error, "Failed the integrity check. The vault file is damaged or was changed.");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0, "no partial plaintext is left behind");

    fs::write(&file, &pristine[..60]).unwrap();
    assert_eq!(message(Vault::open(&file, PW)), "That file is not a vault.");
    fs::write(&file, vec![b'x'; 200]).unwrap();
    assert_eq!(message(Vault::open(&file, PW)), "That file is not a vault made by Zane's Utilities.");
    let mut newer = pristine.clone();
    newer[6] = 2;
    fs::write(&file, &newer).unwrap();
    assert_eq!(message(Vault::open(&file, PW)), "This vault was made by a newer version of the app.");
    assert_eq!(message(Vault::open(&sandbox.path("missing.zvault"), PW)), "The file could not be found.");
}

#[test]
fn a_new_vault_has_the_documented_header() {
    let sandbox = Sandbox::new("header");
    let file = sandbox.path("h.zvault");
    Vault::create_with_cost(&file, PW, 15).unwrap();
    let bytes = fs::read(&file).unwrap();
    assert_eq!(&bytes[..6], b"ZVAULT");
    assert_eq!(&bytes[6..10], [1, 15, 8, 1], "version, scrypt cost, r, p");
    assert_eq!(&bytes[102..112], [0u8; 10], "the reserved bytes stay empty");
    assert_eq!(u64::from_le_bytes(bytes[112..120].try_into().unwrap()), HEADER, "the index follows the header");
    assert_eq!(bytes.len() as u64, HEADER + index_text(&[]).len() as u64 + OVERHEAD);
    // Two vaults with the same password share nothing: salt, nonce and master key are all random.
    let other = sandbox.path("h2.zvault");
    Vault::create_with_cost(&other, PW, 15).unwrap();
    assert_ne!(fs::read(&other).unwrap()[10..102], bytes[10..102]);
}

#[test]
fn folders_keep_their_structure_and_awkward_items_are_handled() {
    let sandbox = Sandbox::new("folders");
    let file = sandbox.path("in/f.zvault");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    sandbox.file("in/docs/a.txt", b"a");
    sandbox.file("in/docs/deep/er/b.txt", b"bb");
    sandbox.file("in/docs/empty.bin", b"");
    let twin_one = sandbox.file("one/notes.txt", b"first");
    let twin_two = sandbox.file("two/notes.txt", b"second");
    let mut vault = Vault::create_with_cost(&file, PW, FAST).unwrap();

    // The folder that holds the vault is added too: the vault file itself must be left out.
    let added = vault.add(&[sandbox.path("in"), twin_one, twin_two, sandbox.path("nowhere.txt")], &go(), &mut |_| {}).unwrap();
    assert_eq!(names(&vault), ["in/docs/a.txt", "in/docs/deep/er/b.txt", "in/docs/empty.bin", "notes (2).txt", "notes.txt"]);
    assert_eq!(added.added, 5);
    assert_eq!(added.failed.len(), 1);
    assert_eq!(added.failed[0].error, "The file could not be found.");
    assert!(added.failed[0].what.ends_with("nowhere.txt"));

    // Extracting twice into the same place keeps both copies.
    let out = sandbox.dir("out");
    let picked = vec![vault.files().iter().find(|f| f.name == "notes.txt").unwrap().id.clone()];
    vault.extract(&picked, &out, &go(), &mut |_| {}).unwrap();
    vault.extract(&picked, &out, &go(), &mut |_| {}).unwrap();
    assert_eq!(fs::read(out.join("notes.txt")).unwrap(), b"first");
    assert_eq!(fs::read(out.join("notes (2).txt")).unwrap(), b"first");

    let everything = vault.extract(&ids(&vault), &out, &go(), &mut |_| {}).unwrap();
    assert_eq!((everything.count, everything.failed.len()), (5, 0));
    assert_eq!(fs::read(out.join("in").join("docs").join("deep").join("er").join("b.txt")).unwrap(), b"bb");
    assert_eq!(fs::read(out.join("in").join("docs").join("empty.bin")).unwrap(), b"");
    assert_eq!(message(vault.extract(&["f".repeat(32)], &out, &go(), &mut |_| {})), "Nothing was selected.");
}

#[cfg(windows)]
#[test]
fn links_are_skipped_when_adding() {
    let sandbox = Sandbox::new("links");
    sandbox.file("outside/private.txt", b"not for the vault");
    sandbox.file("top/a.txt", b"a");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(sandbox.path("top/link"))
        .arg(sandbox.path("outside"))
        .output()
        .unwrap();
    assert!(made.status.success());
    let mut vault = Vault::create_with_cost(&sandbox.path("l.zvault"), PW, FAST).unwrap();
    let added = vault.add(&[sandbox.path("top")], &go(), &mut |_| {}).unwrap();
    assert_eq!(names(&vault), ["top/a.txt"]);
    assert_eq!(added.failed.len(), 1);
    assert_eq!(added.failed[0].error, "Shortcuts and links are skipped.");
    fs::remove_dir(sandbox.path("top/link")).unwrap();
}

#[test]
fn stopping_leaves_the_vault_exactly_as_it_was() {
    let sandbox = Sandbox::new("stop");
    let file = sandbox.path("s.zvault");
    let first = sandbox.file("first.bin", &noise(3000, 4));
    let second = sandbox.file("second.bin", &noise(CHUNK as usize * 2 + 5, 5));
    let mut vault = Vault::create_with_cost(&file, PW, FAST).unwrap();
    vault.add(&[first], &go(), &mut |_| {}).unwrap();
    let before = fs::read(&file).unwrap();

    // Stop as soon as the first progress report arrives, part-way through the big file.
    let stop = go();
    assert_eq!(vault.add(std::slice::from_ref(&second), &stop, &mut |_| stop.store(true, Ordering::Relaxed)), Err(Error::Stopped));
    assert_eq!(fs::read(&file).unwrap(), before, "nothing of the stopped add is left in the file");
    assert_eq!(names(&vault), ["first.bin"]);

    vault.add(&[second], &go(), &mut |_| {}).unwrap();
    let before = fs::read(&file).unwrap();
    let stop = AtomicBool::new(true);
    assert_eq!(vault.remove(&ids(&vault)[..1], &stop, &mut |_| {}), Err(Error::Stopped));
    assert_eq!(vault.change_password_with_cost(PW, "another long passphrase 7", FAST, &stop, &mut |_| {}), Err(Error::Stopped));
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(vault.files().len(), 2);
    let extracted = vault.extract(&ids(&vault), &sandbox.dir("out"), &stop, &mut |_| {}).unwrap();
    assert_eq!((extracted.count, extracted.cancelled), (0, true));
    // The vault still opens with the old password and still holds both files.
    drop(vault);
    assert_eq!(Vault::open(&file, PW).unwrap().files().len(), 2);
}

#[test]
fn progress_counts_up_to_the_total() {
    let sandbox = Sandbox::new("progress");
    let source = sandbox.file("p.bin", &noise(CHUNK as usize + 10, 6));
    let mut vault = Vault::create_with_cost(&sandbox.path("p.zvault"), PW, FAST).unwrap();
    let mut seen = Vec::new();
    vault.add(&[source], &go(), &mut |progress| seen.push(progress)).unwrap();
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|p| p.name == "p.bin" && p.total == CHUNK + 10 && p.done <= p.total));
    assert_eq!(seen[0].done, CHUNK, "the first report comes after the first chunk");
}

// ---------------------------------------------------------------------------------------------------------------------
// Both apps, one file format

/// Runs the Electron app's vault code under Node. Needs `node` on the PATH, as the rest of the repo does.
fn node(args: &[&std::ffi::OsStr], password: &str) -> serde_json::Value {
    let script = Path::new(&std::env::var_os("ZU_COMPAT_FIXTURES").expect("Run tests/interop.ps1")).join("vault-interop.js");
    let run = std::process::Command::new("node")
        .arg(script)
        .args(args)
        .env("ZU_VAULT_PASSWORD", password)
        .output()
        .expect("node must be installed to check the vault against the Electron app");
    assert!(run.status.success(), "vault-interop.js failed: {}", String::from_utf8_lossy(&run.stderr));
    serde_json::from_slice(&run.stdout).expect("the script prints JSON")
}

#[test]
#[ignore = "run tests/interop.ps1 for the external 2.7.0 compatibility fixture"]
fn the_electron_app_and_this_one_read_each_others_vaults() {
    let sandbox = Sandbox::new("interop");
    let big = noise(CHUNK as usize * 2 + 777, 21);
    let big_path = sandbox.file("src/big.bin", &big);
    let note_path = sandbox.file("src/folder/n\u{f6}te.txt", "gr\u{fc}\u{df}e".as_bytes());
    sandbox.file("src/folder/empty", b"");

    // 1. The Electron code makes a vault; this app opens it and gets the same bytes out.
    let theirs = sandbox.path("theirs.zvault");
    let made = node(&[std::ffi::OsStr::new("make"), theirs.as_os_str(), big_path.as_os_str(), sandbox.path("src/folder").as_os_str()], PW);
    assert_eq!(made["added"], 3);
    assert_eq!(fs::read(&theirs).unwrap()[7], LOG_N, "the Electron app uses the full scrypt cost");
    let mut vault = Vault::open(&theirs, PW).unwrap();
    assert_eq!(names(&vault), ["big.bin", "folder/empty", "folder/n\u{f6}te.txt"]);
    let out = sandbox.dir("from-theirs");
    assert_eq!(vault.extract(&ids(&vault), &out, &go(), &mut |_| {}).unwrap().count, 3);
    assert_eq!(fs::read(out.join("big.bin")).unwrap(), big);
    assert_eq!(fs::read(out.join("folder").join("n\u{f6}te.txt")).unwrap(), "gr\u{fc}\u{df}e".as_bytes());

    // 2. This app changes that vault (add, remove, new password) and the Electron code still reads it.
    let extra = sandbox.file("extra.bin", &noise(50_000, 22));
    vault.add(&[extra], &go(), &mut |_| {}).unwrap();
    let empty = vault.files().iter().find(|f| f.name == "folder/empty").unwrap().id.clone();
    vault.remove(&[empty], &go(), &mut |_| {}).unwrap();
    let new = "Gr\u{fc}ner Tee mit 3 Zitronen!";
    vault.change_password(PW, new, &go(), &mut |_| {}).unwrap();
    drop(vault);
    let back = sandbox.dir("back-in-electron");
    let read = node(&[std::ffi::OsStr::new("read"), theirs.as_os_str(), back.as_os_str()], new);
    assert_eq!(read["count"], 3);
    assert_eq!(read["failed"].as_array().unwrap().len(), 0);
    assert_eq!(fs::read(back.join("big.bin")).unwrap(), big);
    assert_eq!(fs::read(back.join("extra.bin")).unwrap(), noise(50_000, 22));
    assert_eq!(fs::read(back.join("folder").join("n\u{f6}te.txt")).unwrap(), "gr\u{fc}\u{df}e".as_bytes());

    // 3. A vault made from scratch by this app opens in the Electron code.
    let ours = sandbox.path("ours.zvault");
    let mut vault = Vault::create(&ours, PW).unwrap();
    vault.add(&[big_path, note_path.clone()], &go(), &mut |_| {}).unwrap();
    drop(vault);
    let from_ours = sandbox.dir("from-ours");
    let read = node(&[std::ffi::OsStr::new("read"), ours.as_os_str(), from_ours.as_os_str()], PW);
    assert_eq!(read["count"], 2);
    assert_eq!(fs::read(from_ours.join("big.bin")).unwrap(), big);
    assert_eq!(fs::read(from_ours.join("n\u{f6}te.txt")).unwrap(), "gr\u{fc}\u{df}e".as_bytes());
    let listed: Vec<(&str, u64)> =
        read["files"].as_array().unwrap().iter().map(|f| (f["name"].as_str().unwrap(), f["size"].as_u64().unwrap())).collect();
    assert_eq!(listed, [("big.bin", big.len() as u64), ("n\u{f6}te.txt", 7)]);
    let modified = fs::metadata(&note_path).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    assert_eq!(read["files"][1]["mtime"].as_u64().unwrap() as u128, modified);
}
