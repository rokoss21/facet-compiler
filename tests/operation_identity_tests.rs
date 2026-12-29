//! §13.7: tracked calls use only the host's scoped intent, never a provider ID.
#[path = "support/typed.rs"]
mod typed;

use fct_ast::{Edition, OrderedMap, ValueNode};
use fct_engine::{
    operation_id, EngineError, EngineResult, ExecutionMode, OperationClaims, OperationContext,
    ToolExecutor, ToolInvocation,
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use typed::{contract, node};

fn vectors() -> Value {
    serde_json::from_str(include_str!("fixtures/operation_identity.json")).unwrap()
}

fn object(value: &Value) -> OrderedMap<String, ValueNode> {
    let ValueNode::Map(map) = node(value) else {
        panic!()
    };
    map
}

fn context<'a>(v: &'a Value, policy: &'a OrderedMap<String, ValueNode>) -> OperationContext<'a> {
    let h = &v["handles"];
    OperationContext {
        scope_hash: h["scope"].as_str().unwrap(),
        document_hash: v["document_hash"].as_str().unwrap(),
        intent_hash: h["intent"].as_str().unwrap(),
        actor_hash: h["actor"].as_str().unwrap(),
        host_profile_id: v["host_profile_id"].as_str().unwrap(),
        mode: ExecutionMode::Exec,
        policy: Some(policy),
        computed_vars: None,
    }
}

fn executor(source: &str, calls: &Arc<AtomicUsize>, fail: bool) -> ToolExecutor {
    let c = contract(source);
    let mut executor = ToolExecutor::for_edition(Edition::from_version(c.facet_version()).unwrap());
    executor.register_contract(c, String::new()).unwrap();
    let counter = calls.clone();
    executor
        .register_handler("Stock.reserve".into(), move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            if fail {
                return Err(EngineError::ExecutionError {
                    message: "lost ACK".into(),
                });
            }
            Ok(ValueNode::String("reserved".into()))
        })
        .unwrap();
    executor
}

fn invocation(args: &Value, id: &str) -> ToolInvocation {
    ToolInvocation {
        tool_name: "Stock.reserve".into(),
        arguments: object(args).into_iter().collect(),
        invocation_id: Some(id.into()),
    }
}

fn call(
    executor: &ToolExecutor,
    ctx: &OperationContext<'_>,
    store: &mut OperationClaims,
    args: &Value,
) -> EngineResult<()> {
    executor
        .execute_operation(invocation(args, "same-provider-id"), ctx, store, |_| Ok(()))
        .map(|_| ())
}

#[test]
fn recorded_attempts_match_rfc_0009_and_enter_exactly_three_handlers() {
    let v = vectors();
    let calls = Arc::new(AtomicUsize::new(0));
    let exec = executor(v["source"].as_str().unwrap(), &calls, false);
    let c = exec.contract("Stock.reserve").unwrap();
    assert_eq!(c.schema_hash().unwrap(), v["schema_hash"]);
    assert_eq!(serde_json::to_value(c).unwrap(), v["descriptor"]);
    let pol = object(&v["policy"]);
    let mut store = OperationClaims::new(3);
    let mut decisions = Vec::new();
    for row in v["attempts"].as_array().unwrap() {
        let mut ctx = context(&v, &pol);
        for (key, field) in [
            ("scope", &mut ctx.scope_hash),
            ("intent", &mut ctx.intent_hash),
            ("actor", &mut ctx.actor_hash),
        ] {
            if let Some(handle) = row[key].as_str() {
                *field = v["handles"][handle].as_str().unwrap();
            }
        }
        let id = operation_id(ctx.scope_hash, ctx.document_hash, ctx.intent_hash).unwrap();
        assert_eq!(id, row["operation_id"]);
        let args = row.get("args").unwrap_or(&v["attempts"][0]["args"]);
        let inv = invocation(args, row["id"].as_str().unwrap());
        let before = calls.load(Ordering::SeqCst);
        let proposal = exec.propose_operation(&inv, &ctx).unwrap();
        assert_eq!(proposal.operation_id(), id);
        assert_eq!(proposal.proposal_hash(), row["proposal_hash"]);
        assert_eq!(calls.load(Ordering::SeqCst), before);
        let result = exec.execute_operation(inv, &ctx, &mut store, |d| {
            assert_eq!(d.decision, "allowed");
            assert_eq!(calls.load(Ordering::SeqCst), before);
            decisions.push(d.clone());
            Ok(())
        });
        match row["outcome"].as_str().unwrap() {
            "first" => {
                let (reply, _) = result.unwrap();
                assert_eq!(reply.invocation_id.unwrap(), row["id"]);
                assert_eq!(calls.load(Ordering::SeqCst), before + 1);
            }
            "duplicate" => assert!(matches!(result, Err(EngineError::DuplicateOperation))),
            "conflict" => {
                assert!(matches!(result, Err(EngineError::OperationConflict)));
                assert_ne!(store.proposal_hash(&id).unwrap(), row["proposal_hash"]);
                assert_eq!(calls.load(Ordering::SeqCst), before);
                continue;
            }
            _ => unreachable!(),
        }
        assert_eq!(store.proposal_hash(&id).unwrap(), row["proposal_hash"]);
    }
    assert_eq!(decisions.len(), 7);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn intent_and_tenant_separate_identical_calls_but_changed_bindings_conflict() {
    let v = vectors();
    let pol = object(&v["policy"]);
    let mut ctx = context(&v, &pol);
    let calls = Arc::new(AtomicUsize::new(0));
    let source = v["source"].as_str().unwrap();
    let exec = executor(source, &calls, false);
    let mut store = OperationClaims::new(4);
    let args = &v["attempts"][0]["args"];
    call(&exec, &ctx, &mut store, args).unwrap();
    let changed = executor(&source.replace("min=1", "min=2"), &calls, false);
    assert!(matches!(
        call(&changed, &ctx, &mut store, args),
        Err(EngineError::OperationConflict)
    ));
    let changed = executor(&source.replace("write", "external"), &calls, false);
    assert!(matches!(
        call(&changed, &ctx, &mut store, args),
        Err(EngineError::PolicyDenied { .. })
    ));
    let changed_policy = object(&json!({"allow":[{"op":"tool_call","name":"Stock.reserve"}]}));
    ctx.policy = Some(&changed_policy);
    assert!(matches!(
        call(&exec, &ctx, &mut store, args),
        Err(EngineError::OperationConflict)
    ));
    ctx.policy = Some(&pol);
    ctx.host_profile_id = "another-host";
    assert!(matches!(
        call(&exec, &ctx, &mut store, args),
        Err(EngineError::OperationConflict)
    ));
    let h = &v["handles"];
    for field in ["tenant", "intent", "document"] {
        let mut ctx = context(&v, &pol);
        match field {
            "tenant" => ctx.scope_hash = h["other-scope"].as_str().unwrap(),
            "intent" => ctx.intent_hash = h["other-intent"].as_str().unwrap(),
            _ => ctx.document_hash = v["schema_hash"].as_str().unwrap(),
        }
        call(&exec, &ctx, &mut store, args).unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

#[test]
fn numeric_kinds_signed_zero_and_nested_paths_survive_jcs() {
    let v = vectors();
    let pol = object(&v["policy"]);
    let ctx = context(&v, &pol);
    let calls = Arc::new(AtomicUsize::new(0));
    let exec = executor(v["source"].as_str().unwrap(), &calls, false);
    for (a, b) in [
        (json!(1), json!(1.0)),
        (json!(-0.0), json!(0.0)),
        (
            json!({"a/b": 1.0, "a":{"b": 1}}),
            json!({"a/b": 1, "a":{"b":1.0}}),
        ),
        (json!([1, 1.0]), json!([1.0, 1])),
        (json!(["a", "b"]), json!(["b", "a"])),
    ] {
        let mut store = OperationClaims::new(1);
        let first = json!({"units":1, "details":a});
        call(&exec, &ctx, &mut store, &first).unwrap();
        let next = json!({"units":1,"details":b});
        assert!(matches!(
            call(&exec, &ctx, &mut store, &next),
            Err(EngineError::OperationConflict)
        ));
        assert!(matches!(
            call(&exec, &ctx, &mut store, &first),
            Err(EngineError::DuplicateOperation)
        ));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 5);
}

#[test]
fn invalid_context_arguments_or_guard_never_consume_a_claim() {
    let v = vectors();
    let pol = object(&v["policy"]);
    let calls = Arc::new(AtomicUsize::new(0));
    let source = v["source"].as_str().unwrap();
    let exec = executor(source, &calls, false);
    let mut store = OperationClaims::new(1);
    let args = &v["attempts"][0]["args"];
    for bad in [
        "",
        "sha256:bad",
        "not-a-secret",
        &format!("sha256:{}", "A".repeat(64)),
    ] {
        for index in 0..4 {
            let mut ctx = context(&v, &pol);
            match index {
                0 => ctx.scope_hash = bad,
                1 => ctx.intent_hash = bad,
                2 => ctx.document_hash = bad,
                _ => ctx.actor_hash = bad,
            }
            let e = call(&exec, &ctx, &mut store, args).unwrap_err();
            assert!(matches!(e, EngineError::InvalidOperationContext));
            assert!(!e.to_string().contains("not-a-secret"));
        }
    }
    let mut ctx = context(&v, &pol);
    ctx.host_profile_id = "  ";
    assert!(matches!(
        call(&exec, &ctx, &mut store, args),
        Err(EngineError::InvalidOperationContext)
    ));
    let mut ctx = context(&v, &pol);
    let mut invalid = args.clone();
    invalid["units"] = json!(0);
    assert!(matches!(
        call(&exec, &ctx, &mut store, &invalid),
        Err(EngineError::InvalidArguments { .. })
    ));
    let archive = executor(&source.replace("alpha.3", "alpha.2"), &calls, false);
    assert!(matches!(
        call(&archive, &ctx, &mut store, args),
        Err(EngineError::InvalidOperationContext)
    ));
    ctx.mode = ExecutionMode::Pure;
    assert!(matches!(
        call(&exec, &ctx, &mut store, args),
        Err(EngineError::ToolIoProhibited { .. })
    ));
    ctx.mode = ExecutionMode::Exec;
    ctx.policy = None;
    assert!(matches!(
        call(&exec, &ctx, &mut store, args),
        Err(EngineError::PolicyDenied { .. })
    ));
    ctx.policy = Some(&pol);
    let err = exec.execute_operation(invocation(args, "call"), &ctx, &mut store, |_| {
        Err(EngineError::InvalidOperationContext)
    });
    assert!(matches!(err, Err(EngineError::GuardUndecidable { .. })));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    call(&exec, &ctx, &mut store, args).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn unconfirmed_handler_entry_remains_claimed_even_at_capacity() {
    let v = vectors();
    let pol = object(&v["policy"]);
    let ctx = context(&v, &pol);
    let calls = Arc::new(AtomicUsize::new(0));
    let source = v["source"].as_str().unwrap();
    let args = &v["attempts"][0]["args"];
    for (source, fail) in [
        (source.to_owned(), true),
        (source.replace("-> string", "-> int"), false),
    ] {
        let exec = executor(&source, &calls, fail);
        let mut store = OperationClaims::new(1);
        let first = call(&exec, &ctx, &mut store, args);
        if fail {
            assert!(matches!(first, Err(EngineError::HandlerFailed { .. })));
        } else {
            assert!(matches!(first, Err(EngineError::InvalidResult { .. })));
        }
        let mut other = context(&v, &pol);
        other.intent_hash = v["handles"]["other-intent"].as_str().unwrap();
        assert!(matches!(
            call(&exec, &other, &mut store, args),
            Err(EngineError::OperationStoreFull)
        ));
        assert!(matches!(
            call(&exec, &ctx, &mut store, args),
            Err(EngineError::DuplicateOperation)
        ));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
