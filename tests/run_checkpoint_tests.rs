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
fn host_limits_keep_the_verified_prefix_and_stop_before_the_next_call() {
    let mut batch = script();
    let mut second = batch["turns"][0]["tool_calls"][0].clone();
    second["id"] = json!("c2");
    batch["turns"][0]["tool_calls"]
        .as_array_mut()
        .unwrap()
        .push(second);
    for (flag, value, limit, stop, returns) in [
        (
            "--max-calls-per-turn",
            "1",
            "calls_per_turn",
            "host_failure",
            json!([]),
        ),
        (
            "--max-payload-bytes",
            "1",
            "payload_bytes",
            "host_failure",
            json!([]),
        ),
        (
            "--action-timeout-ms",
            "0",
            "action_timeout",
            "host_failure",
            json!([]),
        ),
        (
            "--cancel-after-calls",
            "0",
            "cancelled",
            "host_failure",
            json!([]),
        ),
        (
            "--cancel-after-calls",
            "1",
            "cancelled",
            "host_failure",
            json!(["validated_result"]),
        ),
        (
            "--max-result-bytes",
            "15",
            "result_bytes",
            "handler_failed",
            json!(["unknown"]),
        ),
    ] {
        let dir = tempdir().unwrap();
        let out = run(dir.path(), SOURCE, batch.clone(), &["--exec", flag, value]);
        assert!(!out.status.success(), "{flag}");
        let summary: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
        let path = dir.path().join("run.jsonl");
        let record = report(&path);
        assert_eq!(summary["limit_error"], limit, "{flag}");
        assert_eq!(summary["stop"], stop);
        assert_eq!(summary["dispatch_count"], returns.as_array().unwrap().len());
        assert_eq!(record["stop"], stop);
        assert_eq!(record["returns"], returns);
        assert_eq!(record["incomplete"], false);
        assert_eq!(
            record["artifact"],
            serde_json::from_slice::<Value>(&fs::read(dir.path().join("result.json")).unwrap())
                .unwrap()
        );
        let guards = record["artifact"]["provenance"]["events"]
            .as_array()
            .unwrap();
        assert_eq!(
            guards.iter().filter(|e| e["op"] == "tool_call").count(),
            returns.as_array().unwrap().len()
        );
        for bytes in [out.stdout, out.stderr, fs::read(path).unwrap()] {
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains("private-") && !text.contains("7654321"));
        }
    }
    check(
        SOURCE,
        batch,
        &[
            "--exec",
            "--max-calls-per-turn",
            "2",
            "--max-result-bytes",
            "16",
        ],
        "completed",
        json!(["validated_result", "validated_result"]),
    );
}

#[test]
fn recorded_provider_requests_and_responses_are_bounded_before_dispatch() {
    for (value, response) in [
        ("1", json!({})),
        (
            "4096",
            json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"x".repeat(5000)}}]}),
        ),
    ] {
        let dir = tempdir().unwrap();
        let out = run(
            dir.path(),
            SOURCE,
            json!({"responses":[response]}),
            &[
                "--exec",
                "--provider",
                "openai-compat",
                "--max-payload-bytes",
                value,
            ],
        );
        assert!(!out.status.success());
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(summary["limit_error"], "payload_bytes");
        assert_eq!(summary["dispatch_count"], 0);
        assert_eq!(
            report(&dir.path().join("run.jsonl"))["stop"],
            "host_failure"
        );
    }
}

#[test]
fn recorded_agent_preserves_explicit_exposure_and_call_under_both_policies() {
    for (edition, policy) in [("alpha.11", "1"), ("alpha.12", "2")] {
        let dir = tempdir().unwrap();
        let source = SOURCE.replace("alpha.7", edition);
        let out = run(dir.path(), &source, script(), &["--exec"]);
        assert!(out.status.success(), "{out:?}");
        let result = report(&dir.path().join("run.jsonl"));
        assert_eq!(result["stop"], "completed");
        assert_eq!(result["returns"], json!(["validated_result"]));
        let artifact = &result["artifact"];
        assert_eq!(artifact["metadata"]["policy_version"], policy);
        assert_eq!(
            artifact,
            &serde_json::from_slice::<Value>(&fs::read(dir.path().join("result.json")).unwrap())
                .unwrap()
        );
        let ops: Vec<_> = artifact["provenance"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["name"] == "Stock.reserve")
            .map(|event| {
                (
                    event["op"].as_str().unwrap(),
                    event["decision"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(ops, [("tool_expose", "allowed"), ("tool_call", "allowed")]);
    }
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
fn provider_failures_keep_one_committed_return_and_stop_before_turn_three() {
    let call = |id: &str| {
        json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant",
        "tool_calls":[{"id":id,"type":"function","function":{"name":"Stock__reserve","arguments":"{\"units\":1}"}}]}}]})
    };
    for (status, kind, reason) in [
        ("transport", "transport_failed", "transport_failed"),
        ("cancelled", "cancelled", "cancelled"),
        ("incomplete", "incomplete", "incomplete"),
        (
            "schema_enforcement_failed",
            "schema_failed",
            "schema_enforcement_failed",
        ),
        ("refusal", "refused", "refusal"),
        ("failed", "provider_failed", "failed"),
        (
            "private-unsupported",
            "unsupported",
            "unsupported_terminal_status",
        ),
        ("malformed", "malformed", "malformed_response"),
    ] {
        let dir = tempdir().unwrap();
        let mut second = call("second");
        let mut stage = "response";
        match status {
            "transport" => stage = "transport",
            "malformed" => {
                second["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
                    json!("private-broken")
            }
            _ => second["status"] = json!(status),
        };
        let mut recording = json!({"responses":[call("first"),second,call("third")],"tool_results":{"Stock.reserve":"private-receipt"}});
        if status == "transport" {
            recording["transport_failure_at"] = json!(2);
        }
        let out = run(
            dir.path(),
            SOURCE,
            recording,
            &["--exec", "--provider", "openai-compat"],
        );
        assert!(!out.status.success(), "{status}");
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(summary["turns"], 2);
        assert_eq!(summary["stop"], "provider_rejected");
        assert_eq!(summary["provider_error"], reason);
        assert_eq!(
            summary["provider_failure"],
            json!({"kind":kind,"stage":stage})
        );
        assert_eq!(summary["dispatch_count"], 1);
        assert!(!summary.to_string().contains("private-"));
        assert!(!String::from_utf8_lossy(&out.stderr).contains("private-"));
        let path = dir.path().join("run.jsonl");
        let recovered = report(&path);
        assert_eq!(recovered["returns"], json!(["validated_result"]));
        assert_eq!(recovered["stop"], "provider_rejected");
        assert_eq!(recovered["turns"], 2);
        assert_eq!(recovered["outcome_hash"], summary["outcome_hash"]);
        assert_eq!(
            recovered["artifact"],
            serde_json::from_slice::<Value>(&fs::read(dir.path().join("result.json")).unwrap())
                .unwrap()
        );
        let events = recovered["artifact"]["provenance"]["events"]
            .as_array()
            .unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| event["op"] == "tool_call")
                .count(),
            1
        );
        assert!(!fs::read_to_string(path).unwrap().contains("private-"));
    }
}

#[test]
fn render_failure_is_terminal_before_a_provider_call() {
    let dir = tempdir().unwrap();
    let out = run(
        dir.path(),
        SOURCE,
        json!({"responses":[{}]}),
        &["--exec", "--provider", "anthropic-messages", "--model", ""],
    );
    assert!(!out.status.success());
    let summary: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        summary["provider_failure"],
        json!({"kind":"unsupported","stage":"request"})
    );
    assert_eq!(summary["dispatch_count"], 0);
    let recovered = report(&dir.path().join("run.jsonl"));
    assert_eq!(recovered["stop"], "provider_rejected");
    assert_eq!(recovered["returns"], json!([]));
}

#[test]
fn a_bad_second_scripted_turn_does_not_erase_a_valid_return() {
    for (second, stop) in [
        (json!({}), "provider_rejected"),
        (
            json!({"tool_calls":[{"id":"c2","name":"Stock.reserve","arguments":{"units":"invalid"}}]}),
            "invalid_arguments",
        ),
    ] {
        let mut recorded = script();
        recorded["turns"][1] = second;
        recorded["turns"]
            .as_array_mut()
            .unwrap()
            .push(json!({"text":"private-never"}));
        check(
            SOURCE,
            recorded,
            &["--exec"],
            stop,
            json!(["validated_result"]),
        );
    }
}

#[test]
fn oversize_history_keeps_the_committed_result_and_never_runs_the_next_turn() {
    let call = |id: &str| {
        json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant",
        "tool_calls":[{"id":id,"type":"function","function":{"name":"Stock__reserve","arguments":"{\"units\":1}"}}]}}]})
    };
    let script = json!({"responses":[call("first"),call("second")],"tool_results":{"Stock.reserve":"x".repeat(750)}});
    for (budget, stage, expected) in [(32, "response", 0), (512, "continuation", 1)] {
        let source = format!("@context\n  budget: {budget}\n{SOURCE}");
        let mut heads = vec![];
        for _ in 0..2 {
            let dir = tempdir().unwrap();
            let out = run(
                dir.path(),
                &source,
                script.clone(),
                &["--exec", "--provider", "openai-compat"],
            );
            assert!(!out.status.success());
            let summary: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(summary["turns"], 1);
            assert_eq!(summary["dispatch_count"], expected);
            assert_eq!(summary["provider_error"], "context_budget_exceeded");
            assert_eq!(
                summary["provider_failure"],
                json!({"stage":stage,"kind":"context_budget"})
            );
            let recovered = report(&dir.path().join("run.jsonl"));
            assert_eq!(recovered["stop"], "provider_rejected");
            assert_eq!(
                recovered["returns"],
                if expected == 1 {
                    json!(["validated_result"])
                } else {
                    json!([])
                }
            );
            heads.push(recovered["journal_head"].clone());
        }
        assert_eq!(heads[0], heads[1]);
    }
}

#[test]
fn invalid_transport_injection_cannot_start_a_run() {
    for (turn, options) in [
        (1, vec!["--exec"]),
        (0, vec!["--exec", "--provider", "openai-compat"]),
        (
            2,
            vec!["--exec", "--provider", "openai-compat", "--max-turns", "1"],
        ),
    ] {
        let dir = tempdir().unwrap();
        let out = run(
            dir.path(),
            SOURCE,
            json!({"transport_failure_at":turn}),
            &options,
        );
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(!dir.path().join("run.jsonl").exists());
        assert!(!dir.path().join("result.json").exists());
    }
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
