//! Exercise SQLite's real page ceiling with synthetic data, not the host disk capacity.
#![cfg(not(target_family = "wasm"))]
#[path = "support/tracked.rs"]
mod tracked;
#[path = "support/typed.rs"]
mod typed;

use fct_ast::{Edition, ValueNode};
use fct_engine::{AttemptRecording, ConfirmedOutcome, EngineError, OperationLedger, ToolExecutor};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tracked::{context, invocation, object};

const CAP: u64 = 128 * 1024;

fn fixture() -> Value {
    let mut v: Value = serde_json::from_str(include_str!("fixtures/attempt_replay.json")).unwrap();
    v["source"] = json!(v["source"].as_str().unwrap().replace("alpha.6", "alpha.7"));
    v["document_hash"] = json!(format!(
        "sha256:{:x}",
        Sha256::digest(v["source"].as_str().unwrap())
    ));
    v
}

#[test]
fn full_store_blocks_free_calls_and_never_evicts_a_prior_claim() {
    let v = fixture();
    let policy = object(&v["policy"]);
    let mut ctx = context(&v, &policy);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger");
    let mut db = OperationLedger::create_bounded(&path, ctx.scope_hash, 10, CAP).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let mut exec = ToolExecutor::for_edition(Edition::Preview);
    exec.register_contract(
        typed::contract(v["source"].as_str().unwrap()),
        String::new(),
    )
    .unwrap();
    exec.register_handler("Stock.reserve".into(), move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(ValueNode::String("reserved".into()))
    })
    .unwrap();
    let request = || invocation(&v["args"], "first");
    exec.reserve_operation(request(), &ctx, &mut db, 4, |_| Ok(()))
        .unwrap()
        .dispatch(|_, _| Some(ConfirmedOutcome::Succeeded))
        .unwrap();
    drop(db);
    let mut db = OperationLedger::open(&path, ctx.scope_hash, 10).unwrap();
    let first = ctx.intent_hash;
    ctx.intent_hash = v["handles"]["other-intent"].as_str().unwrap();
    let large = "x".repeat(CAP as usize);
    let recording = AttemptRecording {
        run_id: &large,
        turn: 1,
        provider_id: "offline",
        provider_version: "1",
        canonical_request: &v["canonical"],
        provider_request: &v["request"],
        provider_response: &v["response"],
        verified_snapshot: &v["snapshot"],
    };
    assert!(matches!(
        exec.reserve_recorded(request(), &ctx, &mut db, 0, None, &recording, |_| Ok(())),
        Err(EngineError::LedgerFull)
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(path.metadata().unwrap().len() <= CAP);
    assert_eq!(db.storage_limit_bytes(), CAP);
    assert_eq!(db.available().unwrap(), 6);
    assert_eq!(db.recover_quiescent().unwrap(), 0);
    let proposal = exec.propose_operation(&request(), &ctx).unwrap();
    assert!(db.attempts(proposal.operation_id()).unwrap().is_empty());
    assert!(db.attempt_evidence(&large, 1, "first").is_err());
    let mut db = db.raise_limit_quiescent(4 * CAP).unwrap();
    exec.reserve_recorded(request(), &ctx, &mut db, 0, None, &recording, |_| Ok(()))
        .unwrap()
        .cancel()
        .unwrap();
    let receipt = db.attempt_evidence(&large, 1, "first").unwrap();
    assert_eq!(receipt["metadata"]["facet_version"], "2.2.0-alpha.7");
    drop(db);
    let mut db = OperationLedger::open(&path, ctx.scope_hash, 10).unwrap();
    assert_eq!(db.storage_limit_bytes(), 4 * CAP);
    ctx.intent_hash = first;
    assert!(matches!(
        exec.reserve_operation(request(), &ctx, &mut db, 4, |_| Ok(())),
        Err(EngineError::DuplicateOperation)
    ));
    assert_eq!(db.available().unwrap(), 6);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn invalid_limits_and_stale_maintenance_handles_cannot_replace_capacity() {
    let v = fixture();
    let scope = v["handles"]["scope"].as_str().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("limits");
    for limit in [0, CAP - 1, u64::MAX] {
        assert!(OperationLedger::create_bounded(&path, scope, 0, limit).is_err());
        assert!(!path.exists());
    }
    let first = OperationLedger::create_bounded(&path, scope, 0, CAP).unwrap();
    let stale = OperationLedger::open(&path, scope, 0).unwrap();
    let raised = first.raise_limit_quiescent(2 * CAP).unwrap();
    assert!(stale.raise_limit_quiescent(3 * CAP).is_err());
    assert!(raised.raise_limit_quiescent(CAP).is_err());
    assert_eq!(
        OperationLedger::open(&path, scope, 0)
            .unwrap()
            .storage_limit_bytes(),
        2 * CAP
    );
}
