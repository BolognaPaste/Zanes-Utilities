//! Crash analyzer: reads game crash logs, XML crash reports and Windows minidumps, and ranks likely causes.
//!
//! Ported from the Electron app's crash-core.js and xml-deep.js. The rule tables, wording and limits are unchanged,
//! so a file gives the same findings in both apps.

mod dump;
mod rules;
mod text;
mod xml;

use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use dump::{Dump, DumpError, Module, analyze_dump, parse_dump};
pub use rules::{ModuleKind, base_name};
pub use text::analyze_text;
pub use xml::{StackFrame, TimelineRow, XmlNode, XmlTree, analyze_xml, analyze_xml_at};

/// Minidumps larger than this are refused, because the whole file is read into memory.
pub const MAX_DUMP_BYTES: u64 = 800_000_000;
/// Only this much of a log or XML file is read.
pub const MAX_TEXT_BYTES: usize = 30_000_000;

/// How likely a finding is to be the cause. Ordered most likely first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    #[serde(rename = "H")]
    High,
    #[serde(rename = "M")]
    Medium,
    #[serde(rename = "L")]
    Low,
}

impl Severity {
    /// The tag shown next to a finding.
    pub fn label(self) -> &'static str {
        match self {
            Self::High => "Most likely",
            Self::Medium => "Possible",
            Self::Low => "Contributing",
        }
    }
}

/// One likely cause, with the reason and what to try.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub title: String,
    pub why: String,
    pub try_this: String,
    /// The line, module or value that triggered the finding.
    pub evidence: Option<String>,
}

impl Finding {
    pub(crate) fn new(severity: Severity, title: impl Into<String>, why: impl Into<String>, try_this: impl Into<String>) -> Self {
        Self { severity, title: title.into(), why: why.into(), try_this: try_this.into(), evidence: None }
    }

    /// Attaches evidence; an empty string counts as none.
    pub(crate) fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        let evidence = evidence.into();
        self.evidence = (!evidence.is_empty()).then_some(evidence);
        self
    }
}

/// Everything found in one file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// The file name.
    pub name: String,
    pub findings: Vec<Finding>,
    /// Label and value rows for the Details table.
    pub facts: Vec<(String, String)>,
    pub key_lines: Vec<String>,
    /// Loaded modules of a minidump, as "0xbase  path".
    pub modules: Vec<String>,
    /// Why the file could not be analysed. Set instead of findings.
    pub error: Option<String>,
    /// Call stack frames found in an XML report.
    pub stack: Vec<StackFrame>,
    /// Events worth showing from a Windows Event Log export.
    pub timeline: Vec<TimelineRow>,
    /// The structure of an XML report, capped at 450 elements.
    pub xml_tree: Option<XmlTree>,
}

impl Report {
    fn named(name: &str) -> Self {
        Self { name: name.to_owned(), ..Self::default() }
    }

    fn failed(name: &str, error: impl Into<String>) -> Self {
        Self { error: Some(error.into()), ..Self::named(name) }
    }

    /// Puts the most likely findings first, keeping the order within each level.
    pub fn sort_findings(&mut self) {
        self.findings.sort_by_key(|f| f.severity);
    }

    /// The plain-text summary the "Copy summary" button puts on the clipboard.
    pub fn summary(&self) -> String {
        let mut lines = vec![format!("Crash analysis: {}", self.name)];
        for (i, f) in self.findings.iter().enumerate() {
            let evidence = f.evidence.as_deref().and_then(|e| e.split('\n').next()).map(|e| format!(" ({e})")).unwrap_or_default();
            lines.push(format!("{}. [{}] {}: {} Try: {}{}", i + 1, f.severity.label(), f.title, f.why, f.try_this, evidence));
        }
        lines.join("\n")
    }
}

/// What the first bytes of a file say it is.
enum Kind {
    Minidump,
    KernelDump,
    Binary,
    Text { utf16: bool },
}

fn classify(head: &[u8]) -> Kind {
    if head.starts_with(b"MDMP") {
        return Kind::Minidump;
    }
    if head.starts_with(b"PAGEDU") {
        return Kind::KernelDump;
    }
    let utf16 = head.starts_with(&[0xFF, 0xFE]);
    if !utf16 && head.iter().filter(|b| **b == 0).count() > 8 {
        return Kind::Binary;
    }
    Kind::Text { utf16 }
}

fn kernel_dump(name: &str) -> Report {
    let finding = Finding::new(
        Severity::Medium,
        "Windows kernel (blue screen) dump",
        "This is a system-level dump, not a game crash dump. It needs WinDbg to read.",
        "Open it in WinDbg and run !analyze -v, or use the Windows Reliability Monitor for a summary.",
    );
    Report { findings: vec![finding], ..Report::named(name) }
}

const TOO_LARGE: &str = "This dump is over 800 MB, which is too large to read.";
const UNKNOWN_BINARY: &str = "This is a binary file in a format this tool does not recognize.";

/// Decodes text the way a browser's `TextDecoder` does: bad sequences become U+FFFD and a leading BOM is dropped.
fn decode(bytes: &[u8], utf16: bool) -> String {
    let text = if utf16 {
        let units = bytes.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p));
        let mut s: String = char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
        if bytes.len() % 2 == 1 {
            s.push(char::REPLACEMENT_CHARACTER);
        }
        s
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_owned(),
        None => text,
    }
}

/// Whitespace as JavaScript's `\s` defines it, which includes the byte order mark.
pub(crate) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// True when the text starts like an XML document: `<?xml`, `<name` or `<!`.
fn looks_like_xml(text: &str) -> bool {
    let start: String = text.chars().take(300).collect();
    let Some(rest) = start.trim_start_matches(is_js_space).strip_prefix('<') else {
        return false;
    };
    rest.starts_with("?xml") || rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '!')
}

fn scan_text(name: &str, bytes: &[u8], utf16: bool) -> Report {
    let text = decode(&bytes[..bytes.len().min(MAX_TEXT_BYTES)], utf16);
    if looks_like_xml(&text) { analyze_xml(name, &text) } else { analyze_text(name, &text) }
}

/// Analyses a file already in memory. `name` is the file name to show.
pub fn scan_bytes(name: &str, bytes: &[u8]) -> Report {
    match classify(&bytes[..bytes.len().min(1024)]) {
        Kind::Minidump if bytes.len() as u64 > MAX_DUMP_BYTES => Report::failed(name, TOO_LARGE),
        Kind::Minidump => analyze_dump(name, bytes),
        Kind::KernelDump => kernel_dump(name),
        Kind::Binary => Report::failed(name, UNKNOWN_BINARY),
        Kind::Text { utf16 } => scan_text(name, bytes, utf16),
    }
}

/// Reads and analyses one crash file. Never panics on bad input; problems come back in `Report::error`.
pub fn scan_file(path: &Path) -> Report {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    match read_and_scan(path, &name) {
        Ok(report) => report,
        Err(err) => Report::failed(&name, format!("The file could not be read: {err}")),
    }
}

fn read_and_scan(path: &Path, name: &str) -> std::io::Result<Report> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::with_capacity(1024);
    file.by_ref().take(1024).read_to_end(&mut bytes)?;
    Ok(match classify(&bytes) {
        Kind::Minidump if size > MAX_DUMP_BYTES => Report::failed(name, TOO_LARGE),
        Kind::Minidump => {
            file.read_to_end(&mut bytes)?;
            analyze_dump(name, &bytes)
        }
        Kind::KernelDump => kernel_dump(name),
        Kind::Binary => Report::failed(name, UNKNOWN_BINARY),
        Kind::Text { utf16 } => {
            file.take((MAX_TEXT_BYTES - bytes.len()) as u64).read_to_end(&mut bytes)?;
            scan_text(name, &bytes, utf16)
        }
    })
}

/// The first `n` characters of `s`.
pub(crate) fn take_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}
