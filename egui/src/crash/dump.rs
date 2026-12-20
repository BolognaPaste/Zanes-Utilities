//! Windows minidump (.dmp) reader: the exception record, loaded modules and system info streams.

use chrono::DateTime;

use super::rules::{self, ModuleKind, base_name};
use super::{Finding, Report, Severity};

/// Why a minidump could not be parsed.
#[derive(Debug, PartialEq, Eq)]
pub enum DumpError {
    /// The file does not start with the `MDMP` signature.
    NotMinidump,
    /// A field lies past the end of the file.
    Truncated,
}

/// A module loaded in the crashed process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub base: u64,
    pub size: u32,
    /// Full path of the module file.
    pub name: String,
}

/// The parts of a minidump the analyzer uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dump {
    /// Seconds since 1970 (UTC) when the dump was written.
    pub timestamp: u32,
    pub modules: Vec<Module>,
    pub thread_id: Option<u32>,
    pub code: Option<u32>,
    pub address: Option<u64>,
    /// Exception parameters, at most 15.
    pub params: Vec<u64>,
    pub arch: Option<u16>,
    /// "major.minor build number".
    pub os: Option<String>,
}

const SIGNATURE: u32 = 0x504D_444D; // "MDMP"
const STREAM_MODULE_LIST: u32 = 4;
const STREAM_EXCEPTION: u32 = 6;
const STREAM_SYSTEM_INFO: u32 = 7;
const MODULE_ENTRY_BYTES: u64 = 108;
const MAX_MODULES: u64 = 4000;
const MAX_NAME_BYTES: u64 = 1040;

/// Little-endian reads that fail instead of running past the end of the file.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes<const N: usize>(&self, at: u64) -> Result<[u8; N], DumpError> {
        usize::try_from(at)
            .ok()
            .and_then(|start| self.0.get(start..start.checked_add(N)?))
            .and_then(|b| b.try_into().ok())
            .ok_or(DumpError::Truncated)
    }

    fn u16(&self, at: u64) -> Result<u16, DumpError> {
        self.bytes(at).map(u16::from_le_bytes)
    }

    fn u32(&self, at: u64) -> Result<u32, DumpError> {
        self.bytes(at).map(u32::from_le_bytes)
    }

    fn u64(&self, at: u64) -> Result<u64, DumpError> {
        self.bytes(at).map(u64::from_le_bytes)
    }

    /// A MINIDUMP_STRING: a byte length followed by UTF-16 text. Long names are cut at 520 characters.
    fn string(&self, at: u64) -> Result<String, DumpError> {
        let len = u64::from(self.u32(at)?).min(MAX_NAME_BYTES);
        let units = (0..len).step_by(2).map(|i| self.u16(at + 4 + i)).collect::<Result<Vec<u16>, _>>()?;
        Ok(String::from_utf16_lossy(&units))
    }
}

/// Reads the streams the analyzer needs from a minidump.
pub fn parse_dump(bytes: &[u8]) -> Result<Dump, DumpError> {
    let r = Reader(bytes);
    if r.u32(0)? != SIGNATURE {
        return Err(DumpError::NotMinidump);
    }
    let stream_count = u64::from(r.u32(8)?);
    let directory = u64::from(r.u32(12)?);
    let mut d = Dump { timestamp: r.u32(20)?, ..Dump::default() };
    for i in 0..stream_count {
        let entry = directory + i * 12;
        let kind = r.u32(entry)?;
        let at = u64::from(r.u32(entry + 8)?);
        match kind {
            STREAM_EXCEPTION => {
                let record = at + 8;
                d.thread_id = Some(r.u32(at)?);
                d.code = Some(r.u32(record)?);
                d.address = Some(r.u64(record + 16)?);
                let count = u64::from(r.u32(record + 24)?).min(15);
                d.params = (0..count).map(|j| r.u64(record + 32 + j * 8)).collect::<Result<_, _>>()?;
            }
            STREAM_MODULE_LIST => {
                let count = u64::from(r.u32(at)?).min(MAX_MODULES);
                for j in 0..count {
                    let m = at + 4 + j * MODULE_ENTRY_BYTES;
                    let name_at = u64::from(r.u32(m + 20)?);
                    d.modules.push(Module { base: r.u64(m)?, size: r.u32(m + 8)?, name: r.string(name_at)? });
                }
            }
            STREAM_SYSTEM_INFO => {
                d.arch = Some(r.u16(at)?);
                d.os = Some(format!("{}.{} build {}", r.u32(at + 8)?, r.u32(at + 12)?, r.u32(at + 16)?));
            }
            _ => {}
        }
    }
    Ok(d)
}

fn arch_name(arch: u16) -> String {
    match arch {
        0 => "x86".to_owned(),
        9 => "x64".to_owned(),
        12 => "ARM64".to_owned(),
        other => other.to_string(),
    }
}

/// Formats seconds since 1970 like JavaScript's `Date.toUTCString()`.
fn utc_string(seconds: u32) -> String {
    DateTime::from_timestamp(i64::from(seconds), 0).map(|t| t.format("%a, %d %b %Y %H:%M:%S GMT").to_string()).unwrap_or_default()
}

/// Analyses a minidump held in memory.
pub fn analyze_dump(name: &str, bytes: &[u8]) -> Report {
    let Ok(d) = parse_dump(bytes) else {
        return Report::failed(name, "This looks like a minidump but it is truncated or damaged, so it could not be fully read.");
    };
    let mut report = Report::named(name);
    let facts = &mut report.facts;
    let findings = &mut report.findings;
    let fact = |facts: &mut Vec<(String, String)>, label: &str, value: String| facts.push((label.to_owned(), value));

    // The module whose address range holds the fault address.
    let faulting = d.address.and_then(|addr| d.modules.iter().position(|m| addr >= m.base && addr - m.base < u64::from(m.size)));

    if let (Some(code), Some(addr)) = (d.code, d.address) {
        let hex = format!("{code:08X}");
        let known = rules::exception(&hex);
        let mut finding = match known {
            Some(e) => Finding::new(Severity::High, e.title, e.why, e.try_this),
            None => Finding::new(
                Severity::High,
                format!("Unknown exception 0x{hex}"),
                "This exception code is not in the built-in list.",
                format!("Search the code (0x{hex}) online with the game name, and check the game log beside the dump."),
            ),
        };
        if code == 0xC000_0005 && d.params.len() > 1 {
            let operation = match d.params[0] {
                0 => "read",
                1 => "write",
                _ => "execute (DEP)",
            };
            let target = d.params[1];
            finding.evidence = Some(format!("Tried to {operation} address 0x{target:x}"));
            if target < 0x10000 {
                finding.why.push_str(" The target address is near zero, which means a null pointer was used.");
            }
        }
        findings.push(finding);
        fact(facts, "Exception code", format!("0x{hex}{}", known.map(|e| format!(" ({})", e.title)).unwrap_or_default()));
        fact(facts, "Fault address", format!("0x{addr:x}"));
    } else {
        findings.push(Finding::new(
            Severity::Medium,
            "No exception record in this dump",
            "The dump was not written by a crash exception. It may be a manual capture or a hang dump.",
            "Look at the game log for the cause, or capture a dump when the crash actually happens.",
        ));
    }

    if let (Some(index), Some(addr)) = (faulting, d.address) {
        let module = &d.modules[index];
        let file = base_name(&module.name);
        fact(facts, "Faulting module", format!("{file} +0x{:x}", addr - module.base));
        findings.push(match rules::module_rule(file) {
            Some(rule) => {
                let severity = if rule.kind == ModuleKind::Runtime { Severity::Medium } else { Severity::High };
                Finding::new(severity, rule.title, rule.why, rule.try_this).with_evidence(file)
            }
            None => Finding::new(
                Severity::Medium,
                format!("Crash inside {file}"),
                "The fault happened in this module. If it is the game executable or one of its own DLLs, the bug is in the game or a mod; if it is a third-party DLL, that program is the suspect.",
                "Search the module name with the game name; update or remove the software that owns it.",
            )
            .with_evidence(module.name.as_str()),
        });
    } else if d.address.is_some() {
        fact(facts, "Faulting module", "Not in any loaded module (jumped into invalid memory)".to_owned());
    }

    // Overlays and anti-cheat that were loaded but did not fault.
    let mut hooks: Vec<&str> = Vec::new();
    for (i, module) in d.modules.iter().enumerate() {
        let file = base_name(&module.name);
        if rules::overlay_rule(file).is_some() && faulting != Some(i) && !hooks.contains(&file) {
            hooks.push(file);
        }
    }
    if !hooks.is_empty() {
        findings.push(
            Finding::new(
                Severity::Low,
                "Overlay, hook or anti-cheat modules were loaded",
                "These are common crash contributors because they hook into the game process.",
                "Disable them one by one and retest.",
            )
            .with_evidence(hooks.join("\n")),
        );
    }

    if d.timestamp != 0 {
        fact(facts, "Crash time (UTC)", utc_string(d.timestamp));
    }
    if let Some(os) = &d.os {
        fact(facts, "Windows", os.clone());
        fact(facts, "Architecture", arch_name(d.arch.unwrap_or_default()));
    }
    if let Some(main) = d.modules.first() {
        fact(facts, "Main module", base_name(&main.name).to_owned());
    }
    if let Some(thread) = d.thread_id {
        fact(facts, "Crashing thread ID", thread.to_string());
    }
    report.modules = d.modules.iter().map(|m| format!("0x{:x}  {}", m.base, m.name)).collect();
    report
}
