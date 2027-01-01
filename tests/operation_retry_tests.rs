//! RFC 0011. Synthetic downstream and independent SQLite connections only.
#![cfg(not(target_family = "wasm"))]
#[path = "support/tracked.rs"]
mod tracked;
#[path = "support/typed.rs"]
mod typed;

use fct_ast::{Edition, ValueNode};
use fct_engine::{
    ConfirmedOutcome::{FailedConfirmed, Succeeded},
    Downstream, EngineError,
    Idempotency::{OperationKey, Unsupported},
    OperationLedger, RecoveryPlan, RetryPolicy, ToolExecutor, ToolInvocation,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Barrier, Mutex},
    thread,
};
use tracked::{context, invocation, object};

fn fixture() -> Value {
    let mut v: Value =
        serde_json::from_str(include_str!("fixtures/operation_identity.json")).unwrap();
    let data: Value = serde_json::from_str(include_str!("fixtures/operation_retry.json")).unwrap();
    v["document_hash"] = json!(format!(
        "sha256:{:x}",
        Sha256::digest(data["source"].as_str().unwrap())
    ));
    v["retry"] = data;
    v
}

fn request(id: &str) -> ToolInvocation {
    invocation(&json!({"units":4, "details":null}), id)
}

fn service(name: &str, keyed: bool, limit: u32) -> Downstream {
    Downstream {
        service: name.into(),
        idempotency: if keyed { OperationKey } else { Unsupported },
        retry: if limit == 1 {
            RetryPolicy::Never
        } else {
            RetryPolicy::AfterConfirmedFailure { max_calls: limit }
        },
    }
}

type Calls = Arc<Mutex<Vec<Option<String>>>>;

fn executor(v: &Value, config: Downstream, calls: &Calls) -> ToolExecutor {
    downstream_executor(v, config, calls, false)
}

fn downstream_executor(
    v: &Value,
    config: Downstream,
    calls: &Calls,
    bounded: bool,
) -> ToolExecutor {
    let mut exec = ToolExecutor::for_edition(Edition::Alpha5);
    exec.register_contract(
        typed::contract(v["retry"]["source"].as_str().unwrap()),
        String::new(),
    )
    .unwrap();
    let log = calls.clone();
    let handler = move |_: &ToolInvocation, key: Option<&str>| {
        log.lock().unwrap().push(key.map(str::to_owned));
        Ok(ValueNode::String("reserved".into()))
    };
    if bounded {
        exec.register_bounded_downstream(
            "Stock.reserve".into(),
            config,
            Default::default(),
            handler,
        )
    } else {
        exec.register_downstream("Stock.reserve".into(), config, handler)
    }
    .unwrap();
    exec
}

#[test]
fn rfc_0011_restarts_query_or_stop_and_retry_only_confirmed_failures() {
    let v = fixture();
    let policy = object(&v["policy"]);
    let ctx = context(&v, &policy);
    let data = &v["retry"];
    let budget = data["budget"].as_i64().unwrap();
    let cost = data["charge"].as_i64().unwrap();
    for case in data["cases"].as_array().unwrap() {
        let calls = Calls::default();
        let keyed = case["keyed"].as_bool().unwrap();
        let config = service("inventory", keyed, case["limit"].as_u64().unwrap() as u32);
        let exec = executor(&v, config, &calls);
        let proposal = exec.propose_operation(&request("a"), &ctx).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scope.db");
        let mut ledger = OperationLedger::create(&path, ctx.scope_hash, budget).unwrap();
        let ticket = exec
            .reserve_operation(request("a"), &ctx, &mut ledger, cost, |_| Ok(()))
            .unwrap();
        let first = ticket.attempt_id();
        let outcome = case["outcome"].as_str().unwrap();
        let result = ticket.dispatch(|_, _| match outcome {
            "succeeded" => Some(Succeeded),
            "failed_confirmed" => Some(FailedConfirmed),
            _ => None,
        });
        match outcome {
            "succeeded" => assert!(result.is_ok()),
            "failed_confirmed" => {
                assert!(matches!(result, Err(EngineError::OperationFailedConfirmed)))
            }
            _ => assert!(matches!(result, Err(EngineError::LedgerOutcomeUnknown))),
        }
        drop(ledger);
        let mut db = OperationLedger::open(&path, ctx.scope_hash, budget).unwrap();
        assert_eq!(db.recover_quiescent().unwrap(), 0);
        let reproposed = exec
            .propose_operation(&request("new-provider-id"), &ctx)
            .unwrap();
        assert_eq!(proposal.operation_id(), reproposed.operation_id());
        assert!(matches!(
            exec.reserve_operation(request("new-provider-id"), &ctx, &mut db, cost, |_| Ok(())),
            Err(EngineError::DuplicateOperation)
        ));
        if outcome == "reconciled_failure" {
            db.reconcile_attempt(&proposal, cost, first, FailedConfirmed, ctx.actor_hash)
                .unwrap();
        }
        let action = case["action"].as_str().unwrap();
        if action == "retry" {
            let mut recorded = false;
            exec.retry_operation(request("b"), &ctx, &mut db, cost, first, |_| {
                recorded = true;
                Ok(())
            })
            .unwrap()
            .dispatch(|_, _| Some(Succeeded))
            .unwrap();
            assert!(recorded);
        } else {
            assert!(matches!(
                exec.retry_operation(request("b"), &ctx, &mut db, cost, first, |_| Ok(())),
                Err(EngineError::RetryRejected)
            ));
        }
        let plan = db
            .recovery_plan(&proposal, cost, first, "inventory")
            .unwrap();
        if action == "query" {
            let RecoveryPlan::QueryByKey(key) = plan else {
                panic!()
            };
            assert_eq!(
                db.recovery_plan(&proposal, cost, first, "other").unwrap(),
                RecoveryPlan::ManualStop
            );
            assert_eq!(calls.lock().unwrap()[0].as_deref(), Some(key));
            db.reconcile_attempt(&proposal, cost, first, Succeeded, ctx.actor_hash)
                .unwrap();
        } else {
            assert_eq!(plan, RecoveryPlan::ManualStop);
        }
        let count = case["calls"].as_u64().unwrap() as usize;
        assert_eq!(
            *calls.lock().unwrap(),
            vec![keyed.then(|| proposal.operation_id().to_owned()); count]
        );
        let history = db.attempts(proposal.operation_id()).unwrap();
        assert_eq!(history.len(), count);
        if action == "manual" {
            assert_eq!(history[0].states.last().unwrap(), "unknown");
        }
        assert_eq!(db.available().unwrap(), case["available"].as_i64().unwrap());
    }
}

#[test]
fn retry_rejects_binding_changes_stale_evidence_and_limit_escalation() {
    let v = fixture();
    let policy = object(&v["policy"]);
    let ctx = context(&v, &policy);
    let calls = Calls::default();
    let exec = executor(&v, service("one", true, 2), &calls);
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 4).unwrap();
    let proposal = exec.propose_operation(&request("a"), &ctx).unwrap();
    let ticket = exec
        .reserve_operation(request("a"), &ctx, &mut db, 4, |_| Ok(()))
        .unwrap();
    let first = ticket.attempt_id();
    assert!(ticket.dispatch(|_, _| None).is_err());
    db.reconcile_attempt(&proposal, 4, first, FailedConfirmed, ctx.actor_hash)
        .unwrap();
    for config in [
        service("two", true, 2),
        service("one", false, 2),
        service("one", true, 3),
    ] {
        let changed = executor(&v, config, &calls);
        assert!(matches!(
            changed.retry_operation(request("b"), &ctx, &mut db, 4, first, |_| Ok(())),
            Err(EngineError::OperationConflict)
        ));
    }
    assert!(matches!(
        exec.retry_operation(request("b"), &ctx, &mut db, 3, first, |_| Ok(())),
        Err(EngineError::OperationConflict)
    ));
    let changed = invocation(&json!({"units":5,"details":null}), "b");
    assert!(matches!(
        exec.retry_operation(changed, &ctx, &mut db, 4, first, |_| Ok(())),
        Err(EngineError::OperationConflict)
    ));
    assert!(matches!(
        exec.retry_operation(request("b"), &ctx, &mut db, 4, first, |_| Err(
            EngineError::LedgerUnavailable
        )),
        Err(EngineError::GuardUndecidable { .. })
    ));
    assert_eq!(db.available().unwrap(), 4);
    exec.retry_operation(request("b"), &ctx, &mut db, 4, first, |_| Ok(()))
        .unwrap()
        .cancel()
        .unwrap();
    assert!(matches!(
        exec.reserve_operation(request("fresh"), &ctx, &mut db, 4, |_| Ok(())),
        Err(EngineError::DuplicateOperation)
    ));
    let next = exec
        .retry_operation(request("c"), &ctx, &mut db, 4, first, |_| Ok(()))
        .unwrap();
    let second = next.attempt_id();
    assert!(next.dispatch(|_, _| None).is_err());
    assert!(db
        .reconcile(&proposal, 4, FailedConfirmed, ctx.intent_hash)
        .is_err());
    assert!(db
        .reconcile_attempt(&proposal, 4, first, FailedConfirmed, ctx.intent_hash)
        .is_err());
    assert!(db
        .reconcile_attempt(&proposal, 4, second, FailedConfirmed, ctx.actor_hash)
        .is_err());
    assert_eq!(db.available().unwrap(), 0);
    db.reconcile_attempt(&proposal, 4, second, FailedConfirmed, ctx.intent_hash)
        .unwrap();
    for attempt in [first, second] {
        assert!(matches!(
            exec.retry_operation(request("d"), &ctx, &mut db, 4, attempt, |_| Ok(())),
            Err(EngineError::RetryRejected)
        ));
    }
    assert_eq!(db.available().unwrap(), 4);
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[test]
fn workers_serialize_duplicates_and_distinct_budget_claims() {
    let v = fixture();
    let policy = object(&v["policy"]);
    let ctx = context(&v, &policy);
    for n in v["retry"]["workers"].as_array().unwrap() {
        let n = n.as_u64().unwrap() as usize;
        for distinct in [false, true] {
            let budget = 4 * (n as i64 / 2) + 1;
            let calls = Calls::default();
            let exec = executor(&v, service("inventory", true, 2), &calls);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("ledger");
            let mut ledger = OperationLedger::create(&path, ctx.scope_hash, budget).unwrap();
            let workers = (0..n)
                .map(|_| {
                    let mut db = OperationLedger::open(&path, ctx.scope_hash, budget).unwrap();
                    // Allow 100 concurrent writers to queue behind durable commits on CI disks.
                    db.set_busy_timeout(std::time::Duration::from_secs(60))
                        .unwrap();
                    db
                })
                .collect::<Vec<_>>();
            let gate = Barrier::new(n);
            let results = thread::scope(|s| {
                let mut joins = vec![];
                for (i, mut db) in workers.into_iter().enumerate() {
                    let (gate, exec, v, policy) = (&gate, &exec, &v, &policy);
                    joins.push(s.spawn(move || {
                        let mut ctx = context(v, policy);
                        let intent = format!("sha256:{:064x}", i + 1);
                        if distinct {
                            ctx.intent_hash = &intent;
                        }
                        gate.wait();
                        let attempt = exec.reserve_operation(
                            request(&i.to_string()),
                            &ctx,
                            &mut db,
                            4,
                            |_| Ok(()),
                        )?;
                        attempt.dispatch(|_, _| Some(Succeeded)).map(|_| ())
                    }));
                }
                joins
                    .into_iter()
                    .map(|j| j.join().unwrap())
                    .collect::<Vec<_>>()
            });
            let expected = if distinct { n / 2 } else { 1 };
            assert_eq!(
                results.iter().filter(|r| r.is_ok()).count(),
                expected,
                "{results:?}"
            );
            for error in results.into_iter().filter_map(Result::err) {
                if distinct {
                    assert!(matches!(error, EngineError::InsufficientBudget));
                } else {
                    assert!(matches!(error, EngineError::DuplicateOperation));
                }
            }
            assert_eq!(ledger.recover_quiescent().unwrap(), 0);
            assert_eq!(ledger.available().unwrap(), budget - 4 * expected as i64);
            let keys = calls.lock().unwrap();
            assert_eq!(keys.len(), expected);
            assert_eq!(
                keys.iter().collect::<std::collections::HashSet<_>>().len(),
                expected
            );
        }
    }
}

#[test]
fn racing_retries_consume_a_failed_predecessor_only_once_even_if_successor_fails() {
    let v = fixture();
    let policy = object(&v["policy"]);
    let ctx = context(&v, &policy);
    let calls = Calls::default();
    let exec = executor(&v, service("inventory", true, 5), &calls);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger");
    let mut db = OperationLedger::create(&path, ctx.scope_hash, 10).unwrap();
    let first = exec
        .reserve_operation(request("initial"), &ctx, &mut db, 4, |_| Ok(()))
        .unwrap();
    let id = first.attempt_id();
    assert!(matches!(
        first.dispatch(|_, _| Some(FailedConfirmed)),
        Err(EngineError::OperationFailedConfirmed)
    ));
    let gate = Barrier::new(10);
    thread::scope(|s| {
        for _ in 0..10 {
            let mut db = OperationLedger::open(&path, ctx.scope_hash, 10).unwrap();
            let (gate, exec, ctx) = (&gate, &exec, &ctx);
            s.spawn(move || {
                gate.wait();
                match exec.retry_operation(request("retry"), ctx, &mut db, 4, id, |_| Ok(())) {
                    Ok(ticket) => assert!(matches!(
                        ticket.dispatch(|_, _| Some(FailedConfirmed)),
                        Err(EngineError::OperationFailedConfirmed)
                    )),
                    Err(e) => assert!(matches!(e, EngineError::RetryRejected)),
                }
            });
        }
    });
    assert_eq!(db.available().unwrap(), 10);
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[test]
fn read_rejects_incomplete_host_commitments_before_allow_or_entry() {
    let v = fixture();
    let policy =
        object(&json!({"allow":[{"op":"tool_call","name":"Stock.reserve","effect":"read"}]}));
    let source = v["retry"]["source"]
        .as_str()
        .unwrap()
        .replace("write", "read");
    let mut read = ToolExecutor::for_edition(Edition::Alpha5);
    read.register_contract(typed::contract(&source), String::new())
        .unwrap();
    let calls = Calls::default();
    let log = calls.clone();
    read.register_handler("Stock.reserve".into(), move |_| {
        log.lock().unwrap().push(None);
        Ok(ValueNode::String("available".into()))
    })
    .unwrap();
    let mut recorded = 0;
    for field in ["scope", "actor", "document", "intent", "host"] {
        let mut ctx = context(&v, &policy);
        match field {
            "scope" => ctx.scope_hash = "",
            "actor" => ctx.actor_hash = "unverified",
            "document" => ctx.document_hash = "sha256:bad",
            "intent" => ctx.intent_hash = "",
            _ => ctx.host_profile_id = " ",
        }
        let result = read.execute_read(request("check"), &ctx, |_| {
            recorded += 1;
            Ok(())
        });
        assert!(
            matches!(result, Err(EngineError::InvalidOperationContext)),
            "{field}: {result:?}"
        );
    }
    assert_eq!(recorded, 0);
    assert!(calls.lock().unwrap().is_empty());
    read.execute_read(request("check"), &context(&v, &policy), |_| Ok(()))
        .unwrap();
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[test]
fn durable_calls_cannot_claim_or_enter_through_nonledger_routes() {
    let v = fixture();
    let policy = object(&v["policy"]);
    let ctx = context(&v, &policy);
    for (keyed, bounded) in [(true, false), (false, false), (true, true), (false, true)] {
        let calls = Calls::default();
        let exec = downstream_executor(&v, service("inventory", keyed, 1), &calls, bounded);
        assert!(matches!(
            exec.execute(request("a")),
            Err(EngineError::GuardUndecidable { .. })
        ));
        assert!(matches!(
            exec.execute_batch(vec![request("a")]).as_slice(),
            [Err(EngineError::GuardUndecidable { .. })]
        ));
        assert!(matches!(
            exec.execute_read(request("a"), &ctx, |_| unreachable!()),
            Err(EngineError::InvalidOperationContext)
        ));
        let proposal = exec.propose_operation(&request("a"), &ctx).unwrap();
        let mut claims = fct_engine::OperationClaims::new(1);
        let mut recorded = 0;
        for result in [
            exec.execute_with_guard(
                request("a"),
                Some(&policy),
                None,
                "exec",
                ctx.host_profile_id,
                Some("write"),
            ),
            exec.execute_recorded(
                request("a"),
                Some(&policy),
                None,
                "exec",
                ctx.host_profile_id,
                Some("write"),
                |_| {
                    recorded += 1;
                    Ok(())
                },
            ),
            exec.execute_operation(request("a"), &ctx, &mut claims, |_| {
                recorded += 1;
                Ok(())
            }),
        ] {
            assert!(matches!(result, Err(EngineError::InvalidOperationContext)));
        }
        assert!(claims.proposal_hash(proposal.operation_id()).is_none());
        assert_eq!(recorded, 0);
        assert!(calls.lock().unwrap().is_empty());
        let dir = tempfile::tempdir().unwrap();
        let mut ledger =
            OperationLedger::create(&dir.path().join("scope.db"), ctx.scope_hash, 10).unwrap();
        exec.reserve_operation(request("a"), &ctx, &mut ledger, 4, |_| Ok(()))
            .unwrap()
            .dispatch(|_, _| Some(Succeeded))
            .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![keyed.then(|| proposal.operation_id().to_owned())]
        );
    }
}

#[test]
fn read_only_host_capability_preserves_external_state_across_allowed_calls() {
    use std::io::{Read, Seek, Write};
    let mut v = fixture();
    let source = v["retry"]["source"]
        .as_str()
        .unwrap()
        .replace("write", "read")
        .replace("alpha.5", "alpha.12")
        .replace(
            "allow: [",
            r#"allow: [{op: "tool_expose", name: "Stock.reserve"}, "#,
        );
    v["document_hash"] = json!(format!(
        "sha256:{}",
        fct_parser::compute_document_hash(&source)
    ));
    let mut exec = ToolExecutor::for_edition(Edition::Preview);
    exec.register_contract(typed::contract(&source), String::new())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stock");
    std::fs::write(&path, "available").unwrap();
    // The host passes a read-only handle, not a writable path or a mutable service.
    let file = std::fs::File::open(&path).unwrap();
    assert!((&file).write_all(b"reserved").is_err());
    exec.register_handler("Stock.reserve".into(), move |_| {
        let mut reader = &file;
        reader.rewind().unwrap();
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        Ok(ValueNode::String(text))
    })
    .unwrap();
    let policy = object(
        &json!({"allow":[{"op":"tool_expose","name":"Stock.reserve"},
        {"op":"tool_call","name":"Stock.reserve","effect":"read"}]}),
    );
    let ctx = context(&v, &policy);
    for id in ["first", "second"] {
        let out = exec
            .execute_read(request(id), &ctx, |event| {
                assert_eq!(event.decision, "allowed");
                assert_eq!(event.effect_class.as_deref(), Some("read"));
                Ok(())
            })
            .unwrap();
        assert_eq!(out.result, ValueNode::String("available".into()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "available");
    }
}

#[test]
fn read_route_rejects_every_non_read_effect_even_with_an_explicit_grant() {
    let v = fixture();
    for effect in [
        "write",
        "payment",
        "filesystem",
        "network",
        "external",
        "x.store.put",
    ] {
        let mut exec = ToolExecutor::for_edition(Edition::Alpha5);
        let source = v["retry"]["source"]
            .as_str()
            .unwrap()
            .replace("write", effect);
        exec.register_contract(typed::contract(&source), String::new())
            .unwrap();
        exec.register_handler("Stock.reserve".into(), |_| {
            panic!("non-read handler entered")
        })
        .unwrap();
        let policy =
            object(&json!({"allow":[{"op":"tool_call","name":"Stock.reserve","effect":effect}]}));
        let ctx = context(&v, &policy);
        assert!(
            matches!(
                exec.execute_read(request("a"), &ctx, |_| panic!("wrong route")),
                Err(EngineError::InvalidOperationContext)
            ),
            "{effect}"
        );
    }
}

#[test]
fn read_path_checks_effect_and_guard_and_durable_handlers_need_a_reservation() {
    let v = fixture();
    let mut policy = object(&v["policy"]);
    let calls = Calls::default();
    let exec = executor(&v, service("inventory", true, 2), &calls);
    let ctx = context(&v, &policy);
    assert!(matches!(
        exec.execute_read(request("a"), &ctx, |_| Ok(())),
        Err(EngineError::InvalidOperationContext)
    ));
    assert!(matches!(
        exec.execute_recorded(
            request("a"),
            Some(&policy),
            None,
            "exec",
            ctx.host_profile_id,
            Some("write"),
            |_| Ok(())
        ),
        Err(EngineError::InvalidOperationContext)
    ));
    assert!(calls.lock().unwrap().is_empty());
    let mut read = ToolExecutor::for_edition(Edition::Alpha5);
    let source = v["retry"]["source"]
        .as_str()
        .unwrap()
        .replace("write", "read");
    read.register_contract(typed::contract(&source), String::new())
        .unwrap();
    read.register_handler("Stock.reserve".into(), |_| {
        Ok(ValueNode::String("available".into()))
    })
    .unwrap();
    policy = object(&json!({"allow":[{"op":"tool_call","name":"Stock.reserve","effect":"read"}]}));
    let mut ctx = context(&v, &policy);
    let mut recorded = 0;
    for _ in 0..2 {
        read.execute_read(request("check"), &ctx, |_| {
            recorded += 1;
            Ok(())
        })
        .unwrap();
    }
    assert_eq!(recorded, 2);
    ctx.policy = None;
    assert!(matches!(
        read.execute_read(request("check"), &ctx, |_| Ok(())),
        Err(EngineError::PolicyDenied { .. })
    ));
}
