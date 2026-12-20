//! XML crash report analysis: Unreal Engine crash contexts, Windows Event Log exports, Windows Error Reporting
//! metadata, DxDiag reports and generic XML. Ported from the Electron app's xml-deep.js.

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, NaiveDate, NaiveDateTime};
use regex::Regex;
use roxmltree::{Document, Node};

use super::rules::{self, MODULE_RULES, ModuleKind, ModuleRule, TEXT_RULES, base_name};
use super::{Finding, Report, Severity, analyze_text, is_js_space, take_chars};

/// One frame of a call stack found in a report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackFrame {
    pub module: String,
    pub function: String,
    /// "Graphics driver", "Windows / runtime" and so on, or "Game or other".
    pub kind: String,
}

/// One row of the event timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineRow {
    /// The event time; ends in " •" when the event came in the two minutes before a crash.
    pub time: String,
    pub source: String,
    pub id: String,
    pub level: String,
    pub details: String,
}

/// An element in the XML structure view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlNode {
    /// The opening tag with its attributes, e.g. `<Event Id="1000">`.
    pub label: String,
    /// The element's own text, for elements without child elements.
    pub text: Option<String>,
    /// How many child elements the element has, including any left out by the cap.
    pub child_count: usize,
    pub children: Vec<XmlNode>,
}

/// The XML structure, capped at 450 elements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlTree {
    pub root: XmlNode,
    /// True when the document has more elements than are shown.
    pub truncated: bool,
}

const MAX_LEAVES: usize = 6000;
const TREE_BUDGET: i32 = 450;

static DOCTYPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<!DOCTYPE[^>\[]*(?:\[[\s\S]*?\]\s*)?>").expect("pattern"));
static EXCEPTION_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?-u:\b)(?:0x)?(C0000[0-9A-F]{3}|E06D7363|E0434352|887A00[0-9A-F]{2})(?-u:\b)").expect("pattern"));
static FRAME_SYMBOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:#?\d+\s+)?([^\s!]+)!(\S.*)$").expect("pattern"));
static FRAME_OFFSET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(\S+)\s+0x[0-9a-f]+\s*\+\s*(?:0x)?([0-9a-f]+)\s*$").expect("pattern"));
static MEMORY_MB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(\d+)\s*MB").expect("pattern"));
static WDDM_2_OR_3: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)wddm\s*(2|3)").expect("pattern"));

/// A text value in the document: an element without child elements, with its lower-cased name and path.
struct Leaf {
    key: String,
    value: String,
    path: String,
}

fn lower_name(e: Node) -> String {
    e.tag_name().name().to_lowercase()
}

fn child_elements<'a, 'i>(e: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    e.children().filter(Node::is_element)
}

/// The `xmlns` declarations written on this element itself, as (prefix, URI).
fn declared_namespaces<'a>(e: Node<'a, '_>) -> Vec<(Option<&'a str>, &'a str)> {
    let inherited: Vec<_> = e.parent().filter(Node::is_element).map(|p| p.namespaces().collect()).unwrap_or_default();
    e.namespaces()
        .filter(|ns| ns.name() != Some("xml") && !inherited.iter().any(|p| p.name() == ns.name() && p.uri() == ns.uri()))
        .map(|ns| (ns.name(), ns.uri()))
        .collect()
}

/// The element's own text (not its descendants'), trimmed.
fn own(e: Option<Node>) -> String {
    let Some(e) = e else { return String::new() };
    let text: String = e.children().filter(Node::is_text).filter_map(|c| c.text()).collect();
    text.trim_matches(is_js_space).to_owned()
}

/// Collapses whitespace and cuts the text to `n` characters, marking a cut with an ellipsis.
fn short(s: &str, n: usize) -> String {
    let flat = s.split(is_js_space).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    if flat.chars().count() > n { format!("{}\u{2026}", take_chars(&flat, n)) } else { flat }
}

fn shorter_than(s: &str, chars: usize) -> bool {
    s.len() < chars || s.chars().count() < chars
}

/// The first number in a string once everything but digits, dots and minus signs is dropped.
fn num(s: &str) -> Option<f64> {
    let kept: String = s.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
    let bytes = kept.as_bytes();
    let mut end = usize::from(bytes.first() == Some(&b'-'));
    let digits_from = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let int_end = digits_from(end);
    let mut seen_digit = int_end > end;
    end = int_end;
    if bytes.get(end) == Some(&b'.') {
        let frac_end = digits_from(end + 1);
        if frac_end > end + 1 || seen_digit {
            seen_digit |= frac_end > end + 1;
            end = frac_end;
        }
    }
    if !seen_digit {
        return None;
    }
    kept[..end].parse().ok()
}

/// Formats a number the way JavaScript prints it: whole numbers without a decimal point.
fn js_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { format!("{n}") }
}

/// Milliseconds since 1970 for the date formats these reports use, or `None` if the text is not a date.
fn parse_time_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.timestamp_millis());
    }
    for format in ["%m/%d/%Y %I:%M:%S %p", "%m/%d/%Y %H:%M:%S", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(t) = NaiveDateTime::parse_from_str(s, format) {
            return Some(t.and_utc().timestamp_millis());
        }
    }
    for format in ["%m/%d/%Y", "%Y-%m-%d"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, format) {
            return Some(d.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
        }
    }
    None
}

/// "2026-10-28T12:00:00.123Z" as "2026-10-28 12:00:00".
fn display_time(t: &str) -> String {
    let t = t.replacen('T', " ", 1);
    let body = t.strip_suffix('Z').unwrap_or(&t);
    let before_digits = body.trim_end_matches(|c: char| c.is_ascii_digit());
    let without_fraction = before_digits.strip_suffix('.').filter(|_| before_digits.len() < body.len()).map(str::to_owned);
    without_fraction.unwrap_or(t)
}

/// Removes a final ".ext" so "Game.exe" and "game" compare equal.
fn strip_extension(s: &str) -> &str {
    match s.rfind('.') {
        Some(i) if i + 1 < s.len() && s[i + 1..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => &s[..i],
        _ => s,
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Findings in the order they were added, one per title.
#[derive(Default)]
struct Findings {
    list: Vec<Finding>,
    seen: HashSet<String>,
}

impl Findings {
    fn add(&mut self, severity: Severity, title: &str, why: &str, try_this: &str, evidence: &str) {
        if self.seen.insert(title.to_owned()) {
            self.list.push(Finding::new(severity, title, why, try_this).with_evidence(evidence));
        }
    }

    fn add_existing(&mut self, finding: Finding) {
        if self.seen.insert(finding.title.clone()) {
            self.list.push(finding);
        }
    }

    /// Adds the finding for an exception code written in hex, with or without "0x".
    fn exception(&mut self, code: &str, evidence: &str) {
        let upper = code.to_uppercase();
        let hex = format!("{:0>8}", upper.strip_prefix("0X").unwrap_or(&upper));
        match rules::exception(&hex) {
            Some(e) => self.add(Severity::High, e.title, e.why, e.try_this, evidence),
            None => self.add(
                Severity::High,
                &format!("Exception 0x{hex}"),
                "This exception code is not in the built-in list.",
                &format!("Search the code (0x{hex}) online with the game name, and check the game log beside this file."),
                evidence,
            ),
        }
    }

    /// Adds a finding for every known exception code mentioned in the text.
    fn scan_codes(&mut self, text: &str) {
        for m in EXCEPTION_CODE.captures_iter(text) {
            if rules::exception(&m[1].to_uppercase()).is_some() {
                self.exception(&m[1], &format!("found in the file: {}", &m[0]));
            }
        }
    }
}

type Facts = Vec<(String, String)>;

fn fact(facts: &mut Facts, label: &str, value: impl Into<String>) {
    facts.push((label.to_owned(), value.into()));
}

/// The value of the first leaf named by one of `keys` (lower-case), trying the keys in order.
fn value_of<'a>(leaves: &'a [Leaf], keys: &[&str]) -> &'a str {
    keys.iter().find_map(|k| leaves.iter().find(|l| l.key == *k)).map(|l| l.value.as_str()).unwrap_or_default()
}

fn collect_leaves(root: Node) -> Vec<Leaf> {
    fn go(e: Node, parent: &str, out: &mut Vec<Leaf>, total: &mut usize) {
        if *total > MAX_LEAVES {
            return;
        }
        let path = format!("{parent}/{}", lower_name(e));
        *total += e.attributes().len() + declared_namespaces(e).len();
        if child_elements(e).next().is_none() {
            let value = own(Some(e));
            if !value.is_empty() {
                out.push(Leaf { key: lower_name(e), value, path });
                *total += 1;
            }
        } else {
            for c in child_elements(e) {
                go(c, &path, out, total);
            }
        }
    }
    let mut out = Vec::new();
    go(root, "", &mut out, &mut 0);
    out
}

/// Call stack frames written as `module!function` or `module 0xbase + offset`, at most 200.
fn frames(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let (module, function) = if let Some(m) = FRAME_SYMBOL.captures(line) {
            (m[1].to_owned(), m[2].to_owned())
        } else if let Some(m) = FRAME_OFFSET.captures(line) {
            (m[1].to_owned(), format!("+0x{}", &m[2]))
        } else {
            continue;
        };
        out.push((base_name(&module).to_owned(), short(&function, 120)));
        if out.len() >= 200 {
            break;
        }
    }
    out
}

fn tree(root: Node) -> XmlTree {
    fn go(e: Node, budget: &mut i32) -> Option<XmlNode> {
        let left = *budget;
        *budget -= 1;
        if left <= 0 {
            return None;
        }
        let namespaces = declared_namespaces(e).into_iter().map(|(prefix, uri)| match prefix {
            Some(prefix) => format!(" xmlns:{prefix}=\"{}\"", short(uri, 60)),
            None => format!(" xmlns=\"{}\"", short(uri, 60)),
        });
        let attributes: String = namespaces.chain(e.attributes().map(|a| format!(" {}=\"{}\"", a.name(), short(a.value(), 60)))).collect();
        let label = format!("<{}{}>", e.tag_name().name(), take_chars(&attributes, 200));
        let child_count = child_elements(e).count();
        if child_count == 0 {
            let text = own(Some(e));
            let text = (!text.is_empty()).then(|| short(&text, 160));
            return Some(XmlNode { label, text, child_count, children: Vec::new() });
        }
        let children = child_elements(e).filter_map(|c| go(c, budget)).collect();
        Some(XmlNode { label, text: None, child_count, children })
    }
    let mut budget = TREE_BUDGET;
    let root = go(root, &mut budget).unwrap_or(XmlNode { label: String::new(), text: None, child_count: 0, children: Vec::new() });
    XmlTree { root, truncated: budget <= 0 }
}

/// A file that starts like XML but does not parse: fall back to a text scan and say so.
fn damaged(name: &str, text: &str, parse_error: &str) -> Report {
    let scanned = analyze_text(name, text);
    let mut findings = Findings::default();
    scanned.findings.into_iter().for_each(|f| findings.add_existing(f));
    findings.scan_codes(text);
    findings.add(
        Severity::Medium,
        "The XML file is damaged or cut off",
        "It could not be read as XML, which often means the game crashed while writing it. Only a text scan was possible.",
        "If a second copy of the crash report exists (for example in another crash folder), scan that one too.",
        &short(parse_error, 200),
    );
    let mut facts = vec![("Format".to_owned(), "Damaged XML (text scan only)".to_owned())];
    facts.extend(scanned.facts);
    Report { name: name.to_owned(), findings: findings.list, facts, key_lines: scanned.key_lines, ..Report::default() }
}

/// What a crashed program, module and exception code from the Event Log or WER say.
fn app_crash(findings: &mut Findings, facts: &mut Facts, app: &str, module: &str, code: &str, offset: &str, when: &str) {
    if !app.is_empty() {
        fact(facts, "Crashed program", app);
    }
    if !when.is_empty() {
        fact(facts, "Crash time", when);
    }
    if !code.is_empty() {
        findings.exception(code, &format!("Exception code {code}"));
        fact(facts, "Exception code", code);
    }
    if module.is_empty() {
        return;
    }
    let offset_text = if offset.is_empty() {
        String::new()
    } else {
        let hex = if offset.len() >= 2 && offset[..2].eq_ignore_ascii_case("0x") { &offset[2..] } else { offset };
        format!(" +0x{hex}")
    };
    fact(facts, "Faulting module", format!("{module}{offset_text}"));
    let file = base_name(module);
    if file.eq_ignore_ascii_case("unknown") {
        findings.add(
            Severity::Medium,
            "Crash outside any loaded module",
            "The program jumped into invalid memory, which points to memory corruption or a damaged or hooked process.",
            "Disable overlays and mods, verify game files, and test RAM if it repeats.",
            module,
        );
    } else if let Some(rule) = rules::module_rule(file) {
        let severity = if rule.kind == ModuleKind::Runtime { Severity::Medium } else { Severity::High };
        findings.add(severity, rule.title, rule.why, rule.try_this, file);
    } else if !app.is_empty() && strip_extension(&file.to_lowercase()) == strip_extension(&app.to_lowercase()) {
        findings.add(
            Severity::Medium,
            "The fault is in the game itself",
            "The crash happened inside the game's own code, so a game bug, a mod, or corrupt game data is the likely cause.",
            "Verify game files, disable mods, update the game, and report it with this file.",
            file,
        );
    } else {
        findings.add(
            Severity::Medium,
            &format!("Crash inside {file}"),
            "The fault happened in this module. If it is a third-party DLL, that program is the suspect.",
            "Search the module name with the game name; update or remove the software that owns it.",
            file,
        );
    }
}

/// One event from a Windows Event Log export.
struct EventRow {
    provider: String,
    id: f64,
    level: f64,
    time: String,
    data: Vec<String>,
    message: String,
    /// The event is itself a crash or hang record.
    hit: bool,
}

fn event_row(e: Node) -> EventRow {
    let find = |name: &str| e.descendants().skip(1).find(|n| n.is_element() && n.tag_name().name() == name);
    let attribute = |node: Option<Node>, name: &str| node.and_then(|n| n.attribute(name)).unwrap_or_default().to_owned();
    EventRow {
        provider: attribute(find("Provider"), "Name"),
        id: num(&own(find("EventID"))).filter(|n| *n != 0.0).unwrap_or(0.0),
        level: num(&own(find("Level"))).filter(|n| *n != 0.0).unwrap_or(4.0),
        time: attribute(find("TimeCreated"), "SystemTime"),
        data: e.descendants().skip(1).filter(|n| n.is_element() && n.tag_name().name() == "Data").map(|n| own(Some(n))).collect(),
        message: own(find("Message")),
        hit: false,
    }
}

/// Reads the events, adds their findings and returns the timeline rows.
fn events(findings: &mut Findings, facts: &mut Facts, event_nodes: &[Node]) -> Vec<TimelineRow> {
    let mut rows: Vec<EventRow> = event_nodes.iter().map(|e| event_row(*e)).collect();
    rows.sort_by(|a, b| a.time.cmp(&b.time));
    let mut crash_times: Vec<i64> = Vec::new();
    for x in &mut rows {
        let all = format!("{} {}", x.data.join(" "), x.message);
        let provider = x.provider.to_lowercase();
        let data = |i: usize| x.data.get(i).map(String::as_str).unwrap_or_default();
        let first_data_or_message = if data(0).is_empty() { x.message.as_str() } else { data(0) };
        let id = x.id;
        if provider.contains("application error") && id == 1000.0 {
            app_crash(findings, facts, data(0), data(3), data(6), data(7), &x.time);
            x.hit = true;
        } else if provider.contains("application hang") && id == 1002.0 {
            findings.add(
                Severity::Medium,
                "The game stopped responding",
                "Windows recorded a hang: the program stopped answering and was closed.",
                "Check drive, network and GPU stalls; lower graphics settings.",
                data(0),
            );
            x.hit = true;
        } else if provider.contains("windows error reporting") && id == 1001.0 {
            let evidence = short(&x.data.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(" | "), 200);
            if all.to_lowercase().contains("livekernelevent") {
                findings.add(
                    Severity::High,
                    "Kernel watchdog: a driver or device stopped responding",
                    "Windows logged a LiveKernelEvent, usually a graphics driver timeout or a failing device.",
                    "Clean-install the GPU driver, check temperatures, and update chipset and storage drivers.",
                    &evidence,
                );
            } else {
                findings.add(
                    Severity::Low,
                    "Windows Error Reporting kept a report",
                    "Windows saved a report for this problem, which may hold more files.",
                    "Look in the ReportArchive folder for the matching Report.wer and dump.",
                    &evidence,
                );
            }
        } else if (provider == "display" && id == 4101.0) || contains_any(&provider, &["nvlddmkm", "amdkmdag", "igfx"]) {
            findings.add(
                Severity::High,
                "Graphics driver stopped responding and recovered",
                "Windows reset the graphics driver after it timed out.",
                "Clean-install the GPU driver, lower overclocks, check temperatures and the power supply.",
                &format!("{} {}", x.time, x.provider),
            );
        } else if provider.contains("kernel-power") && id == 41.0 {
            findings.add(
                Severity::High,
                "The PC lost power or restarted unexpectedly",
                "Windows logged an unclean shutdown. This is a power, overheating or hardware problem, not a game bug.",
                "Check temperatures and the power supply, and look for a blue screen near that time.",
                &x.time,
            );
        } else if provider.contains("whea") && (16.0..=20.0).contains(&id) {
            findings.add(
                Severity::High,
                "Hardware error reported by the CPU or bus",
                "WHEA logs corrected or fatal hardware errors, often from CPU overclocks, bad RAM or PCIe problems.",
                "Remove CPU and RAM overclocks (including XMP/EXPO as a test), update the BIOS, and run a memory test.",
                &format!("{} event {}", x.time, js_number(id)),
            );
        } else if is_storage_provider(&provider) && [7.0, 11.0, 51.0, 55.0, 98.0, 129.0, 137.0, 153.0, 154.0].contains(&id) {
            findings.add(
                Severity::High,
                "Drive or file system errors",
                "Windows logged disk problems. Games that cannot read their files crash with in-page or corrupt-data errors.",
                "Check the drive (SMART, chkdsk), reseat or replace cables, and reinstall the game on a healthy drive.",
                &format!("{} event {} at {}", x.provider, js_number(id), x.time),
            );
        } else if provider.contains(".net runtime") && (id == 1026.0 || id == 1025.0) {
            findings.add(
                Severity::Medium,
                "Unhandled .NET exception",
                "A managed (.NET/Unity/Mono) exception went uncaught.",
                "Read the exception name in the evidence; update or remove mods.",
                &short(first_data_or_message, 300),
            );
        } else if provider.contains("resource-exhaustion") && id == 2004.0 {
            findings.add(
                Severity::Medium,
                "Windows ran low on memory",
                "Windows warned that memory was running out and closed programs.",
                "Close other apps, raise the page file, lower texture settings.",
                &short(&all, 200),
            );
        } else if contains_any(&provider, &["bugcheck", "systemerrorreporting"]) && id == 1001.0 {
            findings.add(
                Severity::High,
                "Blue screen (bug check)",
                "The system itself stopped. This is not a game crash.",
                "Open the minidump in WinDbg (!analyze -v) or check Reliability Monitor; update drivers.",
                &short(first_data_or_message, 200),
            );
        }
        for rule in TEXT_RULES.iter() {
            if rule.re.is_match(all.as_bytes()) {
                findings.add(rule.severity, rule.title, rule.why, rule.try_this, &format!("event {} ({})", js_number(id), x.provider));
            }
        }
        if x.hit {
            crash_times.push(parse_time_ms(&x.time).unwrap_or(0));
        }
    }

    // Events in the two minutes before a crash are worth showing whatever their level.
    let near = |x: &EventRow| {
        let t = parse_time_ms(&x.time).unwrap_or(0);
        crash_times.iter().any(|c| *c != 0 && t <= *c && *c - t <= 120_000)
    };
    let or_unknown = |t: &str| if t.is_empty() { "unknown".to_owned() } else { t.to_owned() };
    fact(facts, "Events in file", rows.len().to_string());
    fact(facts, "First event", or_unknown(rows.first().map(|r| r.time.as_str()).unwrap_or_default()));
    fact(facts, "Last event", or_unknown(rows.last().map(|r| r.time.as_str()).unwrap_or_default()));

    let shown: Vec<&EventRow> = rows.iter().filter(|x| x.hit || x.level <= 3.0 || near(x)).collect();
    shown[shown.len().saturating_sub(80)..]
        .iter()
        .map(|x| {
            let details = x.data.join(" | ");
            TimelineRow {
                time: format!("{}{}", display_time(&x.time), if near(x) && !x.hit { " \u{2022}" } else { "" }),
                source: short(&x.provider, 40),
                id: js_number(x.id),
                level: match x.level {
                    1.0 => "Critical".to_owned(),
                    2.0 => "Error".to_owned(),
                    3.0 => "Warning".to_owned(),
                    4.0 => "Info".to_owned(),
                    l => js_number(l),
                },
                details: short(if details.is_empty() { &x.message } else { &details }, 110),
            }
        })
        .collect()
}

fn is_storage_provider(lower: &str) -> bool {
    matches!(lower, "disk" | "ntfs" | "storahci" | "stornvme") || (lower.starts_with("iastor") && !lower.contains('\n'))
}

/// Analyses an XML report, using the current time to judge driver age.
pub fn analyze_xml(name: &str, text: &str) -> Report {
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    analyze_xml_at(name, text, now_ms)
}

/// Analyses an XML report as of `now_ms` (milliseconds since 1970).
pub fn analyze_xml_at(name: &str, text: &str, now_ms: i64) -> Report {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let safe = DOCTYPE.replace_all(text, "");
    let doc = match Document::parse(&safe) {
        Ok(doc) => doc,
        Err(err) => return damaged(name, text, &err.to_string()),
    };

    let root = doc.root_element();
    let root_name = lower_name(root);
    let leaves = collect_leaves(root);
    let mut findings = Findings::default();
    let mut facts: Facts = Vec::new();

    let get = |keys: &[&str]| value_of(&leaves, keys);
    let fact_from = |facts: &mut Facts, label: &str, keys: &[&str]| {
        let value = get(keys);
        if !value.is_empty() {
            fact(facts, label, short(value, 160));
        }
    };
    let is_true = |key: &str| get(&[key]).eq_ignore_ascii_case("true");

    let event_nodes: Vec<Node> = doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "Event").collect();
    let is_unreal = root_name == "fgenericcrashcontext" || !get(&["crashguid"]).is_empty();
    let is_dxdiag = root_name == "dxdiag";
    let is_wer = root_name == "werreportmetadata";
    let format = if is_unreal {
        "Unreal Engine crash context"
    } else if !event_nodes.is_empty() {
        "Windows Event Log export"
    } else if is_wer {
        "Windows Error Reporting metadata"
    } else if is_dxdiag {
        "DxDiag report"
    } else {
        "Generic XML"
    };
    fact(&mut facts, "Format", format);
    fact(&mut facts, "Elements scanned", doc.descendants().filter(Node::is_element).count().to_string());

    if is_unreal {
        fact_from(&mut facts, "Game", &["gamename", "executablename"]);
        fact_from(&mut facts, "Build", &["buildconfiguration"]);
        fact_from(&mut facts, "Engine version", &["engineversion"]);
        fact_from(&mut facts, "Crash type", &["crashtype"]);
        fact_from(&mut facts, "Platform", &["platformfullname"]);
        fact_from(&mut facts, "CPU", &["misc.cpubrand"]);
        fact_from(&mut facts, "GPU", &["misc.primarygpubrand"]);
        fact_from(&mut facts, "Seconds since start", &["secondssincestart"]);
        fact_from(&mut facts, "Error message", &["errormessage"]);
        fact_from(&mut facts, "Command line", &["commandline"]);
        match get(&["crashtype"]).to_lowercase().as_str() {
            "gpucrash" => findings.add(
                Severity::High,
                "GPU crash reported by the engine",
                "The engine recorded this as a graphics card or driver crash, not a game logic bug.",
                "Clean-install the GPU driver, lower overclocks, check temperatures and power supply.",
                "CrashType: GPUCrash",
            ),
            "hang" => findings.add(
                Severity::Medium,
                "The game stopped responding",
                "The engine's watchdog saw the game freeze and wrote this report.",
                "Check for drive, network or GPU stalls just before the crash; lower graphics settings.",
                "CrashType: Hang",
            ),
            "ensure" => findings.add(
                Severity::Low,
                "Only a non-fatal check fired",
                "An \"ensure\" is a warning-level check. The game normally keeps running after it.",
                "If the game did crash, scan the other report files from the same folder.",
                "CrashType: Ensure",
            ),
            _ => {}
        }
        if is_true("memorystats.bisoom") {
            let size = get(&["memorystats.oomallocationsize"]);
            findings.add(
                Severity::High,
                "Out of memory",
                "The engine flagged this crash as a failed memory allocation.",
                "Close other apps, raise the page file, lower texture quality and resolution.",
                &format!("Allocation size: {} bytes", if size.is_empty() { "unknown" } else { size }),
            );
        }
        let total = num(get(&["memorystats.totalphysical"]));
        let available = num(get(&["memorystats.availablephysical"]));
        if let (Some(total), Some(available)) = (total, available)
            && total != 0.0
            && available / total < 0.08
        {
            findings.add(
                Severity::Medium,
                "Memory was nearly used up",
                "Less than 8% of physical RAM was free when the game crashed.",
                "Close other apps, raise the page file, lower texture settings.",
                &format!("Free {}% of RAM", js_number((available / total * 100.0 + 0.5).floor())),
            );
        }
        if let Some(seconds) = num(get(&["secondssincestart"])).filter(|s| *s < 60.0) {
            findings.add(
                Severity::Medium,
                "Crashed within a minute of starting",
                "Crashes this early usually come from loading, shaders, drivers or a mod, not from play.",
                "Verify files, delete the shader cache, update the GPU driver, disable mods.",
                &format!("{} seconds after launch", js_number(seconds)),
            );
        }
        if is_true("misc.anticheatenabled") {
            findings.add(
                Severity::Low,
                "Anti-cheat was active",
                "Anti-cheat hooks into the game and can clash with overlays, drivers and security tools.",
                "Repair the anti-cheat from the launcher and close overlay and monitoring tools.",
                "Misc.AnticheatEnabled: true",
            );
        }
        let mut plugins: Vec<String> = Vec::new();
        for l in leaves.iter().filter(|l| l.path.contains("plugin") && rules::overlay_rule(&l.value).is_some()) {
            let plugin = short(&l.value, 80);
            if !plugins.contains(&plugin) {
                plugins.push(plugin);
            }
        }
        if !plugins.is_empty() {
            findings.add(
                Severity::Low,
                "Overlay or injected hook module",
                "A capture, overlay or injector module is listed in the crash report.",
                "Turn the overlay or capture tool off and retest.",
                &plugins.join("\n"),
            );
        }
    }

    if is_wer {
        fact_from(&mut facts, "Report type", &["eventtype"]);
        fact_from(&mut facts, "Windows", &["windowsntversion"]);
        fact_from(&mut facts, "Build", &["build"]);
        fact_from(&mut facts, "Product", &["product"]);
        let event_type = get(&["eventtype"]).to_lowercase();
        if event_type.contains("appcrash") {
            let (app, module, code, offset) = (get(&["parameter0"]), get(&["parameter3"]), get(&["parameter6"]), get(&["parameter7"]));
            app_crash(&mut findings, &mut facts, app, module, code, offset, "");
        } else if event_type.contains("apphang") {
            findings.add(
                Severity::Medium,
                "The game stopped responding",
                "Windows recorded a hang, not a crash.",
                "Check drive, network and GPU stalls; lower graphics settings.",
                get(&["parameter0"]),
            );
        }
    }

    let timeline = if event_nodes.is_empty() { Vec::new() } else { events(&mut findings, &mut facts, &event_nodes) };

    if is_dxdiag {
        fact_from(&mut facts, "Windows", &["operatingsystem"]);
        fact_from(&mut facts, "CPU", &["processor"]);
        fact_from(&mut facts, "Memory", &["memory"]);
        fact_from(&mut facts, "Page file", &["pagefile"]);
        fact_from(&mut facts, "DirectX", &["directxversion"]);
        let memory = get(&["memory"]);
        let ram_mb = MEMORY_MB.captures(memory).and_then(|m| num(&m[1]));
        if ram_mb.is_some_and(|mb| mb != 0.0 && mb < 8192.0) {
            findings.add(
                Severity::Low,
                "Low system memory",
                "Less than 8 GB of RAM leaves little room for modern games.",
                "Close other apps, lower texture settings, and consider more RAM.",
                memory,
            );
        }
        let mut real_cards: Vec<String> = Vec::new();
        for device in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "DisplayDevice") {
            let field = |name: &str| own(device.descendants().skip(1).find(|n| n.is_element() && n.tag_name().name() == name));
            let (card, driver, date) = (field("CardName"), field("DriverVersion"), field("DriverDate"));
            let (video_memory, model) = (field("DedicatedMemory"), field("DriverModel"));
            let day = date.split(' ').next().unwrap_or_default();
            let driver_text = if driver.is_empty() {
                String::new()
            } else {
                format!(" (driver {driver}{})", if date.is_empty() { String::new() } else { format!(", {day}") })
            };
            let memory_text = if video_memory.is_empty() { String::new() } else { format!(", {video_memory}") };
            fact(&mut facts, "Graphics card", format!("{card}{driver_text}{memory_text}"));
            if contains_any(&card.to_lowercase(), &["basic render", "basic display", "remote display"]) {
                findings.add(
                    Severity::High,
                    "Windows is using a basic display adapter",
                    "No real graphics driver is installed for this adapter, so games run badly or crash.",
                    "Install the latest driver from NVIDIA, AMD or Intel.",
                    &card,
                );
                continue;
            }
            real_cards.push(card.clone());
            const EIGHTEEN_MONTHS_MS: i64 = 548 * 86_400_000;
            if parse_time_ms(&date).is_some_and(|t| t != 0 && now_ms - t > EIGHTEEN_MONTHS_MS) {
                findings.add(
                    Severity::Medium,
                    "Graphics driver is over 18 months old",
                    "Older drivers miss fixes for newer games.",
                    "Clean-install the latest driver from the maker's site.",
                    &format!("{card} driver dated {day}"),
                );
            }
            if num(&video_memory).is_some_and(|mb| mb < 2048.0) && video_memory.to_lowercase().contains("mb") {
                findings.add(
                    Severity::Medium,
                    "Very little video memory",
                    "Under 2 GB of dedicated video memory forces games to swap textures through system memory.",
                    "Lower texture quality and resolution.",
                    &format!("{card}: {video_memory}"),
                );
            }
            if !model.is_empty() && !WDDM_2_OR_3.is_match(&model) {
                findings.add(
                    Severity::Low,
                    "Older graphics driver model",
                    "Modern DirectX 12 games expect WDDM 2.x or newer.",
                    "Update the graphics driver.",
                    &model,
                );
            }
        }
        if real_cards.len() > 1 {
            findings.add(
                Severity::Low,
                "Two graphics adapters in this PC",
                "Laptops and some desktops can run a game on the weaker integrated GPU by mistake.",
                "In Windows Settings > Graphics, set the game to use the high-performance GPU.",
                &real_cards.join("\n"),
            );
        }
        for l in &leaves {
            let value = l.value.to_lowercase();
            if l.key.contains("note") && contains_any(&value, &["problem", "error", "fail", "not working", "disabled"]) {
                findings.add(
                    Severity::Medium,
                    "DxDiag reported a problem",
                    "DxDiag found an issue on this PC.",
                    "Read the note and fix what it names, then run DxDiag again.",
                    &short(&l.value, 220),
                );
            }
        }
    }

    // Rules that apply to any XML: exception codes, log patterns and module names in the values.
    findings.scan_codes(&leaves.iter().map(|l| l.value.as_str()).collect::<Vec<_>>().join("\n"));
    let first_value = |re: &regex::bytes::Regex| leaves.iter().find(|l| shorter_than(&l.value, 4000) && re.is_match(l.value.as_bytes()));
    let located = |l: &Leaf| format!("{}: {}", l.path.strip_prefix('/').unwrap_or(&l.path), short(&l.value, 160));
    for rule in TEXT_RULES.iter() {
        if let Some(l) = first_value(&rule.re) {
            findings.add(rule.severity, rule.title, rule.why, rule.try_this, &located(l));
        }
    }
    for rule in MODULE_RULES.iter().filter(|r| !matches!(r.kind, ModuleKind::Runtime | ModuleKind::Audio)) {
        if let Some(l) = first_value(&rule.re) {
            let severity = if rule.kind == ModuleKind::Overlay { Severity::Low } else { Severity::Medium };
            findings.add(severity, &rule.title.replacen("Crash inside", "Mentions", 1), rule.why, rule.try_this, &located(l));
        }
    }

    let mut stack: Vec<(String, String)> = Vec::new();
    for l in &leaves {
        let is_stack = contains_any(&l.key, &["callstack", "stacktrace", "backtrace"]) || l.key == "stack";
        if is_stack && !shorter_than(&l.value, 21) {
            stack.extend(frames(&l.value));
        }
    }
    let classify = |module: &str| -> Option<&'static ModuleRule> {
        let lower = module.to_lowercase();
        let file = if lower.ends_with(".dll") || lower.ends_with(".exe") { module.to_owned() } else { format!("{module}.dll") };
        rules::module_rule(&file)
    };
    if !stack.is_empty() {
        // The first frame outside Windows and the C++ runtime is where the failing call came from.
        if let Some((module, function)) = stack.iter().find(|(m, _)| classify(m).is_none_or(|r| r.kind != ModuleKind::Runtime)) {
            match classify(module) {
                Some(rule) => {
                    let severity = if rule.kind == ModuleKind::Gpu { Severity::High } else { Severity::Medium };
                    let title = rule.title.replacen("Crash inside", "Call stack top is in", 1);
                    findings.add(severity, &title, rule.why, rule.try_this, &format!("{module} {function}"));
                }
                None => findings.add(
                    Severity::Medium,
                    &format!("The call stack starts in {module}"),
                    "The first frame outside Windows and the C++ runtime is in this module, so it is where the failing call came from.",
                    "If it is the game's own module, report the stack to the developer; if it is a mod or third-party DLL, update or remove it.",
                    &stack.iter().take(3).map(|(m, f)| format!("{m} {f}")).collect::<Vec<_>>().join("\n"),
                ),
            }
        }
        fact(&mut facts, "Call stack frames", stack.len().to_string());
    }

    let key_lines = leaves
        .iter()
        .filter(|l| contains_any(&l.key, &["error", "exception", "message", "reason", "fault", "assert"]) && shorter_than(&l.value, 600))
        .take(10)
        .map(located)
        .collect();
    let stack = stack
        .into_iter()
        .take(30)
        .map(|(module, function)| {
            let kind = classify(&module).map(|r| r.kind.label()).unwrap_or("Game or other").to_owned();
            StackFrame { module, function, kind }
        })
        .collect();

    Report {
        name: name.to_owned(),
        findings: findings.list,
        facts,
        key_lines,
        modules: Vec::new(),
        error: None,
        stack,
        timeline,
        xml_tree: Some(tree(root)),
    }
}
