//! Saved scans: storage, the 30-scan cap, comparison and the Home page numbers.

use std::path::PathBuf;

use zanes_utilities::crash::{Severity, analyze_text};
use zanes_utilities::history::{History, MAX_SCANS, SavedFinding, SavedScan, ago, compare, stats};

/// A history file in a fresh temp folder that is removed when the guard drops.
struct TempHistory(PathBuf);

impl TempHistory {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("zu-history-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    fn file(&self) -> PathBuf {
        self.0.join("nested").join("history.json")
    }
}

impl Drop for TempHistory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scan(name: &str, findings: &[(Severity, &str)], facts: &[(&str, &str)]) -> SavedScan {
    SavedScan {
        id: name.to_owned(),
        name: name.to_owned(),
        at: 1_700_000_000_000,
        f: findings.iter().map(|(s, t)| SavedFinding { s: *s, t: (*t).to_owned(), e: String::new() }).collect(),
        facts: facts.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
    }
}

#[test]
fn scans_are_saved_newest_first_and_survive_a_reload() {
    let tmp = TempHistory::new("roundtrip");
    let mut history = History::load(tmp.file());
    assert!(history.scans.is_empty());

    let mut first = analyze_text("first.log", "bad_alloc\nsecond line of evidence");
    first.sort_findings();
    history.add(&first);
    history.add(&analyze_text("second.log", "nothing to see"));
    assert!(!history.save_failed);

    let reloaded = History::load(tmp.file());
    assert_eq!(reloaded.scans.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["second.log", "first.log"]);
    let saved = &reloaded.scans[1];
    assert_eq!(saved.f[0], SavedFinding { s: Severity::High, t: "Out of memory".to_owned(), e: "line 1: bad_alloc".to_owned() });
    assert_eq!(saved.facts, vec![("Lines read".to_owned(), "2".to_owned())]);
    assert_ne!(reloaded.scans[0].id, reloaded.scans[1].id);
}

#[test]
fn the_file_uses_the_same_json_shape_as_the_electron_app() {
    let tmp = TempHistory::new("shape");
    let mut history = History::load(tmp.file());
    history.add(&analyze_text("g.log", "bad_alloc"));
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(tmp.file()).unwrap()).unwrap();
    let entry = &json[0];
    assert_eq!(entry["name"], "g.log");
    assert_eq!(entry["f"][0]["s"], "H");
    assert_eq!(entry["f"][0]["t"], "Out of memory");
    assert_eq!(entry["facts"][0], serde_json::json!(["Lines read", "1"]));
    assert!(entry["at"].is_i64() && entry["id"].is_string());

    // A history written by the Electron app (findings without evidence, extra fields) loads too.
    std::fs::write(
        tmp.file(),
        r#"[{"id":"abc","name":"old.dmp","at":5,"f":[{"s":"M","t":"Crash inside game.exe"}],"facts":[["Windows","10.0"]],"x":1}]"#,
    )
    .unwrap();
    let old = History::load(tmp.file());
    assert_eq!(old.scans[0].f[0].s, Severity::Medium);
    assert_eq!(old.scans[0].f[0].e, "");
}

#[test]
fn only_the_newest_thirty_scans_are_kept_and_scans_can_be_removed() {
    let tmp = TempHistory::new("cap");
    let mut history = History::load(tmp.file());
    for i in 0..MAX_SCANS + 5 {
        history.add(&analyze_text(&format!("scan-{i}.log"), "bad_alloc"));
    }
    assert_eq!(history.scans.len(), MAX_SCANS);
    assert_eq!(history.scans[0].name, "scan-34.log");
    assert_eq!(history.scans[MAX_SCANS - 1].name, "scan-5.log");

    let ids = vec![history.scans[0].id.clone(), history.scans[3].id.clone()];
    history.remove(&ids);
    assert_eq!(history.scans.len(), MAX_SCANS - 2);
    assert!(history.get(&ids[0]).is_none());
    assert_eq!(History::load(tmp.file()).scans.len(), MAX_SCANS - 2);

    history.clear();
    assert!(History::load(tmp.file()).scans.is_empty());
}

#[test]
fn a_damaged_history_file_loads_as_empty() {
    let tmp = TempHistory::new("damaged");
    std::fs::create_dir_all(tmp.file().parent().unwrap()).unwrap();
    std::fs::write(tmp.file(), b"{not json").unwrap();
    assert!(History::load(tmp.file()).scans.is_empty());
}

#[test]
fn dumps_are_the_same_crash_when_code_and_module_match() {
    let a = scan(
        "a.dmp",
        &[(Severity::High, "Access violation")],
        &[("Exception code", "0xC0000005 (Access violation)"), ("Faulting module", "game.exe +0x10")],
    );
    let b = scan(
        "b.dmp",
        &[(Severity::High, "Access violation")],
        &[("Exception code", "0xC0000005 (Access violation)"), ("Faulting module", "game.exe +0x99")],
    );
    let c = scan(
        "c.dmp",
        &[(Severity::High, "Access violation")],
        &[("Exception code", "0xC0000005 (Access violation)"), ("Faulting module", "mod.dll +0x10")],
    );
    assert_eq!(compare(&a, &b).verdict, "These look like the same crash: the top cause matches in both scans.");
    // Same exception but a different module: the cause overlaps, the crash does not.
    assert_eq!(compare(&a, &c).verdict, "Some causes overlap, but the crashes are not identical.");
}

#[test]
fn logs_compare_by_top_cause_and_list_what_differs() {
    let a =
        scan("a.log", &[(Severity::High, "Out of memory"), (Severity::Low, "Overlay or injected hook module")], &[("Lines read", "10")]);
    let b = scan(
        "b.log",
        &[(Severity::High, "Out of memory"), (Severity::Medium, "Assertion failure")],
        &[("Lines read", "20"), ("Format", "x")],
    );
    let c = scan("c.log", &[(Severity::Medium, "Assertion failure")], &[]);

    let ab = compare(&a, &b);
    assert_eq!(ab.verdict, "These look like the same crash: the top cause matches in both scans.");
    assert_eq!(ab.both.iter().map(|f| f.t.as_str()).collect::<Vec<_>>(), ["Out of memory"]);
    assert_eq!(ab.only_a[0].t, "Overlay or injected hook module");
    assert_eq!(ab.only_b[0].t, "Assertion failure");
    assert_eq!(
        ab.rows,
        vec![("Lines read".to_owned(), "10".to_owned(), "20".to_owned()), ("Format".to_owned(), "-".to_owned(), "x".to_owned())]
    );

    assert_eq!(compare(&a, &c).verdict, "No causes in common. These look like different problems.");
    assert_eq!(compare(&b, &c).verdict, "Some causes overlap, but the crashes are not identical.");
}

#[test]
fn stats_count_known_patterns_the_most_common_cause_and_repeats() {
    assert_eq!(stats(&[]).scans, 0);
    let scans = [
        scan("1", &[(Severity::High, "Out of memory")], &[]),
        scan("2", &[(Severity::High, "Heap corruption")], &[]),
        scan("3", &[], &[]),
        scan("4", &[(Severity::High, "Out of memory"), (Severity::Low, "Heap corruption")], &[]),
    ];
    let s = stats(&scans);
    assert_eq!((s.scans, s.recognized, s.repeats), (4, 3, 2));
    assert_eq!(s.most_common, Some(("Out of memory".to_owned(), 2)));
    assert_eq!(s.last_at, Some(1_700_000_000_000));
}

#[test]
fn ago_reads_like_the_original() {
    let day = 86_400_000;
    let now = 1_700_000_000_000;
    assert_eq!(ago(now, now), "Today");
    assert_eq!(ago(now - day + 1, now), "Today");
    assert_eq!(ago(now - day, now), "Yesterday");
    assert_eq!(ago(now - 5 * day, now), "5 days ago");
    assert_eq!(ago(now + day, now), "Today");
    // 30 days or more shows the date instead.
    assert!(ago(now - 40 * day, now).contains("/2023"));
}
