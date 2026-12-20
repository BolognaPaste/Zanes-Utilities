//! Port of test/unit/crash-analyzer.test.js: the same cases against the Rust analyzer.

mod common;

use common::{DumpSpec, Mod, build};
use zanes_utilities::crash::{DumpError, Report, Severity, analyze_dump, analyze_text, parse_dump, scan_bytes};

fn fact<'a>(r: &'a Report, key: &str) -> Option<&'a str> {
    r.facts.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn game(base: u64) -> Mod {
    Mod { name: "D:\\Game\\game.exe", base, size: 0x10_0000 }
}

#[test]
fn parse_dump_rejects_data_without_the_mdmp_signature() {
    assert_eq!(parse_dump(&[0u8; 64]), Err(DumpError::NotMinidump));
}

#[test]
fn parse_dump_reads_exception_modules_and_system_info() {
    let buf = build(&DumpSpec {
        mods: vec![
            Mod { name: "C:\\Games\\Cool\\cool.exe", base: 0x7ff6_0000_0000, size: 0x10_0000 },
            Mod { name: "C:\\Windows\\System32\\nvwgf2umx.dll", base: 0x7ffa_0000_0000, size: 0x50_0000 },
        ],
        ..DumpSpec::default()
    });
    let d = parse_dump(&buf).expect("parses");
    assert_eq!(d.code, Some(0xc000_0005));
    assert_eq!(d.thread_id, Some(4242));
    assert_eq!(d.modules.len(), 2);
    assert_eq!(d.modules[1].name, "C:\\Windows\\System32\\nvwgf2umx.dll");
    assert_eq!(d.os.as_deref(), Some("10.0 build 22631"));
    assert_eq!(d.params.len(), 2);
}

#[test]
fn dump_access_violation_inside_the_nvidia_driver_is_a_graphics_driver_crash() {
    let buf = build(&DumpSpec {
        addr: 0x7ffa_0000_1000,
        mods: vec![game(0x7ff6_0000_0000), Mod { name: "C:\\Windows\\System32\\nvwgf2umx.dll", base: 0x7ffa_0000_0000, size: 0x50_0000 }],
        ..DumpSpec::default()
    });
    let r = analyze_dump("crash.dmp", &buf);
    assert_eq!(r.findings[0].title, "Access violation");
    assert!(r.findings[0].evidence.as_deref().unwrap().contains("Tried to read address 0x10"));
    assert!(r.findings[0].why.contains("near zero"));
    let driver = r.findings.iter().find(|f| f.title.contains("NVIDIA graphics driver")).expect("an NVIDIA driver finding");
    assert_eq!(driver.severity, Severity::High);
    assert_eq!(fact(&r, "Faulting module"), Some("nvwgf2umx.dll +0x1000"));
    assert_eq!(fact(&r, "Architecture"), Some("x64"));
    assert_eq!(fact(&r, "Crash time (UTC)"), Some("Thu, 09 Oct 2025 08:53:20 GMT"));
}

#[test]
fn dump_overlay_modules_that_did_not_fault_are_listed_as_contributing() {
    let buf = build(&DumpSpec {
        code: 0xc000_0374,
        addr: 0x7ff6_0000_0100,
        params: vec![],
        mods: vec![game(0x7ff6_0000_0000), Mod { name: "C:\\x\\GameOverlayRenderer64.dll", base: 0x7ffb_0000_0000, size: 0x1_0000 }],
        ..DumpSpec::default()
    });
    let r = analyze_dump("crash.dmp", &buf);
    assert_eq!(r.findings[0].title, "Heap corruption");
    let overlay = r.findings.iter().find(|f| f.title.contains("Overlay, hook or anti-cheat")).expect("an overlay finding");
    assert_eq!(overlay.severity, Severity::Low);
    assert!(overlay.evidence.as_deref().unwrap().contains("GameOverlayRenderer64.dll"));
}

#[test]
fn dump_unknown_exception_code_gets_a_generic_explanation() {
    let buf = build(&DumpSpec { code: 0xc0de_f00d, addr: 1, params: vec![], ..DumpSpec::default() });
    let r = analyze_dump("x.dmp", &buf);
    assert_eq!(r.findings[0].title, "Unknown exception 0xC0DEF00D");
    assert_eq!(fact(&r, "Faulting module"), Some("Not in any loaded module (jumped into invalid memory)"));
}

#[test]
fn dump_truncated_reports_an_error_instead_of_panicking() {
    let buf = build(&DumpSpec::default());
    let r = analyze_dump("cut.dmp", &buf[..40]);
    assert!(r.error.is_some());
    assert!(r.findings.is_empty());
    // Every possible cut point must fail cleanly or parse, never panic.
    for len in 0..buf.len() {
        let _ = analyze_dump("cut.dmp", &buf[..len]);
    }
}

#[test]
fn text_rules_match_with_line_numbers_and_the_right_severity() {
    let log =
        ["Loading level", "Warning: slow frame", "EXCEPTION_ACCESS_VIOLATION reading 0x0", "bad_alloc while loading textures"].join("\n");
    let r = analyze_text("game.log", &log);
    let violation = r.findings.iter().find(|f| f.title == "Memory access violation").expect("access violation");
    let memory = r.findings.iter().find(|f| f.title == "Out of memory").expect("out of memory");
    assert_eq!(violation.severity, Severity::High);
    assert!(violation.evidence.as_deref().unwrap().starts_with("line 3:"));
    assert!(memory.evidence.as_deref().unwrap().starts_with("line 4:"));
    assert_eq!(r.facts, vec![("Lines read".to_owned(), "4".to_owned())]);
}

#[test]
fn text_overlay_modules_named_in_a_log_are_low_severity_findings() {
    let r = analyze_text("g.log", "hooking via reshade64.dll\nfatal error");
    let overlay = r.findings.iter().find(|f| f.title == "Overlay or injected hook module").expect("overlay finding");
    assert_eq!(overlay.severity, Severity::Low);
    assert!(r.key_lines.iter().any(|k| k.contains("fatal error")));
}

#[test]
fn text_very_long_lines_are_clipped_and_an_empty_file_yields_no_findings() {
    assert!(analyze_text("e.log", "").findings.is_empty());
    let r = analyze_text("long.log", &format!("{} bad_alloc", "x".repeat(10000)));
    assert!(r.findings.is_empty(), "text beyond the 4000-character clip is not scanned");
}

#[test]
fn text_patterns_ignore_case_and_windows_line_endings() {
    let r = analyze_text("g.log", "ok\r\nOUT OF MEMORY while streaming\r\nDxgi_Error_Device_Removed\r\n");
    assert!(r.findings.iter().any(|f| f.title == "Out of memory"));
    assert!(r.findings.iter().any(|f| f.title == "GPU crash or driver reset"));
    assert_eq!(fact(&r, "Lines read"), Some("4"));
}

#[test]
fn scan_a_minidump_is_analysed_as_a_dump() {
    let buf = build(&DumpSpec { mods: vec![game(0x7ff6_0000_0000)], ..DumpSpec::default() });
    let r = scan_bytes("crash.dmp", &buf);
    assert_eq!(r.name, "crash.dmp");
    assert_eq!(r.findings[0].title, "Access violation");
    assert_eq!(r.modules.len(), 1);
}

#[test]
fn scan_utf8_and_utf16_logs_are_scanned_as_text() {
    let text = "start\nEXCEPTION_ACCESS_VIOLATION reading 0x0";
    let utf8 = scan_bytes("game.log", text.as_bytes());
    assert!(utf8.findings.iter().any(|f| f.title == "Memory access violation"));
    let mut wide = vec![0xff, 0xfe];
    wide.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    let utf16 = scan_bytes("wide.log", &wide);
    assert!(utf16.findings.iter().any(|f| f.title == "Memory access violation"));
}

#[test]
fn scan_xml_kernel_dumps_and_other_binaries() {
    let xml = scan_bytes("report.xml", "\u{feff}<?xml version=\"1.0\"?><Root/>".as_bytes());
    assert_eq!(xml.name, "report.xml");
    assert_eq!(fact(&xml, "Format"), Some("Generic XML"));
    let mut kernel = b"PAGEDU64".to_vec();
    kernel.extend([0u8; 64]);
    assert_eq!(scan_bytes("MEMORY.DMP", &kernel).findings[0].title, "Windows kernel (blue screen) dump");
    let binary = scan_bytes("data.bin", &[0u8; 64]);
    assert!(binary.error.as_deref().unwrap().contains("binary file in a format this tool does not recognize"));
}

#[test]
fn summary_lists_findings_most_likely_first() {
    let mut r = analyze_text("g.log", "hooking via reshade64.dll\nbad_alloc");
    r.sort_findings();
    let summary = r.summary();
    let lines: Vec<&str> = summary.lines().collect();
    assert_eq!(lines[0], "Crash analysis: g.log");
    assert!(lines[1].starts_with("1. [Most likely] Out of memory: "));
    assert!(lines[1].ends_with("(line 2: bad_alloc)"));
    assert!(lines[2].starts_with("2. [Contributing] Overlay or injected hook module: "));
}
