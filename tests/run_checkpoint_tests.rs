//! Offline §13.11 checkpoints: distinguish permission, observed returns and terminal outcomes.
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_facet-fct");
const SOURCE: &str = r#"@meta
  facet_version: "2.2.0-alpha.7"

@interface Stock
  fn reserve(units: int) -> string (effect="write")

@policy
  allow:
    - { op: "tool_expose", name: "Stock.reserve", effect: "write" }
    - { op: "tool_call", name: "Stock.reserve", effect: "write" }

@system
  tools: [$Stock]
  content: "private-prompt"
@user
  content: "reserve"
"#;

fn script() -> Value {
    json!({"turns":[{"tool_calls":[{"id":"c1","name":"Stock.reserve","arguments":{"units":7654321}}]},
        {"text":"private-text"}],"tool_results":{"Stock.reserve":"private-result"}})
}

fn run(dir: &Path, source: &str, script: Value, options: &[&str]) -> Output {
    fs::write(dir.join("agent.facet"), source).unwrap();
    fs::write(dir.join("script.json"), script.to_string()).unwrap();
    Command::new(BIN)
        .current_dir(dir)
        .args([
            "agent",
            "--input",
            "agent.facet",
            "--script",
            "script.json",
            "--journal",
            "run.jsonl",
            "--artifact",
            "result.json",
        ])
        .args(options)
        .output()
        .unwrap()
}

fn read(path: &Path, extra: &[&str]) -> Output {
    Command::new(BIN)
        .args(["report", "--journal"])
        .arg(path)
        .args(extra)
        .output()
        .unwrap()
}

fn report(path: &Path) -> Value {
    let output = read(path, &["--private"]);
    assert!(output.status.success(), "{:?}", output);
    serde_json::from_slice(&output.stdout).unwrap()
}

fn check(source: &str, script: Value, opts: &[&str], reason: &str, returns: Value) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let out = run(root, source, script, opts);
    let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    let path = root.join("run.jsonl");
    let result = report(&path);
    assert_eq!(result["stop"], reason);
    assert_eq!(result["turns"], summary["turns"]);
    assert_eq!(result["returns"], returns);
    assert_eq!(result["incomplete"], false);
    assert_eq!(result["execution_attested"], false);
    assert_eq!(
        result["artifact"],
        serde_json::from_slice::<Value>(&fs::read(root.join("result.json")).unwrap()).unwrap()
    );
    assert!(summary.get("hash_chain_head").is_none());
    assert_eq!(result["outcome_hash"], summary["outcome_hash"]);
    let raw = fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("private-") && !raw.contains("7654321"));
    assert!(read(
        &path,
        &["--expected-head", result["journal_head"].as_str().unwrap()]
    )
    .status
    .success());
    assert!(!read(&path, &["--expected-head", "wrong"]).status.success());
    assert_eq!(fs::read_to_string(path).unwrap(), raw);
}

#[test]
fn agent_preserves_guards_and_returns_across_terminal_outcomes() {
    check(
        SOURCE,
        script(),
        &["--exec"],
        "completed",
        json!(["validated_result"]),
    );
    check(
        SOURCE,
        script(),
        &["--exec", "--max-turns", "1"],
        "max_turns",
        json!(["validated_result"]),
    );
    let mut early = script();
    early["turns"].as_array_mut().unwrap().pop();
    check(
        SOURCE,
        early,
        &["--exec"],
        "recording_exhausted",
        json!(["validated_result"]),
    );
    let mut invalid = script();
    invalid["turns"][0]["tool_calls"][0]["arguments"]["units"] = json!("wrong");
    check(SOURCE, invalid, &["--exec"], "invalid_arguments", json!([]));
    let denied = SOURCE
        .lines()
        .filter(|line| !line.contains("tool_call"))
        .collect::<Vec<_>>()
        .join("\n");
    check(&denied, script(), &["--exec"], "policy_denied", json!([]));
    let mut failed = script();
    failed["tool_results"] = json!({});
    check(
        SOURCE,
        failed.clone(),
        &["--exec"],
        "missing_handler",
        json!([]),
    );
    failed["tool_errors"] = json!(["Stock.reserve"]);
    check(
        SOURCE,
        failed,
        &["--exec"],
        "handler_failed",
        json!(["unknown"]),
    );
    let mut bad = script();
    bad["tool_results"]["Stock.reserve"] = json!(false);
    check(
        SOURCE,
        bad,
        &["--exec"],
        "invalid_result",
        json!(["unknown"]),
    );
    check(
        SOURCE,
        json!({"responses":[{}]}),
        &["--exec", "--provider", "openai-compat"],
        "provider_rejected",
        json!([]),
    );
}

#[test]
fn incompatible_editions_and_existing_files_fail_before_dispatch() {
    let dir = tempdir().unwrap();
    let p = dir.path();
    let path = p.join("run.jsonl");
    assert!(!run(p, SOURCE, script(), &["--pure"]).status.success());
    assert!(!run(
        p,
        &SOURCE.replace("alpha.7", "alpha.6"),
        script(),
        &["--exec"]
    )
    .status
    .success());
    assert!(!path.exists());
    fs::write(p.join("result.json"), "keep").unwrap();
    assert!(!run(p, SOURCE, script(), &["--exec"]).status.success());
    let prefix = fs::read(&path).unwrap();
    let result = report(&path);
    assert_eq!(result["incomplete"], true);
    assert!(result["stop"].is_null());
    assert!(!result["artifact"]["provenance"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["op"] == "tool_call"));
    assert!(!run(p, SOURCE, script(), &["--exec"]).status.success());
    assert_eq!(fs::read(path).unwrap(), prefix);
    assert_eq!(fs::read_to_string(p.join("result.json")).unwrap(), "keep");
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/run_checkpoints.json")).unwrap()
}

fn lines(records: &[Value]) -> String {
    let mut head = fct_engine::execution_chain_head(&json!({"domain":"facet.run/1"}), &[]).unwrap();
    let mut data = String::new();
    for (i, mut record) in records.iter().cloned().enumerate() {
        record["seq"] = json!(i + 1);
        head = fct_engine::execution_chain_head(&json!({"prev":head,"event":record}), &[]).unwrap();
        data.push_str(
            &serde_json_canonicalizer::to_string(&json!({"record":record,"head":head})).unwrap(),
        );
        data.push('\n');
    }
    data
}

fn start() -> Value {
    json!({"kind":"start","metadata":fixture()["metadata"]})
}
fn guard() -> Value {
    json!({"kind":"guard","event":fixture()["guard"]})
}
fn returned(status: &str) -> Value {
    json!({"kind":"return","status":status})
}
fn stop(reason: &str) -> Value {
    json!({"kind":"stop","reason":reason,"turns":2})
}

#[test]
fn six_rfc_heads_match_including_incomplete_and_denied() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("journal");
    let mut denied = guard();
    denied["event"]["decision"] = json!("denied");
    denied["event"]["error_code"] = json!("F454");
    for (key, records) in [
        (
            "completed",
            vec![
                start(),
                guard(),
                returned("validated_result"),
                stop("completed"),
            ],
        ),
        ("incomplete", vec![start(), guard()]),
        ("denied", vec![start(), denied, stop("policy_denied")]),
        (
            "failed",
            vec![
                start(),
                guard(),
                returned("unknown"),
                stop("handler_failed"),
            ],
        ),
        ("rejected", vec![start(), stop("provider_rejected")]),
        (
            "exhausted",
            vec![
                start(),
                guard(),
                returned("validated_result"),
                stop("recording_exhausted"),
            ],
        ),
    ] {
        fs::write(&path, lines(&records)).unwrap();
        let r = report(&path);
        assert_eq!(r["journal_head"], fixture()["heads"][key]);
        assert_eq!(r["incomplete"], key == "incomplete");
    }
}

#[test]
fn reject_rehashed_illegal_transitions_and_corrupt_framing() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("journal");
    let reject = |s: String| {
        fs::write(&path, s).unwrap();
        let out = read(&path, &[]);
        assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
    };
    let mut wrong = guard();
    wrong["event"]["seq"] = json!(2);
    let mut extra = start();
    extra["metadata"]["prompt"] = json!("unexpected");
    let mut bad = guard();
    bad["event"]["decision"] = json!("denied");
    bad["event"]["error_code"] = json!("F455");
    for records in [
        vec![extra],
        vec![start(), wrong],
        vec![start(), start()],
        vec![start(), guard(), stop("completed")],
        vec![start(), bad, stop("policy_denied")],
        vec![start(), returned("validated_result")],
        vec![start(), guard(), returned("unknown"), stop("completed")],
        vec![start(), stop("handler_failed")],
    ] {
        reject(lines(&records));
    }
    let data = lines(&[start(), stop("completed")]);
    reject(data.replace("completed", "max_turns"));
    reject(data.replace("{\"head\"", "{ \"head\""));
    reject(data.clone() + "{");
    reject(lines(&[start()]) + "{\n");
    reject("{".into());
    reject(" ".repeat((8 << 20) + 1));
    fs::write(&path, data.trim_end()).unwrap();
    let r = report(&path);
    assert_eq!(r["incomplete"], true);
    assert_eq!(r["truncated"], true);
    assert!(r["stop"].is_null());
}
