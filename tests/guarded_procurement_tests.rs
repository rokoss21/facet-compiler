#![cfg(not(target_family = "wasm"))]
#[path = "../examples/guarded-procurement/main.rs"]
mod demo;

use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn read(dir: &Path, name: &str) -> Value {
    let data = fs::read(dir.join(name)).unwrap();
    let v = fct_adapter::decode_json(&data).unwrap();
    assert_eq!(data, serde_json_canonicalizer::to_vec(&v).unwrap());
    v
}

#[test]
fn both_dialects_match_the_matrix_and_preserve_unknown_attempts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("evidence");
    assert_eq!(demo::run(Some(&dir)).unwrap(), 16);
    let rows = read(&dir, "summary.json");
    let mut metrics = read(&dir, "metrics.json");
    for (key, expected) in [("compile_us", 32), ("guard_us", 32)] {
        let h = metrics.as_object_mut().unwrap().remove(key).unwrap();
        let buckets = ["le_100", "le_1000", "le_10000", "count"].map(|k| h[k].as_u64().unwrap());
        assert_eq!(h.as_object().unwrap().len(), buckets.len());
        assert!(buckets.is_sorted());
        assert_eq!(buckets[3], expected);
    }
    // Exact allowlist: no case names, arguments, identifiers or digests.
    assert_eq!(
        metrics,
        json!({
            "attempted": 40, "validated": 32, "allowed": 20, "denied": 8, "undecidable": 4,
            "dispatch_count": 14, "unknown": 8, "reconciled": 0, "succeeded": 6
        })
    );
    let cases: std::collections::HashSet<_> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[0].as_str().unwrap())
        .collect();
    assert_eq!(cases.len(), 16);
    for prefix in ["chat", "messages"] {
        for (case, state) in [
            ("allow", "succeeded"),
            ("restart", "succeeded"),
            ("retry_unknown", "unknown"),
            ("unconfirmed", "denied"),
            ("aggregate", "succeeded"),
        ] {
            let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
                .current_dir(&dir)
                .args(["verify", "--artifact", &format!("{prefix}-{case}.json")])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{case}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let report = fct_adapter::decode_json(&out.stdout).unwrap();
            assert_eq!(report["recorded_state"], state);
            assert_eq!(report["execution_attested"], false);
        }
        for case in ["hidden_tool", "wrong_type", "invalid_tail"] {
            assert!(!dir.join(format!("{prefix}-{case}.json")).exists());
        }
    }
    assert!(demo::run(Some(&dir)).is_err());
    assert_eq!(rows, read(&dir, "summary.json"));
}

#[test]
fn anchored_replay_shares_operation_identity_but_not_wire_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("evidence");
    demo::run(Some(&dir)).unwrap();
    let pins = fct_adapter::decode_json(include_bytes!(
        "../examples/guarded-procurement/anchors.json"
    ))
    .unwrap();
    let chat = read(&dir, "chat-allow.json");
    let messages = read(&dir, "messages-allow.json");
    for key in [
        "operation_id",
        "proposal_hash",
        "document_hash",
        "snapshot_hash",
    ] {
        assert!(chat["metadata"][key].is_string());
        assert_eq!(chat["metadata"][key], messages["metadata"][key]);
    }
    assert_ne!(
        chat["metadata"]["provider_response_hash"],
        messages["metadata"]["provider_response_hash"]
    );
    for prefix in ["chat", "messages"] {
        assert_eq!(
            read(&dir, &format!("{prefix}-result.json")),
            json!("synthetic-receipt")
        );
        for anchor in ["chat", "messages"] {
            let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
                .current_dir(&dir)
                .args([
                    "replay",
                    "--artifact",
                    &format!("{prefix}-allow.json"),
                    "--result",
                    &format!("{prefix}-result.json"),
                    "--expected-head",
                    pins[anchor].as_str().unwrap(),
                    "--expected-snapshot",
                    pins["snapshot"].as_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert_eq!(
                out.status.success(),
                prefix == anchor,
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            if prefix != anchor {
                assert!(out.stdout.is_empty());
            }
        }
    }
}
