//! Native §13.8 tests: no providers or live tools. SIGKILL tests use a child test binary.
#![cfg(not(target_family = "wasm"))]

#[path = "support/tracked.rs"]
mod tracked;
#[path = "support/typed.rs"]
mod typed;

use fct_ast::{Edition, ValueNode};
use fct_engine::{
    ConfirmedOutcome::{FailedConfirmed, Succeeded},
    EngineError, EngineResult, ExecutionMode, OperationLedger, ToolExecutor, ToolInvocation,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use tracked::{context, invocation, object};

fn vectors() -> Value {
    let mut v: Value =
        serde_json::from_str(include_str!("fixtures/operation_identity.json")).unwrap();
    let ledger: Value =
        serde_json::from_str(include_str!("fixtures/operation_ledger.json")).unwrap();
    v["document_hash"] = json!(format!(
        "sha256:{:x}",
        Sha256::digest(ledger["source"].as_str().unwrap())
    ));
    v["ledger"] = ledger;
    v
}

fn executor(
    v: &Value,
    handler: impl Fn(&ToolInvocation) -> EngineResult<ValueNode> + Send + Sync + 'static,
) -> ToolExecutor {
    let c = typed::contract(v["ledger"]["source"].as_str().unwrap());
    let mut exec = ToolExecutor::for_edition(Edition::from_version(c.facet_version()).unwrap());
    exec.register_contract(c, String::new()).unwrap();
    exec.register_handler("Stock.reserve".into(), handler)
        .unwrap();
    exec
}

fn request() -> ToolInvocation {
    invocation(&json!({"units":4, "details":null}), "first")
}

fn success() -> EngineResult<ValueNode> {
    Ok(ValueNode::String("reserved".into()))
}

#[test]
fn rfc_0010_balances_and_transitions_match_on_disk_and_in_memory() {
    let v = vectors();
    let policy = object(&v["policy"]);
    for row in v["ledger"]["cases"].as_array().unwrap() {
        let case = row["id"].as_str().unwrap();
        let charge = row["charge"].as_i64().unwrap();
        let budget = v["ledger"]["budget"].as_i64().unwrap();
        for disk in [false, true] {
            let mut ctx = context(&v, &policy);
            if case == "denied" {
                ctx.policy = None;
            }
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("operations.db");
            let mut db = if disk {
                OperationLedger::create(&file, ctx.scope_hash, budget).unwrap()
            } else {
                OperationLedger::in_memory(ctx.scope_hash, budget).unwrap()
            };
            let calls = Arc::new(AtomicUsize::new(0));
            let counter = calls.clone();
            let id = case.to_string();
            let exec = executor(&v, move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                match id.as_str() {
                    "dispatch_crash" => panic!("synthetic interruption"),
                    "lost_ack" | "reconcile_failure" | "reconcile_success" => {
                        Err(EngineError::ExecutionError {
                            message: "lost ack".into(),
                        })
                    }
                    "invalid_return" => Ok(typed::node(&json!(false))),
                    _ => success(),
                }
            });
            let proposal = exec.propose_operation(&request(), &ctx).unwrap();
            let key = proposal.operation_id();
            let mut decisions = 0;
            let result = exec.reserve_operation(request(), &ctx, &mut db, charge, |d| {
                decisions += 1;
                assert_eq!(d.decision == "denied", case == "denied");
                assert_eq!(calls.load(Ordering::SeqCst), 0);
                Ok(())
            });
            match case {
                "denied" => assert!(matches!(result, Err(EngineError::PolicyDenied { .. }))),
                "over_budget" => assert!(matches!(result, Err(EngineError::InsufficientBudget))),
                "reserved_crash" => drop(result.unwrap()),
                "dispatch_crash" => {
                    let ticket = result.unwrap();
                    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                        || ticket.dispatch(|_, _| None)
                    ))
                    .is_err());
                }
                _ => {
                    let reply = result.unwrap().dispatch(|candidate, _| {
                        assert_eq!(candidate.proposal_hash(), proposal.proposal_hash());
                        match case {
                            "success" => Some(Succeeded),
                            "declined" => Some(FailedConfirmed),
                            "unconfirmed" => None,
                            _ => panic!("invalid or missing output reached confirmation"),
                        }
                    });
                    match case {
                        "success" => assert!(reply.is_ok()),
                        "declined" => {
                            assert!(matches!(reply, Err(EngineError::OperationFailedConfirmed)))
                        }
                        "invalid_return" => {
                            assert!(matches!(reply, Err(EngineError::InvalidResult { .. })))
                        }
                        "unconfirmed" => {
                            assert!(matches!(reply, Err(EngineError::LedgerOutcomeUnknown)))
                        }
                        _ => assert!(matches!(reply, Err(EngineError::HandlerFailed { .. }))),
                    }
                }
            }
            assert_eq!(decisions, 1);
            if disk {
                drop(db);
                db = OperationLedger::open(&file, ctx.scope_hash, budget).unwrap();
            }
            db.recover_quiescent().unwrap();
            assert_eq!(db.recover_quiescent().unwrap(), 0);
            if case.starts_with("reconcile") {
                let confirmation = if case == "reconcile_success" {
                    Succeeded
                } else {
                    FailedConfirmed
                };
                let receipt = v["handles"]["other-actor"].as_str().unwrap();
                assert!(db
                    .reconcile(&proposal, charge + 1, confirmation, receipt)
                    .is_err());
                assert!(db
                    .reconcile(&proposal, charge, confirmation, "invalid")
                    .is_err());
                let mut changed = context(&v, &policy);
                changed.actor_hash = receipt;
                let other = exec.propose_operation(&request(), &changed).unwrap();
                assert!(db.reconcile(&other, charge, confirmation, receipt).is_err());
                assert_eq!(db.available().unwrap(), budget - charge);
                db.reconcile(&proposal, charge, confirmation, receipt)
                    .unwrap();
                assert!(db
                    .reconcile(&proposal, charge, FailedConfirmed, receipt)
                    .is_err());
                let attempts = db.attempts(key).unwrap();
                assert_eq!(attempts[0].receipt_hash.as_deref(), Some(receipt));
                assert_eq!(
                    attempts[0].outcome.as_deref(),
                    Some(if case == "reconcile_success" {
                        "succeeded"
                    } else {
                        "failed_confirmed"
                    })
                );
            }
            let history = db.attempts(key).unwrap();
            assert_eq!(history.len(), 1);
            assert_eq!(json!(history[0].states), row["states"], "{case}");
            assert_eq!(history[0].proposal_hash, proposal.proposal_hash());
            assert_eq!(db.available().unwrap(), row["available"], "{case}");
            let entered = history[0].states.iter().any(|s| s == "dispatching");
            if entered {
                assert!(matches!(
                    exec.reserve_operation(request(), &ctx, &mut db, charge, |_| Ok(())),
                    Err(EngineError::DuplicateOperation)
                ));
            }
            assert_eq!(calls.load(Ordering::SeqCst), usize::from(entered));
        }
    }
}

#[test]
fn guard_failure_and_invalid_calls_never_reserve_or_dispatch() {
    let v = vectors();
    let policy = object(&v["policy"]);
    let mut ctx = context(&v, &policy);
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 10).unwrap();
    let exec = executor(&v, |_| panic!("unexpected entry"));
    let proposal = exec.propose_operation(&request(), &ctx).unwrap();
    let key = proposal.operation_id();
    let mut invalid = request();
    invalid.arguments.remove("units");
    assert!(matches!(
        exec.reserve_operation(invalid, &ctx, &mut db, 4, |_| panic!()),
        Err(EngineError::InvalidArguments { .. })
    ));
    assert!(exec
        .reserve_operation(request(), &ctx, &mut db, -1, |_| panic!())
        .is_err());
    ctx.mode = ExecutionMode::Pure;
    assert!(matches!(
        exec.reserve_operation(request(), &ctx, &mut db, 4, |d| {
            assert_eq!(d.error_code.as_deref(), Some("F801"));
            Ok(())
        }),
        Err(EngineError::ToolIoProhibited { .. })
    ));
    assert!(db.attempts(key).unwrap().is_empty());
    ctx.mode = ExecutionMode::Exec;
    assert!(matches!(
        exec.reserve_operation(request(), &ctx, &mut db, 4, |_| Err(
            EngineError::LedgerUnavailable
        )),
        Err(EngineError::GuardUndecidable { .. })
    ));
    ctx.policy = None;
    assert!(matches!(
        exec.reserve_operation(request(), &ctx, &mut db, 4, |_| Ok(())),
        Err(EngineError::PolicyDenied { .. })
    ));
    ctx.policy = Some(&policy);
    exec.reserve_operation(request(), &ctx, &mut db, 4, |_| Ok(()))
        .unwrap()
        .cancel()
        .unwrap();
    let history = db.attempts(key).unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0].denial.as_deref(), Some("F455"));
    assert_eq!(history[1].denial.as_deref(), Some("F454"));
    assert_eq!(history[2].states.last().unwrap(), "cancelled");
    assert_eq!(db.available().unwrap(), 10);
}

#[test]
fn separate_connections_share_claims_and_never_reset_a_budget() {
    let v = vectors();
    let policy = object(&v["policy"]);
    let mut ctx = context(&v, &policy);
    let scope = ctx.scope_hash;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("operations.db");
    let other = v["handles"]["other-scope"].as_str().unwrap();
    assert!(OperationLedger::open(&file, scope, 10).is_err());
    assert!(!file.exists());
    let mut one = OperationLedger::create(&file, scope, 10).unwrap();
    assert!(OperationLedger::create(&file, scope, 10).is_err());
    assert!(OperationLedger::open(&file, scope, 11).is_err());
    assert!(OperationLedger::open(&file, other, 10).is_err());
    let exec = executor(&v, |_| success());
    let ticket = exec
        .reserve_operation(request(), &ctx, &mut one, 7, |_| Ok(()))
        .unwrap();
    let mut two = OperationLedger::open(&file, scope, 10).unwrap();
    assert_eq!(two.available().unwrap(), 3);
    assert!(matches!(
        exec.reserve_operation(request(), &ctx, &mut two, 7, |_| Ok(())),
        Err(EngineError::DuplicateOperation)
    ));
    assert!(matches!(
        exec.reserve_operation(request(), &ctx, &mut two, 1, |_| Ok(())),
        Err(EngineError::OperationConflict)
    ));
    ctx.actor_hash = v["handles"]["other-actor"].as_str().unwrap();
    assert!(matches!(
        exec.reserve_operation(request(), &ctx, &mut two, 7, |_| Ok(())),
        Err(EngineError::OperationConflict)
    ));
    ctx.intent_hash = v["handles"]["other-intent"].as_str().unwrap();
    assert!(matches!(
        exec.reserve_operation(request(), &ctx, &mut two, i64::MAX, |_| Ok(())),
        Err(EngineError::InsufficientBudget)
    ));
    ctx.scope_hash = other;
    assert!(exec
        .reserve_operation(request(), &ctx, &mut two, 0, |_| panic!())
        .is_err());
    ticket.dispatch(|_, _| Some(Succeeded)).unwrap();
    assert_eq!(two.available().unwrap(), 3);
    assert_eq!(two.recover_quiescent().unwrap(), 0);
}

fn checkpoint(dir: &Path) -> ! {
    fs::write(dir.join("ready"), b"ready").unwrap();
    // No unwinding or destructor-based cleanup: the parent kills this process.
    thread::sleep(Duration::from_secs(45));
    panic!("parent did not terminate the worker");
}

fn worker(dir: &Path, point: &str) {
    let v = vectors();
    let policy = object(&v["policy"]);
    let ctx = context(&v, &policy);
    let mut db = OperationLedger::open(&dir.join("operations.db"), ctx.scope_hash, 10).unwrap();
    let path = dir.to_owned();
    let lost_ack = point == "after_entry";
    let exec = executor(&v, move |_| {
        let mut marker = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path.join("entries"))
            .unwrap();
        marker.write_all(b"x").unwrap();
        marker.sync_all().unwrap();
        if lost_ack {
            checkpoint(&path);
        }
        success()
    });
    let ticket = exec
        .reserve_operation(request(), &ctx, &mut db, 4, |_| {
            if point == "before_reserve" {
                checkpoint(dir);
            }
            Ok(())
        })
        .unwrap();
    if point == "after_reserve" {
        checkpoint(dir);
    }
    ticket.dispatch(|_, _| Some(Succeeded)).unwrap();
    assert_eq!(point, "after_commit");
    checkpoint(dir);
}

#[test]
fn process_restart_never_redelivers_an_uncertain_or_completed_operation() {
    const DIR: &str = "FCT_LEDGER_TEST_TEMP_DIR";
    const POINT: &str = "FCT_LEDGER_TEST_CRASH_POINT";
    if let (Some(dir), Ok(point)) = (std::env::var_os(DIR), std::env::var(POINT)) {
        return worker(Path::new(&dir), &point);
    }
    let v = vectors();
    let policy = object(&v["policy"]);
    let ctx = context(&v, &policy);
    for (point, before, after, balance, entries) in [
        ("before_reserve", None, None, 10, 0),
        ("after_reserve", Some("reserved"), Some("cancelled"), 10, 0),
        ("after_entry", Some("dispatching"), Some("unknown"), 6, 1),
        ("after_commit", Some("succeeded"), Some("succeeded"), 6, 1),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("operations.db");
        drop(OperationLedger::create(&file, ctx.scope_hash, 10).unwrap());
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process_restart_never_redelivers_an_uncertain_or_completed_operation",
            ])
            .env(DIR, dir.path())
            .env(POINT, point)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(25);
        while !dir.path().join("ready").exists() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("worker exited at {point}: {status}");
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("no checkpoint for {point}");
            }
            thread::sleep(Duration::from_millis(10));
        }
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        let exec = executor(&v, |_| panic!("recovery dispatched a tool"));
        let proposal = exec.propose_operation(&request(), &ctx).unwrap();
        let key = proposal.operation_id();
        let mut db = OperationLedger::open(&file, ctx.scope_hash, 10).unwrap();
        let latest = |db: &OperationLedger| {
            db.attempts(key)
                .unwrap()
                .last()
                .and_then(|a| a.states.last().cloned())
        };
        assert_eq!(latest(&db).as_deref(), before);
        db.recover_quiescent().unwrap();
        assert_eq!(db.recover_quiescent().unwrap(), 0);
        assert_eq!(latest(&db).as_deref(), after);
        assert_eq!(db.available().unwrap(), balance);
        let mut retry = request();
        retry.invocation_id = Some("different-provider-id".into());
        let attempt = exec.reserve_operation(retry, &ctx, &mut db, 4, |_| Ok(()));
        if entries == 1 {
            assert!(matches!(attempt, Err(EngineError::DuplicateOperation)));
        } else {
            attempt.unwrap().cancel().unwrap();
        }
        assert_eq!(
            fs::read(dir.path().join("entries"))
                .unwrap_or_default()
                .len(),
            entries
        );
        if point == "after_entry" {
            db.reconcile(&proposal, 4, Succeeded, ctx.actor_hash)
                .unwrap();
        }
        drop(db);
        let mut reopened = OperationLedger::open(&file, ctx.scope_hash, 10).unwrap();
        assert_eq!(reopened.recover_quiescent().unwrap(), 0);
        assert_eq!(reopened.available().unwrap(), balance);
        if point == "after_entry" {
            assert_eq!(latest(&reopened).as_deref(), Some("reconciled"));
            assert!(reopened
                .reconcile(&proposal, 4, FailedConfirmed, ctx.actor_hash)
                .is_err());
        }
    }
}
