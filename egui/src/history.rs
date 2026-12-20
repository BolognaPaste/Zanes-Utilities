//! Saved scans ("Past scans"): the last 30 crash analyses, kept in a JSON file, and the comparison of two of them.
//!
//! The JSON has the same shape the Electron app keeps under `gca-history`, so its history can be imported later.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::crash::{Report, Severity};
use crate::protect::Protection;

/// How many scans are kept; older ones drop off.
pub const MAX_SCANS: usize = 30;

/// A finding as kept in history: level, title and the first line of its evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFinding {
    pub s: Severity,
    pub t: String,
    #[serde(default)]
    pub e: String,
}

/// One saved scan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedScan {
    pub id: String,
    pub name: String,
    /// When it was scanned, in milliseconds since 1970.
    pub at: i64,
    pub f: Vec<SavedFinding>,
    #[serde(default)]
    pub facts: Vec<(String, String)>,
}

impl SavedScan {
    fn fact(&self, key: &str) -> Option<&str> {
        self.facts.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn base36(mut n: u128) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// An id unique within this history: the time plus a counter.
fn new_id() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}{}", base36(nanos), base36(u128::from(COUNTER.fetch_add(1, Ordering::Relaxed))))
}

/// The saved scans, newest first, and the file they live in.
#[derive(Debug)]
pub struct History {
    path: PathBuf,
    protection: Protection,
    pub scans: Vec<SavedScan>,
    /// True when the last save failed, so new scans are not being kept.
    pub save_failed: bool,
}

impl History {
    /// Loads the history file; a missing or unreadable file gives an empty history.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        Self::load_with(path, Protection::none())
    }

    /// As `load`, reading and saving the file through data protection.
    pub fn load_with(path: impl Into<PathBuf>, protection: Protection) -> Self {
        let path = path.into();
        let scans = protection.read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self { path, protection, scans, save_failed: false }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn save(&mut self) {
        self.scans.truncate(MAX_SCANS);
        let written =
            serde_json::to_vec(&self.scans).map_err(std::io::Error::from).and_then(|json| self.protection.write(&self.path, &json));
        self.save_failed = written.is_err();
    }

    /// Saves a finished scan at the top of the list. The report's findings should already be sorted.
    pub fn add(&mut self, report: &Report) {
        let first_line =
            |e: &Option<String>| e.as_deref().and_then(|e| e.split('\n').next()).unwrap_or_default().chars().take(120).collect();
        let scan = SavedScan {
            id: new_id(),
            name: report.name.clone(),
            at: now_ms(),
            f: report.findings.iter().map(|f| SavedFinding { s: f.severity, t: f.title.clone(), e: first_line(&f.evidence) }).collect(),
            facts: report.facts.iter().take(12).cloned().collect(),
        };
        self.scans.insert(0, scan);
        self.save();
    }

    /// Deletes the scans with these ids.
    pub fn remove(&mut self, ids: &[String]) {
        self.scans.retain(|s| !ids.contains(&s.id));
        self.save();
    }

    pub fn clear(&mut self) {
        self.scans.clear();
        self.save();
    }

    pub fn get(&self, id: &str) -> Option<&SavedScan> {
        self.scans.iter().find(|s| s.id == id)
    }
}

/// The numbers the Home page shows about saved scans.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub scans: usize,
    /// Scans where at least one known pattern matched.
    pub recognized: usize,
    /// The most common top cause and how many scans have it.
    pub most_common: Option<(String, usize)>,
    /// Scans whose top cause also tops another scan.
    pub repeats: usize,
    /// When the newest scan was made, in milliseconds since 1970.
    pub last_at: Option<i64>,
}

pub fn stats(scans: &[SavedScan]) -> Stats {
    let tops: Vec<&str> = scans.iter().filter_map(|s| s.f.first()).map(|f| f.t.as_str()).filter(|t| !t.is_empty()).collect();
    // Counted in first-seen order so a tie goes to the cause seen first, as in the original.
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for t in &tops {
        match counts.iter_mut().find(|(k, _)| k == t) {
            Some((_, n)) => *n += 1,
            None => counts.push((t, 1)),
        }
    }
    let mut most_common: Option<(&str, usize)> = None;
    for (t, n) in &counts {
        if most_common.is_none_or(|(_, best)| *n > best) {
            most_common = Some((t, *n));
        }
    }
    let count_of = |t: &str| counts.iter().find(|(k, _)| *k == t).map_or(0, |(_, n)| *n);
    Stats {
        scans: scans.len(),
        recognized: tops.len(),
        most_common: most_common.map(|(t, n)| (t.to_owned(), n)),
        repeats: tops.iter().filter(|t| count_of(t) > 1).count(),
        last_at: scans.first().map(|s| s.at),
    }
}

/// How two saved scans compare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    /// One sentence saying whether these look like the same crash.
    pub verdict: &'static str,
    /// Detail rows: label, value in A, value in B ("-" when missing).
    pub rows: Vec<(String, String, String)>,
    pub both: Vec<SavedFinding>,
    pub only_a: Vec<SavedFinding>,
    pub only_b: Vec<SavedFinding>,
}

/// One finding per title, in first-seen order; a later finding with the same title replaces the earlier one.
fn by_title(scan: &SavedScan) -> Vec<&SavedFinding> {
    let mut out: Vec<&SavedFinding> = Vec::new();
    for f in &scan.f {
        match out.iter_mut().find(|x| x.t == f.t) {
            Some(slot) => *slot = f,
            None => out.push(f),
        }
    }
    out
}

pub fn compare(a: &SavedScan, b: &SavedScan) -> Comparison {
    let (fa, fb) = (by_title(a), by_title(b));
    let in_b = |f: &&SavedFinding| fb.iter().any(|x| x.t == f.t);
    let in_a = |f: &&SavedFinding| fa.iter().any(|x| x.t == f.t);
    let both: Vec<SavedFinding> = fa.iter().filter(|f| in_b(f)).map(|f| (*f).clone()).collect();
    let only_a = fa.iter().filter(|f| !in_b(f)).map(|f| (*f).clone()).collect();
    let only_b = fb.iter().filter(|f| !in_a(f)).map(|f| (*f).clone()).collect();

    fn module(s: &SavedScan) -> &str {
        s.fact("Faulting module").unwrap_or_default().split(" +").next().unwrap_or_default()
    }
    fn code(s: &SavedScan) -> Option<&str> {
        s.fact("Exception code").filter(|c| !c.is_empty())
    }
    let same = match code(a) {
        Some(code_a) => Some(code_a) == code(b) && module(a) == module(b),
        None => matches!((a.f.first(), b.f.first()), (Some(x), Some(y)) if x.t == y.t),
    };
    let verdict = if same {
        "These look like the same crash: the top cause matches in both scans."
    } else if !both.is_empty() {
        "Some causes overlap, but the crashes are not identical."
    } else {
        "No causes in common. These look like different problems."
    };

    let mut keys: Vec<&str> = Vec::new();
    for (k, _) in a.facts.iter().chain(&b.facts) {
        if !keys.contains(&k.as_str()) {
            keys.push(k);
        }
    }
    let value = |s: &SavedScan, k: &str| s.fact(k).filter(|v| !v.is_empty()).unwrap_or("-").to_owned();
    let rows = keys.iter().map(|k| ((*k).to_owned(), value(a, k), value(b, k))).collect();
    Comparison { verdict, rows, both, only_a, only_b }
}

fn local(at_ms: i64) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::DateTime::from_timestamp_millis(at_ms).map(|t| t.with_timezone(&chrono::Local))
}

/// A date and time in the PC's time zone, e.g. "10/28/2026, 1:05:09 PM".
pub fn local_time(at_ms: i64) -> String {
    local(at_ms).map(|t| t.format("%-m/%-d/%Y, %-I:%M:%S %p").to_string()).unwrap_or_default()
}

/// "Today", "Yesterday", "5 days ago", or the date once it is 30 or more days back.
pub fn ago(at_ms: i64, now_ms: i64) -> String {
    match (now_ms - at_ms).div_euclid(86_400_000) {
        i64::MIN..=0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        days @ 2..30 => format!("{days} days ago"),
        _ => local(at_ms).map(|t| t.format("%-m/%-d/%Y").to_string()).unwrap_or_default(),
    }
}
