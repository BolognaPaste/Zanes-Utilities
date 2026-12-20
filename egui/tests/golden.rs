//! Parity with the Electron app: every fixture must give exactly what the JavaScript analyzer gave for it.
//! `fixtures/expected.json` is recorded from the real crash-core.js and xml-deep.js by `fixtures/generate-expected.js`.

use std::path::Path;

use serde_json::{Value, json};
use zanes_utilities::crash::{Report, Severity, XmlNode, scan_bytes};

fn severity_code(s: Severity) -> &'static str {
    match s {
        Severity::High => "H",
        Severity::Medium => "M",
        Severity::Low => "L",
    }
}

/// The XML structure as the page showed it: one line per element, in document order.
fn flatten(node: &XmlNode, out: &mut Vec<String>) {
    if node.child_count == 0 {
        out.push(match &node.text {
            Some(text) => format!("{} {text}", node.label),
            None => node.label.clone(),
        });
    } else {
        out.push(format!("{} ({})", node.label, node.child_count));
        node.children.iter().for_each(|c| flatten(c, out));
    }
}

/// The report in the shape `generate-expected.js` records.
fn as_recorded(r: &Report) -> Value {
    let mut tree = Vec::new();
    if let Some(t) = &r.xml_tree {
        flatten(&t.root, &mut tree);
    }
    json!({
        "err": r.error,
        "findings": r.findings.iter().map(|f| json!({
            "s": severity_code(f.severity), "t": f.title, "w": f.why, "x": f.try_this, "e": f.evidence,
        })).collect::<Vec<_>>(),
        "facts": r.facts.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
        "key": r.key_lines,
        "mods": r.modules,
        "stack": r.stack.iter().enumerate().map(|(i, f)| json!([i.to_string(), f.module, f.function, f.kind])).collect::<Vec<_>>(),
        "timeline": r.timeline.iter().map(|t| json!([t.time, t.source, t.id, t.level, t.details])).collect::<Vec<_>>(),
        "tree": tree,
        "treeTruncated": r.xml_tree.as_ref().is_some_and(|t| t.truncated),
    })
}

#[test]
fn every_fixture_matches_the_javascript_analyzer() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures");
    let expected: Value = serde_json::from_slice(&std::fs::read(dir.join("expected.json")).expect("expected.json")).expect("valid JSON");
    let expected = expected.as_object().expect("an object keyed by fixture name");
    assert!(expected.len() >= 17, "expected.json lists every fixture");

    let mut failures = Vec::new();
    for (name, want) in expected {
        let bytes = std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("fixture {name}: {e}"));
        let mut got = as_recorded(&scan_bytes(name, &bytes));
        let mut want = want.clone();
        // The two XML parsers word a syntax error differently; everything else about a damaged file must match.
        if name == "damaged.xml" {
            for report in [&mut got, &mut want] {
                for f in report["findings"].as_array_mut().expect("findings") {
                    if f["t"] == "The XML file is damaged or cut off" {
                        f["e"] = Value::Null;
                    }
                }
            }
        }
        for key in ["err", "findings", "facts", "key", "mods", "stack", "timeline", "tree", "treeTruncated"] {
            if got[key] != want[key] {
                failures.push(format!(
                    "{name}: \"{key}\" differs\n  rust: {}\n  js:   {}",
                    serde_json::to_string(&got[key]).unwrap_or_default(),
                    serde_json::to_string(&want[key]).unwrap_or_default()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{} difference(s) from the JavaScript analyzer:\n\n{}", failures.len(), failures.join("\n\n"));
}
