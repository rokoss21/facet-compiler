//! RFC 0012. The replay command gets files and external anchors, never tools.
#![cfg(not(target_family = "wasm"))]
#[path = "support/tracked.rs"]
mod tracked;
#[path = "support/typed.rs"]
mod typed;

use fct_ast::{Edition, ValueNode};
use fct_engine::{
    execution_chain_head, execution_provenance, AttemptRecording,
    ConfirmedOutcome::{FailedConfirmed, Succeeded},
    EngineError, EngineResult, OperationLedger, ToolExecutor, ToolInvocation,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use tracked::{context, invocation, object};

fn fixture() -> Value {
    let mut v: Value = serde_json::from_str(include_str!("fixtures/attempt_replay.json")).unwrap();
    v["document_hash"] = json!(format!(
        "sha256:{:x}",
        Sha256::digest(v["source"].as_str().unwrap())
    ));
    v
}

fn executor(
    v: &Value,
    handler: impl Fn(&ToolInvocation) -> EngineResult<ValueNode> + Send + Sync + 'static,
) -> ToolExecutor {
    let mut exec =
        ToolExecutor::for_edition(Edition::from_version(v["edition"].as_str().unwrap()).unwrap());
    exec.register_contract(
        typed::contract(v["source"].as_str().unwrap()),
        String::new(),
    )
    .unwrap();
    exec.register_handler("Stock.reserve".into(), handler)
        .unwrap();
    exec
}

fn recording(v: &Value) -> AttemptRecording<'_> {
    AttemptRecording {
        run_id: "run-1",
        turn: 1,
        provider_id: "offline",
        provider_version: "1",
        canonical_request: &v["canonical"],
        provider_request: &v["request"],
        provider_response: &v["response"],
        verified_snapshot: &v["snapshot"],
    }
}

fn head(v: &Value) -> &str {
    v["provenance"]["hash_chain"]["head"].as_str().unwrap()
}

fn cli(receipt: &Value, replay: Option<(&str, &str)>, result: Option<&Value>, ok: bool) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let bytes = serde_json_canonicalizer::to_vec(receipt).unwrap();
    let path = dir.path().join("attempt.json");
    fs::write(&path, &bytes).unwrap();
    let bin = env!("CARGO_BIN_EXE_facet-fct");
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.args(["-p", "(version 1) (allow default) (deny network*)", bin]);
        c
    };
    #[cfg(not(target_os = "macos"))]
    let mut cmd = Command::new(bin);
    if let Some((anchor, snapshot)) = replay {
        cmd.args([
            "replay",
            "--expected-head",
            anchor,
            "--expected-snapshot",
            snapshot,
        ]);
    } else {
        cmd.arg("verify");
    }
    if let Some(value) = result {
        fs::write(
            dir.path().join("result.json"),
            serde_json::to_vec(value).unwrap(),
        )
        .unwrap();
        cmd.args(["--result", "result.json"]);
    }
    let out = cmd
        .current_dir(dir.path())
        .args(["--artifact", "attempt.json"])
        .output()
        .unwrap();
    assert_eq!(
        ok,
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    if let Some((anchor, snapshot)) = replay {
        let sidecar = dir.path().join("result.json");
        let native =
            facet_compiler::replay(&path, anchor, snapshot, result.map(|_| sidecar.as_path()));
        if ok {
            let mut bytes = serde_json_canonicalizer::to_vec(&native.unwrap()).unwrap();
            bytes.push(b'\n');
            assert_eq!(out.stdout, bytes);
        } else {
            assert_eq!(native, Err(facet_compiler::RuntimeError::Evidence));
        }
    }
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        1 + usize::from(result.is_some())
    );
    if !ok {
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("private-sentinel"));
    }
    out.stdout
}

fn recorded(v: &Value, state: &str) -> Value {
    let policy = object(&v["policy"]);
    let mut ctx = context(v, &policy);
    if state == "denied" {
        ctx.policy = None;
    }
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 10).unwrap();
    let no_dispatch = matches!(state, "denied" | "rejected" | "reserved" | "cancelled");
    let result = typed::node(&v["result"]);
    let exec = executor(v, move |_| {
        assert!(!no_dispatch, "handler must not run");
        Ok(result.clone())
    });
    let args = if state == "rejected" {
        json!({"units":0,"details":"private-sentinel"})
    } else {
        v["args"].clone()
    };
    let call = invocation(&args, "call-1");
    let mut guard_count = 0;
    let proposal = exec.propose_operation(&call, &ctx);
    let ticket = exec.reserve_recorded(call, &ctx, &mut db, 4, None, &recording(v), |_| {
        guard_count += 1;
        Ok(())
    });
    match state {
        "rejected" => assert!(matches!(ticket, Err(EngineError::InvalidArguments { .. }))),
        "denied" => assert!(matches!(ticket, Err(EngineError::PolicyDenied { .. }))),
        "reserved" => {
            let _pending = ticket.unwrap();
        }
        "cancelled" => ticket.unwrap().cancel().unwrap(),
        "succeeded" => {
            ticket.unwrap().dispatch(|_, _| Some(Succeeded)).unwrap();
        }
        "failed_confirmed" => assert!(matches!(
            ticket.unwrap().dispatch(|_, _| Some(FailedConfirmed)),
            Err(EngineError::OperationFailedConfirmed)
        )),
        "unknown" | "reconciled" => {
            assert!(matches!(
                ticket.unwrap().dispatch(|_, _| None),
                Err(EngineError::LedgerOutcomeUnknown)
            ));
            if state == "reconciled" {
                db.reconcile(&proposal.unwrap(), 4, Succeeded, ctx.actor_hash)
                    .unwrap();
            }
        }
        _ => panic!(),
    }
    assert_eq!(guard_count, usize::from(state != "rejected"));
    let receipt = db.attempt_evidence("run-1", 1, "call-1").unwrap();
    assert_eq!(
        receipt["provenance"]["events"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["state"],
        state
    );
    assert_eq!(receipt, db.attempt_evidence("run-1", 1, "call-1").unwrap());
    receipt
}

#[test]
fn recorded_attempt_binds_edition_to_policy_even_with_a_recomputed_head() {
    for (edition, version, wrong) in [("2.2.0-alpha.11", "1", "2"), ("2.2.0-alpha.12", "2", "1")] {
        let mut v = fixture();
        let source = v["source"]
            .as_str()
            .unwrap()
            .replace("2.2.0-alpha.6", edition)
            .replace(
                "allow: [",
                r#"allow: [{op: "tool_expose", name: "Stock.reserve"}, "#,
            );
        v["edition"] = edition.into();
        v["document_hash"] = json!(format!(
            "sha256:{}",
            fct_parser::compute_document_hash(&source)
        ));
        v["source"] = source.into();
        v["policy"]["allow"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!({"op":"tool_expose","name":"Stock.reserve"}));
        let mut receipt = recorded(&v, "succeeded");
        let envelope = json!({"policy_version":version,"policy":v["policy"]});
        assert_eq!(
            receipt["metadata"]["policy_hash"],
            format!(
                "sha256:{:x}",
                Sha256::digest(serde_json_canonicalizer::to_vec(&envelope).unwrap())
            )
        );
        assert_eq!(receipt["metadata"]["policy_version"], version);
        cli(&receipt, None, None, true);
        receipt["metadata"]["policy_version"] = wrong.into();
        receipt["provenance"] = execution_provenance(
            &json!({"domain":receipt["version"],"metadata":receipt["metadata"],"guard":receipt["guard"]}),
            receipt["provenance"]["events"].as_array().unwrap().clone(),
        ).unwrap();
        cli(&receipt, None, None, false);
    }
}

#[test]
fn documented_attempt_is_the_canonical_native_export() {
    let v = fixture();
    let receipt = recorded(&v, "succeeded");
    assert_eq!(
        serde_json_canonicalizer::to_string(&receipt).unwrap(),
        include_str!("../examples/replay/attempt.json").trim_end()
    );
    assert_eq!(
        v["result"],
        serde_json::from_str::<Value>(include_str!("../examples/replay/result.json")).unwrap()
    );
    let mut private = v;
    private["response"] = json!({"value":"private-sentinel"});
    private["snapshot"] = json!({"source":"private-sentinel"});
    private["args"]["details"] = json!("private-sentinel");
    private["result"] = json!("private-sentinel");
    let evidence = recorded(&private, "succeeded");
    assert_ne!(head(&receipt), head(&evidence));
    assert!(!evidence.to_string().contains("private-sentinel"));
}

#[test]
fn guard_undecidable_and_retry_remain_distinct_recordings() {
    let v = fixture();
    let policy = object(&v["policy"]);
    let mut ctx = context(&v, &policy);
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 10).unwrap();
    let mut exec = executor(&v, |_| panic!("must not run"));
    let bad = object(&json!({"allow":false}));
    ctx.policy = Some(&bad);
    let rec = recording(&v);
    let call = |id| invocation(&v["args"], id);
    assert!(matches!(
        exec.reserve_recorded(call("denied"), &ctx, &mut db, 4, None, &rec, |_| Ok(())),
        Err(EngineError::GuardUndecidable { .. })
    ));
    let denied = db.attempt_evidence("run-1", 1, "denied").unwrap();
    assert_eq!(denied["guard"]["error_code"], "F455");
    cli(&denied, None, None, true);
    ctx.policy = Some(&policy);
    exec.register_downstream(
        "Stock.reserve".into(),
        fct_engine::Downstream {
            service: "inventory".into(),
            idempotency: fct_engine::Idempotency::OperationKey,
            retry: fct_engine::RetryPolicy::AfterConfirmedFailure { max_calls: 2 },
        },
        |_, _| Ok(ValueNode::String("reserved".into())),
    )
    .unwrap();
    let ticket = exec
        .reserve_recorded(call("first"), &ctx, &mut db, 4, None, &rec, |_| Ok(()))
        .unwrap();
    let id = ticket.attempt_id();
    assert!(matches!(
        ticket.dispatch(|_, _| Some(FailedConfirmed)),
        Err(EngineError::OperationFailedConfirmed)
    ));
    let failed = db.attempt_evidence("run-1", 1, "first").unwrap();
    assert!(exec
        .reserve_recorded(call("first"), &ctx, &mut db, 4, Some(id), &rec, |_| Ok(()))
        .is_err());
    exec.reserve_recorded(call("second"), &ctx, &mut db, 4, Some(id), &rec, |_| Ok(()))
        .unwrap()
        .dispatch(|_, _| Some(Succeeded))
        .unwrap();
    let success = db.attempt_evidence("run-1", 1, "second").unwrap();
    assert_eq!(failed, db.attempt_evidence("run-1", 1, "first").unwrap());
    assert_eq!(
        failed["metadata"]["operation_id"],
        success["metadata"]["operation_id"]
    );
    assert_ne!(head(&failed), head(&success));
    assert_eq!(db.available().unwrap(), 6);
    cli(&success, None, None, true);
}

#[test]
fn native_prefixes_match_rfc_heads_and_verify_without_synthesizing_outcomes() {
    let v = fixture();
    for state in [
        "rejected",
        "denied",
        "reserved",
        "cancelled",
        "succeeded",
        "failed_confirmed",
        "unknown",
        "reconciled",
    ] {
        let receipt = recorded(&v, state);
        if state != "denied" {
            assert_eq!(v["heads"][state], head(&receipt), "{state}");
        } else {
            assert_eq!(receipt["guard"]["error_code"], "F454");
        }
        let verified: Value = serde_json::from_slice(&cli(&receipt, None, None, true)).unwrap();
        assert_eq!(verified["recorded_state"], state);
        assert_eq!(verified["execution_attested"], false);
        assert!(!receipt.to_string().contains("private-sentinel"));
    }
}

#[test]
fn replay_is_anchored_deterministic_and_never_dispatches() {
    let v = fixture();
    let snapshot = execution_chain_head(&v["snapshot"], &[]).unwrap();
    for state in [
        "succeeded",
        "denied",
        "rejected",
        "unknown",
        "reserved",
        "reconciled",
    ] {
        let receipt = recorded(&v, state);
        let anchor = Some((head(&receipt), snapshot.as_str()));
        let sidecar = (state == "succeeded").then_some(&v["result"]);
        let bytes = cli(&receipt, anchor, sidecar, true);
        assert_eq!(bytes, cli(&receipt, anchor, sidecar, true));
        let report: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(report["incomplete"], state == "reserved");
        assert!(report.get("result").is_none());
        assert_eq!(report["result_verified"].as_bool(), sidecar.map(|_| true));
        assert_eq!(report["recorded_state"], state);
        assert_eq!(report["decision"], receipt["guard"]["decision"]);
    }
}

#[test]
fn replay_rejects_wrong_state_head_and_result_including_missing_and_extra() {
    let v = fixture();
    let snapshot = execution_chain_head(&v["snapshot"], &[]).unwrap();
    let success = recorded(&v, "succeeded");
    let unknown = recorded(&v, "unknown");
    let result = Some(&v["result"]);
    let anchors = Some((head(&success), snapshot.as_str()));
    cli(&success, anchors, Some(&json!("private-sentinel")), false);
    cli(&success, anchors, None, false);
    cli(&unknown, Some((head(&unknown), &snapshot)), result, false);
    cli(&success, Some((head(&unknown), &snapshot)), result, false);
    cli(
        &success,
        Some((head(&success), head(&unknown))),
        result,
        false,
    );
    let mut tampered = success.clone();
    tampered["metadata"]["snapshot_hash"] = json!(head(&unknown));
    cli(&tampered, anchors, result, false);
    let mut null_fixture = fixture();
    null_fixture["source"] = json!(null_fixture["source"]
        .as_str()
        .unwrap()
        .replace("-> string", "-> any"));
    null_fixture["document_hash"] = json!(format!(
        "sha256:{:x}",
        Sha256::digest(null_fixture["source"].as_str().unwrap())
    ));
    null_fixture["result"] = Value::Null;
    let null_receipt = recorded(&null_fixture, "succeeded");
    let report: Value = serde_json::from_slice(&cli(
        &null_receipt,
        Some((head(&null_receipt), &snapshot)),
        Some(&Value::Null),
        true,
    ))
    .unwrap();
    assert!(report.get("result").is_none());
    assert_eq!(report["result_verified"], true);
}

#[test]
fn recomputed_heads_do_not_excuse_invalid_lifecycle_or_identity() {
    for i in 0..10 {
        let mut v = recorded(&fixture(), if i == 9 { "unknown" } else { "succeeded" });
        let events = &mut v["provenance"]["events"];
        match i {
            0 => {
                events.as_array_mut().unwrap().remove(3);
                events[3]["seq"] = 4.into();
            }
            1 => events[0]["seq"] = 0.into(),
            2 => events[0]["validation"] = "invalid".into(),
            3 => v["metadata"]["operation_id"] = v["metadata"]["intent_hash"].clone(),
            4 => v["guard"]["decision"] = "denied".into(),
            5 => v["guard"]["seq"] = 2.into(),
            6 => v["metadata"]["extra"] = "private-sentinel".into(),
            7 => v["version"] = "facet.evidence/4".into(),
            8 => v["guard"] = Value::Null,
            _ => v["provenance"]["events"][4]["error_hash"] = v["metadata"]["scope_hash"].clone(),
        }
        v["provenance"] = execution_provenance(
            &json!({"domain":v["version"],"metadata":v["metadata"],"guard":v["guard"]}),
            v["provenance"]["events"].as_array().unwrap().clone(),
        )
        .unwrap();
        cli(&v, None, None, false);
    }
}

#[test]
fn capture_conflicts_and_recorder_errors_cannot_dispatch_or_replace_history() {
    let v = fixture();
    let policy = object(&v["policy"]);
    let mut ctx = context(&v, &policy);
    let exec = executor(&v, |_| panic!("must not dispatch"));
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 10).unwrap();
    let call = || invocation(&v["args"], "call-1");
    let rec = recording(&v);
    assert!(matches!(
        exec.reserve_recorded(call(), &ctx, &mut db, 4, None, &rec, |_| Err(
            EngineError::LedgerUnavailable
        )),
        Err(EngineError::GuardUndecidable { .. })
    ));
    assert!(db.attempt_evidence("run-1", 1, "call-1").is_err());
    assert!(matches!(
        exec.reserve_recorded(call(), &ctx, &mut db, 11, None, &rec, |_| Ok(())),
        Err(EngineError::InsufficientBudget)
    ));
    let original = db.attempt_evidence("run-1", 1, "call-1").unwrap();
    assert_eq!(original["provenance"]["events"][2]["state"], "cancelled");
    ctx.intent_hash = v["handles"]["other-intent"].as_str().unwrap();
    assert!(exec
        .reserve_recorded(call(), &ctx, &mut db, 4, None, &rec, |_| Ok(()))
        .is_err());
    assert_eq!(db.available().unwrap(), 10);
    assert_eq!(db.attempt_evidence("run-1", 1, "call-1").unwrap(), original);
    for turn in [0, u64::MAX] {
        let mut invalid = recording(&v);
        invalid.turn = turn;
        assert!(exec
            .reserve_recorded(call(), &ctx, &mut db, 4, None, &invalid, |_| panic!())
            .is_err());
    }
    assert!(db.attempt_evidence("run-1", u64::MAX, "call-1").is_err());
}

#[test]
fn interrupted_dispatch_replays_only_the_prefix_then_recovery_marks_unknown() {
    let v = fixture();
    let policy = object(&v["policy"]);
    let ctx = context(&v, &policy);
    const CHILD: &str = "FCT_RECEIPT_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let mut db =
            OperationLedger::open(std::path::Path::new("attempts.db"), ctx.scope_hash, 10).unwrap();
        let exec = executor(&v, |_| {
            fs::write("entered", "1").unwrap();
            thread::sleep(Duration::from_secs(45));
            panic!("expected parent to stop the worker")
        });
        exec.reserve_recorded(
            invocation(&v["args"], "call-1"),
            &ctx,
            &mut db,
            4,
            None,
            &recording(&v),
            |_| Ok(()),
        )
        .unwrap()
        .dispatch(|_, _| panic!())
        .unwrap();
        unreachable!();
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("attempts.db");
    drop(OperationLedger::create(&path, ctx.scope_hash, 10).unwrap());
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "interrupted_dispatch_replays_only_the_prefix_then_recovery_marks_unknown",
        ])
        .env(CHILD, "1")
        .current_dir(dir.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !dir.path().join("entered").exists() && Instant::now() < deadline {
        assert!(child.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(dir.path().join("entered").exists());
    let mut db = OperationLedger::open(&path, ctx.scope_hash, 10).unwrap();
    let prefix = db.attempt_evidence("run-1", 1, "call-1").unwrap();
    assert_eq!(v["heads"]["dispatching"], head(&prefix));
    let before = fs::read(&path).unwrap();
    let snapshot = execution_chain_head(&v["snapshot"], &[]).unwrap();
    let report: Value =
        serde_json::from_slice(&cli(&prefix, Some((head(&prefix), &snapshot)), None, true))
            .unwrap();
    assert_eq!(report["incomplete"], true);
    assert_eq!(before, fs::read(&path).unwrap());
    assert_eq!(db.recover_quiescent().unwrap(), 1);
    let unknown = db.attempt_evidence("run-1", 1, "call-1").unwrap();
    assert_eq!(v["heads"]["unknown"], head(&unknown));
    assert_eq!(db.available().unwrap(), 6);
    let sentinel = executor(&v, |_| panic!("must not re-enter handler"));
    assert!(matches!(
        sentinel.reserve_operation(
            invocation(&v["args"], "again"),
            &ctx,
            &mut db,
            4,
            |_| Ok(())
        ),
        Err(EngineError::DuplicateOperation)
    ));
    assert_eq!(db.recover_quiescent().unwrap(), 0);
}
