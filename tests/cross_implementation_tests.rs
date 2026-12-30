//! Two implementations, one specification.
//!
//! `conformance/second_impl` is a Core-profile implementation written from the
//! specification text rather than from this source tree. Compare exact Core
//! outputs and check the Hypervisor's packed messages independently.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

// Each differential suite launches many short-lived processes, including the same debug CLI.
static CLI_SUITE: Mutex<()> = Mutex::new(());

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
    let _suite = CLI_SUITE.lock().unwrap_or_else(|e| e.into_inner());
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
    let _suite = CLI_SUITE.lock().unwrap_or_else(|e| e.into_inner());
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
fn compatibility_core_resolves_only_unquoted_references() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("entry.facet");
    let compile = |source: &str| {
        std::fs::write(&input, source).unwrap();
        Command::new(python().expect("Python 3 is required for Core comparisons"))
            .arg(root.join("conformance/second_impl/facet_core.py"))
            .arg(&input)
            .output()
            .unwrap()
    };
    let result = compile(
        r#"@vars
  cfg: {show: false, text: "resolved"}
@system(when=$cfg.show)
  content: "hidden"
@user
  content: $cfg.text
@assistant
  content: "$cfg.text"
"#,
    );
    assert!(result.status.success());
    let request: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(request["metadata"]["facet_version"], "2.1.3");
    assert_eq!(
        request["messages"],
        serde_json::json!([
            {"role":"user","content":"resolved"},
            {"role":"assistant","content":"$cfg.text"}
        ])
    );
    for (value, code) in [
        ("$missing", "F401"),
        ("$cfg.missing", "F405"),
        ("$cfg.0", "F452"),
        ("$cfg", "F451"),
        ("$cfg.text |> trim()", "F801"),
    ] {
        let output = compile(&format!(
            "@vars\n  cfg: {{text: \"ok\"}}\n@user\n  content: {value}\n"
        ));
        assert_eq!(output.status.code(), Some(1), "{value}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).starts_with(&format!("{code}:")));
    }
}

#[test]
fn second_implementation_agrees_on_document_hashes() {
    let _suite = CLI_SUITE.lock().unwrap_or_else(|e| e.into_inner());
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(python().expect("Python 3 is required for Core comparisons"))
        .arg(root.join("conformance/second_impl/cross_check.py"))
        .arg(env!("CARGO_BIN_EXE_facet-fct"))
        .arg(root.join("examples/spec"))
        .current_dir(root)
        .output()
        .expect("run the cross-implementation check");

    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "example comparison failed:\n{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for version in ["2.2.0-alpha.10", "2.2.0-alpha.11", "2.2.0-alpha.12"] {
        assert!(
            report.contains(&format!(
                "{version}: 3 identical Core requests, 9 matching F801"
            )),
            "{report}"
        );
    }
    assert!(
        report.contains("2.1.3: 3 profile checks passed, 9 Python Core F801"),
        "{report}"
    );
}
