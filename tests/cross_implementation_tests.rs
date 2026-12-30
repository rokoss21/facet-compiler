//! Two implementations, one specification.
//!
//! `conformance/second_impl` is a Core-profile implementation written from the
//! specification text rather than from this source tree. This test runs both
//! over the example corpus and fails on any divergence that is not already
//! documented — a new one means the two read the same text differently, which
//! is a question about the specification before it is a question about either
//! implementation.

use std::path::Path;
use std::process::Command;

fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|candidate| {
        Command::new(candidate)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    })
}

#[test]
fn canonical_bytes_match_jcs_vectors_in_both_implementations() {
    // Test serialization below the grammar layer: Core has no floating-point
    // message content and identifiers cannot contain supplementary characters.
    let sample = serde_json::json!({
        "numbers": [-0.0, 1.0, 1e-7, 1e-6, -1.23e-5, 1e20, 1e21, 5e-324],
        "keys": [{"\u{e000}": true, "\u{10000}": null, "\r": "é\n\u{f}"}]
    });
    let expected = concat!(
        r#"{"keys":[{"\r":"é\n\u000f","#,
        "\"\u{10000}\":null,\"\u{e000}\":true}],",
        r#""numbers":[0,1,1e-7,0.000001,-0.0000123,100000000000000000000,1e+21,5e-324]}"#
    );
    assert_eq!(
        serde_json_canonicalizer::to_string(&sample).unwrap(),
        expected
    );
    let output = Command::new(python().expect("Python 3 is required for the JCS comparison"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("conformance/second_impl"))
        .args([
            "-c",
            r#"
import json, sys
from facet_core import jcs
for invalid in (float('inf'), float('-inf'), float('nan'), '\ud800'):
    try:
        jcs([invalid])
    except ValueError:
        continue
    raise AssertionError("accepted invalid JCS value")
sys.stdout.buffer.write(jcs(json.loads(sys.argv[1])).encode('utf-8'))
"#,
        ])
        .arg(sample.to_string())
        .env("PYTHONUTF8", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, expected.as_bytes());
}

#[test]
fn portable_core_matches_canonical_bytes_and_errors() {
    let output = Command::new(python().expect("Python 3 is required for RFC 0016"))
        .arg("conformance/second_impl/check_portable_core.py")
        .arg(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn hypervisor_string_layout_matches_independent_prefix_search() {
    let output = Command::new(python().expect("Python 3 is required for layout comparison"))
        .arg("conformance/second_impl/check_layout.py")
        .arg(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn second_implementation_agrees_on_document_hashes() {
    let Some(python) = python() else {
        eprintln!("no python interpreter available; skipping cross-implementation check");
        return;
    };

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(python)
        .arg(root.join("conformance/second_impl/cross_check.py"))
        .arg(env!("CARGO_BIN_EXE_facet-fct"))
        .arg(root.join("examples/spec"))
        .current_dir(root)
        .output()
        .expect("run the cross-implementation check");

    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the two implementations diverged in a way that is not documented:\n{report}"
    );
    assert!(
        report.contains("agrees (document_hash + messages)"),
        "the check must actually compare something:\n{report}"
    );
}
