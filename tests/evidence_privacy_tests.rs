//! FACET §13.12: only a new projection is public, never the underlying commitments.
use fct_engine::{execution_chain_head, execution_provenance};
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

const SOURCE: &str = r#"@meta
  facet_version: "2.2.0-alpha.8"
@interface Stock
  fn check(item: string) -> string (effect="read")
@policy
  allow:
    - {op: "tool_expose", name: "Stock.check"}
    - {op: "tool_call", name: "Stock.check", id: "internal-rule"}
@vars
  prompt: @input(type="string")
@system
  tools: [$Stock]
  content: "PRIVATE-system"
@user
  content: $prompt
"#;

fn outcomes() -> Value {
    let vectors: Value =
        serde_json::from_str(include_str!("fixtures/public_outcomes.json")).unwrap();
    assert_eq!(vectors["edition"], fct_ast::PREVIEW_VERSION);
    vectors["outcomes"].clone()
}

fn command(dir: &Path, args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(dir)
        .args(["--verbose", "--json-logs"])
        .args(args)
        .output()
        .unwrap();
    for bytes in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(bytes);
        for sentinel in [
            "PRIVATE-",
            "Authorization",
            "payment_token",
            "internal-rule",
            "Bearer ",
        ] {
            assert!(!text.contains(sentinel), "leaked {sentinel}");
        }
    }
    out
}

fn json_output(out: Output, success: bool) -> Value {
    assert_eq!(out.status.success(), success, "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn agent(dir: &Path, source: &str, script: Value, opts: &[&str]) -> Output {
    fs::write(dir.join("contract.facet"), source).unwrap();
    fs::write(dir.join("turns.json"), script.to_string()).unwrap();
    fs::write(dir.join("inputs.json"), r#"{"prompt":"PRIVATE-prompt"}"#).unwrap();
    let mut args = vec![
        "agent",
        "--input",
        "contract.facet",
        "--runtime-input",
        "inputs.json",
        "--script",
        "turns.json",
        "--exec",
    ];
    args.extend(opts);
    command(dir, &args)
}

fn script(item: &str) -> Value {
    json!({"turns":[{"tool_calls":[{"id":"PRIVATE-correlation","name":"Stock.check","arguments":{"item":item}}]},
        {"text":"PRIVATE-response"}],"tool_results":{"Stock.check":"PRIVATE-result"},
        "headers":{"Authorization":"Bearer PRIVATE-access"},"payment_token":"PRIVATE-card","raw":true})
}

const RETAIN: &[&str] = &["--artifact", "local.json", "--journal", "local.jsonl"];

#[test]
fn private_inputs_change_evidence_not_public_outcomes() {
    let mut cases = Vec::new();
    for item in ["PRIVATE-item", "PRIVATE-other"] {
        let dir = tempdir().unwrap();
        let p = dir.path();
        let summary = json_output(agent(p, SOURCE, script(item), RETAIN), true);
        assert_eq!(summary["dispatch_count"], 1);
        assert_eq!(summary["has_final_text"], true);
        assert_eq!(summary["outcome_hash"], outcomes()["completed"]);
        let mut private_head = Value::Null;
        for name in ["local.json", "local.jsonl"] {
            let file = p.join(name);
            let bytes = fs::read_to_string(&file).unwrap();
            assert!(!bytes.contains("PRIVATE-"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
            }
            if name == "local.json" {
                let artifact: Value = serde_json::from_str(&bytes).unwrap();
                private_head = artifact["provenance"]["hash_chain"]["head"].clone();
            }
        }
        let verified = json_output(
            command(
                p,
                &[
                    "verify",
                    "--profile",
                    "hypervisor",
                    "--mode",
                    "exec",
                    "--artifact",
                    "local.json",
                    "--expected-head",
                    private_head.as_str().unwrap(),
                ],
            ),
            true,
        );
        assert_eq!(verified["matches_expected_head"], true);
        assert!(!verified.to_string().contains("sha256:"));
        let report = json_output(command(p, &["report", "--journal", "local.jsonl"]), true);
        assert!(report.get("artifact").is_none() && report.get("journal_head").is_none());
        assert_eq!(report["outcome_hash"], summary["outcome_hash"]);
        for public in [&summary, &report] {
            assert_eq!(public.to_string().matches("sha256:").count(), 1);
        }
        let journal = fs::read_to_string(p.join("local.jsonl")).unwrap();
        let prefix = journal.lines().next().unwrap().to_owned() + "\n";
        fs::write(p.join("prefix"), prefix).unwrap();
        let incomplete = json_output(command(p, &["report", "--journal", "prefix"]), true);
        assert_eq!(incomplete["outcome_hash"], outcomes()["incomplete"]);
        cases.push((summary, report, private_head));
    }
    assert_ne!(cases[0].2, cases[1].2);
    assert_eq!(cases[0].0, cases[1].0);
    assert_eq!(cases[0].1, cases[1].1);
}

#[test]
fn failures_keep_categories_without_payloads_or_telemetry_leaks() {
    let dir = tempdir().unwrap();
    let p = dir.path();
    let mut fail = script("PRIVATE-argument");
    fail["tool_results"] = json!({});
    fail["tool_errors"] = json!(["Stock.check"]);
    let failed = json_output(agent(p, SOURCE, fail, RETAIN), false);
    assert_eq!(failed["outcome_hash"], outcomes()["handler_failed"]);
    assert_eq!(failed["handler_entries"][0]["status"], "unknown");
    for file in ["local.json", "local.jsonl"] {
        assert!(!fs::read_to_string(p.join(file))
            .unwrap()
            .contains("PRIVATE-"));
    }
    let denied = SOURCE
        .lines()
        .filter(|s| !s.contains("tool_call"))
        .collect::<Vec<_>>()
        .join("\n");
    let result = json_output(agent(p, &denied, script("PRIVATE-argument"), &[]), false);
    assert_eq!(result["dispatch_count"], 0);
    assert_eq!(result["outcome_hash"], outcomes()["policy_denied"]);
    let bad = json!({"responses":[{"error":{"message":"PRIVATE-provider","headers":{"Authorization":"Bearer PRIVATE-key"}}}]});
    let provider = json_output(
        agent(p, SOURCE, bad, &["--provider", "openai-compat"]),
        false,
    );
    assert_eq!(provider["stop"], "provider_rejected");
    let err = agent(p, "@user\n  content: PRIVATE-syntax", script("x"), &[]);
    assert!(!err.status.success());
    assert!(err.stdout.is_empty());
    let bad_error = json!({"tool_errors":[{"message":"PRIVATE-handler"}]});
    let err = agent(p, SOURCE, bad_error, &[]);
    assert!(!err.status.success());
    assert!(err.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn run_replaces_permissive_outputs_without_following_links() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("contract.facet"), "@user\n  content: \"hello\"\n").unwrap();
    let artifact = p.join("execution.json");
    let old = p.join("prior.json");
    fs::write(&old, "unchanged").unwrap();
    symlink(&old, &artifact).unwrap();
    for _ in 0..2 {
        let result = json_output(
            command(p, &["run", "--input", "contract.facet", "--format", "json"]),
            true,
        );
        assert_eq!(result["messages"][0]["content"], "hello");
        assert_eq!(fs::read_to_string(&old).unwrap(), "unchanged");
        assert!(!artifact.is_symlink());
        assert_eq!(artifact.metadata().unwrap().permissions().mode() & 0o077, 0);
        fs::set_permissions(&artifact, fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[test]
fn agent_retention_is_explicit_and_cannot_overwrite_evidence() {
    let dir = tempdir().unwrap();
    let p = dir.path();
    let input = script("PRIVATE-stock");
    let result = json_output(agent(p, SOURCE, input.clone(), &[]), true);
    assert_eq!(result["stop"], "completed");
    assert_eq!(fs::read_dir(p).unwrap().count(), 3);
    let conflict = agent(p, SOURCE, input.clone(), &["--journal", "no-artifact"]);
    assert!(!conflict.status.success() && !p.join("no-artifact").exists());
    let flags = ["--artifact", "private.json"];
    assert!(agent(p, SOURCE, input.clone(), &flags).status.success());
    let bytes = fs::read(p.join("private.json")).unwrap();
    let reuse = agent(p, SOURCE, input, &flags);
    assert!(!reuse.status.success() && reuse.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&reuse.stderr).contains("recorded handler returned"));
    assert_eq!(fs::read(p.join("private.json")).unwrap(), bytes);
    assert!(!p.join("execution.json").exists());
}

fn stock() -> Value {
    serde_json::from_str(include_str!("../examples/replay/attempt.json")).unwrap()
}

fn replay(artifact: &Value, value: Value, show: bool) -> Output {
    let dir = tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("attempt.json"), artifact.to_string()).unwrap();
    fs::write(p.join("result.json"), value.to_string()).unwrap();
    let mut args = vec![
        "replay",
        "--artifact",
        "attempt.json",
        "--result",
        "result.json",
        "--expected-head",
        artifact["provenance"]["hash_chain"]["head"]
            .as_str()
            .unwrap(),
        "--expected-snapshot",
        artifact["metadata"]["snapshot_hash"].as_str().unwrap(),
    ];
    if show {
        args.push("--show-fixture-result");
    }
    let out = command(p, &args);
    assert_eq!(fs::read_dir(p).unwrap().count(), 2);
    out
}

#[test]
fn only_explicit_pinned_replay_displays_a_result() {
    let receipt = stock();
    let redacted = json_output(replay(&receipt, json!("reserved"), false), true);
    assert!(redacted.get("result").is_none());
    assert_eq!(redacted["result_verified"], true);
    assert_eq!(redacted["outcome_hash"], outcomes()["succeeded"]);
    let opted = json_output(replay(&receipt, json!("reserved"), true), true);
    assert_eq!(opted["result"], "reserved");
}

#[test]
fn even_a_consistent_private_receipt_cannot_opt_itself_in() {
    for result in [json!("PRIVATE-1234"), json!("reserved")] {
        let mut v = stock();
        v["metadata"]["run_id"] = json!("PRIVATE-run");
        v["metadata"]["call_id"] = json!("PRIVATE-call");
        let mut events = v["provenance"]["events"].as_array().unwrap().clone();
        events.last_mut().unwrap()["result_hash"] =
            execution_chain_head(&result, &[]).unwrap().into();
        v["provenance"] = execution_provenance(
            &json!({"domain":"facet.evidence/3","metadata":v["metadata"],"guard":v["guard"]}),
            events,
        )
        .unwrap();
        let public = json_output(replay(&v, result.clone(), false), true);
        assert_eq!(public["result_verified"], true);
        assert_eq!(public.to_string().matches("sha256:").count(), 1);
        assert_eq!(public["outcome_hash"], outcomes()["succeeded"]);
        for key in [
            "run_id",
            "call_id",
            "operation_id",
            "events",
            "result",
            "head",
        ] {
            assert!(public.get(key).is_none());
        }
        let attempted = replay(&v, result, true);
        assert!(!attempted.status.success() && attempted.stdout.is_empty());
    }
}
