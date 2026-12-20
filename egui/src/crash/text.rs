//! Plain-text crash log scan: the first line matching each rule becomes a finding.

use super::rules::{KEY_LINE, MODULE_RULES, ModuleKind, TEXT_RULES};
use super::{Finding, Report, Severity, take_chars};

/// Lines longer than this are cut before matching, so one huge line cannot stall the scan.
const MAX_LINE_CHARS: usize = 4000;

fn clip(line: &str) -> &str {
    // A line of at most 4000 bytes has at most 4000 characters, so most lines skip the count.
    if line.len() <= MAX_LINE_CHARS { line } else { take_chars(line, MAX_LINE_CHARS) }
}

/// Analyses a text log.
pub fn analyze_text(name: &str, text: &str) -> Report {
    let lines: Vec<&str> = text.split('\n').map(|l| clip(l.strip_suffix('\r').unwrap_or(l))).collect();
    let first_match = |re: &regex::bytes::Regex| lines.iter().position(|l| re.is_match(l.as_bytes()));
    let evidence = |i: usize| format!("line {}: {}", i + 1, take_chars(lines[i].trim(), 220));

    let mut report = Report::named(name);
    for rule in TEXT_RULES.iter() {
        if let Some(i) = first_match(&rule.re) {
            report.findings.push(Finding::new(rule.severity, rule.title, rule.why, rule.try_this).with_evidence(evidence(i)));
        }
    }
    for rule in MODULE_RULES.iter().filter(|r| !matches!(r.kind, ModuleKind::Runtime | ModuleKind::Audio)) {
        if let Some(i) = first_match(&rule.re) {
            let severity = if rule.kind == ModuleKind::Overlay { Severity::Low } else { Severity::Medium };
            let title = rule.title.replacen("Crash inside", "Mentions", 1);
            report.findings.push(Finding::new(severity, title, rule.why, rule.try_this).with_evidence(evidence(i)));
        }
    }
    report.key_lines = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| KEY_LINE.is_match(l.as_bytes()))
        .take(10)
        .map(|(i, l)| format!("{}: {}", i + 1, take_chars(l.trim(), 180)))
        .collect();
    report.facts.push(("Lines read".to_owned(), lines.len().to_string()));
    report
}
