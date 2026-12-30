//! RFC 0015. Only fixed host facts, synthetic handler and local SQLite.
#![cfg(not(target_family = "wasm"))]
#[path = "support/typed.rs"]
mod typed;

use fct_ast::{OrderedMap, ValueNode};
use fct_engine::{
    execute_guarded_turn, ActionLimit, ActionLimits, ApprovalDecision, ApprovalPolicy,
    ConfirmedOutcome::Succeeded, EngineError, EngineResult, ExecutionMode, GuardBinding,
    GuardedAttempt, GuardedTool, HumanApproval, OperationContext, OperationLedger, ToolInvocation,
};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        mpsc::{channel, Receiver, Sender},
        Arc,
    },
    thread,
    time::Duration,
};

fn fixture() -> Value {
    let mut v = fct_adapter::decode_json(include_bytes!("fixtures/guard_context.json")).unwrap();
    let overlay =
        fct_adapter::decode_json(include_bytes!("fixtures/guarded_dispatch.json")).unwrap();
    v.as_object_mut()
        .unwrap()
        .extend(overlay.as_object().unwrap().clone());
    v
}

fn fields(v: &Value) -> OrderedMap<String, ValueNode> {
    let ValueNode::Map(m) = typed::node(v) else {
        panic!()
    };
    m
}

fn context<'a>(v: &'a Value, policy: &'a OrderedMap<String, ValueNode>) -> OperationContext<'a> {
    OperationContext {
        scope_hash: v["handles"]["scope"].as_str().unwrap(),
        intent_hash: v["handles"]["intent"].as_str().unwrap(),
        actor_hash: v["handles"]["actor"].as_str().unwrap(),
        document_hash: v["expected"]["document_hash"].as_str().unwrap(),
        host_profile_id: v["host_profile_id"].as_str().unwrap(),
        policy: Some(policy),
        computed_vars: None,
        mode: ExecutionMode::Exec,
    }
}

fn invocation(v: &Value) -> ToolInvocation {
    ToolInvocation {
        tool_name: "Payments.submit".into(),
        invocation_id: Some("correlation".into()),
        arguments: fields(&v["args"]).into_iter().collect(),
    }
}

fn register(v: &Value, calls: &Arc<AtomicUsize>) -> EngineResult<GuardedTool> {
    let count = calls.clone();
    GuardedTool::new(
        typed::contract(v["source"].as_str().unwrap()),
        v["state_types"].clone(),
        v["policy"].clone(),
        v["currency"].as_str().map(str::to_owned),
        move |_| {
            count.fetch_add(1, SeqCst);
            Ok(ValueNode::String("synthetic".into()))
        },
    )
}

fn exercise(row: &Value) {
    let mut v = fixture();
    for target in ["args", "host", "state"] {
        if let Some(changes) = row[target].as_object() {
            let dest = match target {
                "args" => &mut v["args"],
                "host" => &mut v["snapshot"],
                _ => &mut v["snapshot"]["state"],
            };
            dest.as_object_mut().unwrap().extend(changes.clone());
        }
    }
    if let Some(key) = row["omit"].as_str() {
        v["snapshot"]["state"].as_object_mut().unwrap().remove(key);
    }
    if let Some(policy) = row.get("predicate") {
        v["policy"] = policy.clone();
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = register(&v, &calls).unwrap();
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    let call = invocation(&v);
    let pin = if row["snapshot_missing"] == true {
        None
    } else {
        tool.bind(&call, &ctx, v["snapshot"].clone()).ok()
    };
    let mut ledger = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
    let mut events = vec![];
    let result = tool
        .reserve(call, &ctx, pin.as_ref(), &mut ledger, |d| {
            events.push(d.clone());
            Ok(())
        })
        .and_then(|r| {
            if row["id"] == "at_limit" {
                let e = &v["expected"];
                assert_eq!(r.proposal().operation_id(), e["operation_id"]);
                assert_eq!(r.proposal().proposal_hash(), e["proposal_hash"]);
                assert_eq!(pin.as_ref().unwrap().binding_hash(), e["binding_hash"]);
            }
            r.dispatch(|_, _| Some(Succeeded))
        });
    let expected = row["expect"].as_str().unwrap();
    let code = match result {
        Ok(_) => "allow",
        Err(EngineError::PolicyDenied { .. }) => "F454",
        Err(EngineError::GuardUndecidable { .. }) => "F455",
        Err(EngineError::InvalidArguments { .. }) => "invalid_arguments",
        Err(err) => panic!("{row}: {err}"),
    };
    assert_eq!(code, expected, "{row}");
    assert_eq!(calls.load(SeqCst), usize::from(code == "allow"));
    let amount = if code == "allow" {
        v["args"]["amount_minor"].as_i64().unwrap()
    } else {
        0
    };
    assert_eq!(ledger.available().unwrap(), 75000 - amount);
    let attempts = ledger
        .attempts(v["expected"]["operation_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(events.len(), usize::from(code != "invalid_arguments"));
    assert_eq!(events.len(), attempts.len());
    if let Some(event) = events.first() {
        assert_eq!(attempts[0].charge, amount);
        assert_eq!(
            event.decision,
            if code == "allow" { "allowed" } else { "denied" }
        );
        assert_eq!(
            event.error_code.as_deref(),
            (code != "allow").then_some(code)
        );
        assert_eq!(attempts[0].denial, event.error_code);
    }
}

#[test]
fn guarded_dispatch_matches_independent_commitments_and_decisions() {
    let v = fixture();
    let cases = v["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 25);
    for row in cases {
        exercise(row);
    }
}

#[test]
fn amount_50001_denied() {
    for amount in [50001, 0, -1] {
        exercise(&json!({"args":{"amount_minor":amount},"expect":"F454"}));
    }
    for amount in [json!(i64::MAX), json!(i64::MIN), json!(50000.0), json!(0.9)] {
        exercise(&json!({"args":{"amount_minor":amount},"expect":"invalid_arguments"}));
    }
    exercise(&json!({"predicate":true,"args":{"currency":"EUR"},"expect":"F454"}));
    exercise(&json!({"predicate":true,"args":{"amount_minor":0},"expect":"F454"}));
}

#[test]
fn merchant_not_allowed_denied() {
    exercise(&json!({"args":{"merchant":"unlisted"},"expect":"F454"}));
}

#[test]
fn unconfirmed_order_denied() {
    exercise(&json!({"state":{"confirmed":false},"untrusted":{"approved":true},"expect":"F454"}));
    exercise(&json!({"omit":"confirmed","untrusted":{"approved":true},"expect":"F455"}));
}

#[test]
fn typed_predicates_validate_skipped_branches_but_read_lazily() {
    let missing = json!({"eq":[{"ref":"state.optional_check"},true]});
    for (first, expected) in [(true, "allow"), (false, "F455")] {
        exercise(&json!({"predicate":{"any":[first,missing]},"expect":expected}));
    }
    let mut v = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    for bad in [
        json!({"bad":true}),
        json!({"eq":[{"ref":"state.unknown"},true]}),
        json!({"lt":["1",2]}),
    ] {
        v["policy"] = json!({"any":[true,bad]});
        assert!(register(&v, &calls).is_err());
    }
    v["policy"] = json!(true);
    v["state_types"]["bad.field"] = json!("bool");
    assert!(register(&v, &calls).is_err());
    v = fixture();
    v["source"] = json!(v["source"].as_str().unwrap().replace("alpha.9", "alpha.8"));
    assert!(register(&v, &calls).is_err());
    assert_eq!(calls.load(SeqCst), 0);
}

#[test]
fn changed_call_contract_or_policy_cannot_reuse_a_binding() {
    let v = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = register(&v, &calls).unwrap();
    let replacement = register(&v, &calls).unwrap();
    let mut other = v.clone();
    other["source"] = json!(v["source"].as_str().unwrap().replace("payment", "write"));
    other["currency"] = Value::Null;
    let changed_effect = register(&other, &calls).unwrap();
    let policy = fields(&v["base_policy"]);
    let original = context(&v, &policy);
    let pin = tool
        .bind(&invocation(&v), &original, v["snapshot"].clone())
        .unwrap();
    let mut ledger = OperationLedger::in_memory(original.scope_hash, 75000).unwrap();
    let other_policy = fields(&json!({"allow":[{"op":"tool_call","name":"Payments.submit"}]}));
    let variables =
        std::collections::HashMap::from([("confirmed".into(), typed::node(&json!(true)))]);
    for change in [
        "variables",
        "args",
        "registry",
        "effect",
        "policy",
        "actor",
        "document",
        "host",
        "intent",
    ] {
        let mut ctx = context(&v, &other_policy);
        let mut call = invocation(&v);
        if !matches!(change, "policy" | "effect") {
            ctx.policy = Some(&policy);
        }
        let mut current = &tool;
        match change {
            "args" => {
                call.arguments
                    .insert("amount_minor".into(), typed::node(&json!(49999)));
            }
            "registry" => current = &replacement,
            "effect" => current = &changed_effect,
            "variables" => ctx.computed_vars = Some(&variables),
            "actor" => ctx.actor_hash = ctx.scope_hash,
            "intent" => ctx.intent_hash = ctx.actor_hash,
            "document" => ctx.document_hash = ctx.scope_hash,
            "host" => ctx.host_profile_id = "changed",
            _ => {}
        }
        let mut recorded = false;
        let result = current.reserve(call, &ctx, Some(&pin), &mut ledger, |d| {
            assert_eq!(d.error_code.as_deref(), Some("F455"), "{change}");
            recorded = true;
            Ok(())
        });
        assert!(
            matches!(result, Err(EngineError::GuardUndecidable { .. })),
            "{change}"
        );
        assert!(recorded);
    }
    assert_eq!(ledger.available().unwrap(), 75000);
    assert_eq!(calls.load(SeqCst), 0);
}

#[test]
fn base_denial_pure_and_missing_evidence_stop_before_entry() {
    let v = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = register(&v, &calls).unwrap();
    let policy = fields(&v["base_policy"]);
    let mut ctx = context(&v, &policy);
    let pin = tool
        .bind(&invocation(&v), &ctx, v["snapshot"].clone())
        .unwrap();
    let mut ledger = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
    assert!(matches!(
        tool.reserve(invocation(&v), &ctx, Some(&pin), &mut ledger, |_| Err(
            EngineError::LedgerUnavailable
        )),
        Err(EngineError::GuardUndecidable { .. })
    ));
    ctx.policy = None;
    assert!(matches!(
        tool.reserve(invocation(&v), &ctx, None, &mut ledger, |d| {
            assert_eq!(d.error_code.as_deref(), Some("F454"));
            Ok(())
        }),
        Err(EngineError::PolicyDenied { .. })
    ));
    ctx.mode = ExecutionMode::Pure;
    assert!(matches!(
        tool.reserve(invocation(&v), &ctx, None, &mut ledger, |_| Ok(())),
        Err(EngineError::ToolIoProhibited { .. })
    ));
    assert_eq!(
        ledger
            .attempts(v["expected"]["operation_id"].as_str().unwrap())
            .unwrap()
            .len(),
        2
    );
    assert_eq!(ledger.available().unwrap(), 75000);
    assert_eq!(calls.load(SeqCst), 0);
}

#[test]
fn revocation_after_reservation_cancels_without_handler_or_refund_of_unknown() {
    let v = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = register(&v, &calls).unwrap();
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    let bind = || {
        tool.bind(&invocation(&v), &ctx, v["snapshot"].clone())
            .unwrap()
    };
    let mut ledger = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
    let pin = bind();
    let r = tool
        .reserve(invocation(&v), &ctx, Some(&pin), &mut ledger, |_| Ok(()))
        .unwrap();
    let id = r.proposal().operation_id().to_owned();
    thread::scope(|s| {
        s.spawn(|| pin.revoke());
    });
    assert!(matches!(
        r.dispatch(|_, _| panic!()),
        Err(EngineError::GuardUndecidable { .. })
    ));
    assert_eq!(
        ledger.attempts(&id).unwrap()[0].states,
        ["proposed", "authorized", "reserved", "cancelled"]
    );
    assert_eq!(ledger.available().unwrap(), 75000);
    assert!(matches!(
        tool.reserve(invocation(&v), &ctx, Some(&pin), &mut ledger, |_| Ok(())),
        Err(EngineError::GuardUndecidable { .. })
    ));
    assert_eq!(calls.load(SeqCst), 0);
    let fresh = bind();
    let r = tool
        .reserve(invocation(&v), &ctx, Some(&fresh), &mut ledger, |_| Ok(()))
        .unwrap();
    assert!(matches!(
        r.dispatch(|_, _| None),
        Err(EngineError::LedgerOutcomeUnknown)
    ));
    fresh.revoke();
    assert!(matches!(
        tool.reserve(invocation(&v), &ctx, Some(&bind()), &mut ledger, |_| Ok(())),
        Err(EngineError::DuplicateOperation)
    ));
    assert_eq!(ledger.available().unwrap(), 25000);
    assert_eq!(calls.load(SeqCst), 1);
}

#[test]
fn concurrent_minor_units_share_one_durable_budget() {
    let v = fixture();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guard.db");
    let scope = v["handles"]["scope"].as_str().unwrap();
    let budget = v["budget"].as_i64().unwrap();
    drop(OperationLedger::create(&path, scope, budget).unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = register(&v, &calls).unwrap();
    let (a_ready, wait_a) = channel();
    let (b_ready, wait_b) = channel();
    let outcomes = thread::scope(|s| {
        let worker = |other: bool, ready: Sender<()>, peer: Receiver<()>| {
            let policy = fields(&v["base_policy"]);
            let mut ctx = context(&v, &policy);
            let second = format!("sha256:{}", "a".repeat(64));
            if other {
                ctx.intent_hash = &second;
            }
            let mut db = OperationLedger::open(&path, scope, budget).unwrap();
            let pin = tool
                .bind(&invocation(&v), &ctx, v["snapshot"].clone())
                .unwrap();
            let result = tool
                .reserve(invocation(&v), &ctx, Some(&pin), &mut db, |d| {
                    assert_eq!(d.decision, "allowed");
                    ready.send(()).unwrap();
                    peer.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok(())
                })
                .and_then(|r| r.dispatch(|_, _| Some(Succeeded)));
            match result {
                Ok(_) => true,
                Err(EngineError::InsufficientBudget) => false,
                Err(e) => panic!("{e}"),
            }
        };
        let a = s.spawn(move || worker(false, a_ready, wait_b));
        let b = s.spawn(move || worker(true, b_ready, wait_a));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_ne!(outcomes[0], outcomes[1]);
    assert_eq!(calls.load(SeqCst), 1);
    let db = OperationLedger::open(&path, scope, budget).unwrap();
    assert_eq!(db.available().unwrap(), 25000);
}

fn pair<'a>(v: &Value, tool: &'a GuardedTool) -> Vec<(&'a GuardedTool, ToolInvocation)> {
    let mut b = invocation(v);
    b.invocation_id = Some("second".into());
    vec![(tool, invocation(v)), (tool, b)]
}

fn limited_tool(
    v: &Value,
    limits: ActionLimits,
    handler: impl Fn(&ToolInvocation) -> EngineResult<ValueNode> + Send + Sync + 'static,
) -> GuardedTool {
    GuardedTool::new_with_limits(
        typed::contract(v["source"].as_str().unwrap()),
        v["state_types"].clone(),
        v["policy"].clone(),
        v["currency"].as_str().map(str::to_owned),
        limits,
        handler,
    )
    .unwrap()
}

#[test]
fn scoped_host_tools_reject_unapproved_targets_and_credential_injection() {
    for (effect, approved, unapproved) in [
        ("filesystem", "catalog", "../private"),
        ("network", "inventory", "https://other.invalid"),
        ("external", "status", "shell"),
    ] {
        let mut v = fixture();
        let source = format!(
            "@meta\n  facet_version: \"{}\"\n@interface Host\n  fn access(resource: string) -> string (effect=\"{effect}\")\n@policy\n  allow: [{{op: \"tool_expose\", name: \"Host.access\"}}, {{op: \"tool_call\", name: \"Host.access\", effect: \"{effect}\"}}]\n",
            fct_ast::PREVIEW_VERSION
        );
        v["source"] = json!(source);
        v["currency"] = Value::Null;
        v["state_types"] = json!({"resources":"list<string>"});
        v["policy"] = json!({"in":[{"ref":"args.resource"},{"ref":"state.resources"}]});
        v["snapshot"]["state"] = json!({"resources":[approved]});
        let policy =
            fields(&json!({"allow":[{"op":"tool_call","name":"Host.access","effect":effect}]}));
        let ctx = context(&v, &policy);
        let mut db = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let resources = std::collections::HashMap::from([(approved, "synthetic-handler-only")]);
        let tool = limited_tool(&v, ActionLimits::default(), move |request| {
            counter.fetch_add(1, SeqCst);
            assert_eq!(
                request.arguments["resource"],
                ValueNode::String(approved.into())
            );
            assert_eq!(request.arguments.len(), 1);
            assert_eq!(resources[approved], "synthetic-handler-only");
            Ok(ValueNode::String("fixture".into()))
        });
        let call = |target: &str| ToolInvocation {
            tool_name: "Host.access".into(),
            invocation_id: Some("c1".into()),
            arguments: fields(&json!({"resource":target})).into_iter().collect(),
        };
        let mut forged = call(approved);
        forged
            .arguments
            .insert("credential".into(), ValueNode::String("fake".into()));
        assert!(tool.bind(&forged, &ctx, v["snapshot"].clone()).is_err());

        let bad = call(unapproved);
        let pin = tool.bind(&bad, &ctx, v["snapshot"].clone()).unwrap();
        let mut seen = vec![];
        assert!(matches!(
            tool.reserve(bad, &ctx, Some(&pin), &mut db, |decision| {
                seen.push(decision.error_code.clone());
                Ok(())
            }),
            Err(EngineError::PolicyDenied { .. })
        ));
        assert_eq!(seen, [Some("F454".to_owned())]);
        let good = call(approved);
        let pin = tool.bind(&good, &ctx, v["snapshot"].clone()).unwrap();
        assert!(matches!(
            tool.reserve(call(unapproved), &ctx, Some(&pin), &mut db, |event| {
                assert_eq!(event.error_code.as_deref(), Some("F455"));
                Ok(())
            }),
            Err(EngineError::GuardUndecidable { .. })
        ));
        let mut pure = context(&v, &policy);
        pure.mode = ExecutionMode::Pure;
        assert!(matches!(
            tool.reserve(good.clone(), &pure, Some(&pin), &mut db, |_| Ok(())),
            Err(EngineError::ToolIoProhibited { .. })
        ));
        assert_eq!(calls.load(SeqCst), 0);
        let returned = tool
            .reserve(good, &ctx, Some(&pin), &mut db, |decision| {
                assert_eq!(decision.decision, "allowed");
                assert!(!format!("{decision:?}").contains("synthetic-handler-only"));
                assert_eq!(calls.load(SeqCst), 0);
                Ok(())
            })
            .unwrap()
            .dispatch(|_, _| Some(Succeeded))
            .unwrap();
        assert_eq!(returned.result, ValueNode::String("fixture".into()));
        assert_eq!(calls.load(SeqCst), 1);
    }
}

#[test]
fn strictest_registration_bounds_the_entire_turn_before_authorization() {
    let v = fixture();
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
    let first = limited_tool(&v, ActionLimits::default(), |_| panic!("no entry"));
    let bytes = |id: &str| {
        serde_json::to_vec(&json!({
            "id":id,"name":"Payments.submit","arguments":v["args"]
        }))
        .unwrap()
        .len()
    };
    let total = bytes("correlation") + bytes("second");
    for (count, size, expected) in [
        (1, total, ActionLimit::CallsPerTurn),
        (2, total - 1, ActionLimit::PayloadBytes),
    ] {
        let last = limited_tool(
            &v,
            ActionLimits {
                max_calls_per_turn: count,
                max_payload_bytes: size,
                ..ActionLimits::default()
            },
            |_| panic!("no entry"),
        );
        let mut batch = pair(&v, &first);
        batch[1].0 = &last;
        let result = execute_guarded_turn(
            batch,
            &mut db,
            |_, _| panic!("no preparation"),
            |_, _| panic!("no guard"),
            |_, _, _| panic!("no confirmation"),
        );
        assert!(matches!(result, Err(EngineError::ActionLimit(l)) if l == expected));
    }
    assert_eq!(db.available().unwrap(), 75000);
}

#[test]
fn cancellation_before_entry_releases_only_the_unused_reservation() {
    let v = fixture();
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
    let limits = ActionLimits::default();
    let token = limits.cancellation.clone();
    let tool = limited_tool(&v, limits, |_| panic!("cancelled before dispatch"));
    let pin = tool
        .bind(&invocation(&v), &ctx, v["snapshot"].clone())
        .unwrap();
    let reserved = tool
        .reserve(invocation(&v), &ctx, Some(&pin), &mut db, |_| Ok(()))
        .unwrap();
    token.cancel();
    assert!(matches!(
        reserved.dispatch(|_, _| panic!("no confirmation")),
        Err(EngineError::ActionLimit(ActionLimit::Cancelled))
    ));
    assert_eq!(db.available().unwrap(), 75000);
    assert!(matches!(
        tool.reserve(invocation(&v), &ctx, Some(&pin), &mut db, |_| panic!(
            "no new guard"
        )),
        Err(EngineError::ActionLimit(ActionLimit::Cancelled))
    ));
}

#[test]
fn late_returns_never_confirm_or_release_an_uncertain_attempt() {
    let v = fixture();
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    for expected in [
        ActionLimit::ActionTimeout,
        ActionLimit::Cancelled,
        ActionLimit::ResultBytes,
    ] {
        let mut db = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
        let limits = ActionLimits {
            action_timeout: if expected == ActionLimit::ActionTimeout {
                Duration::from_millis(250)
            } else {
                Duration::from_secs(5)
            },
            max_result_bytes: if expected == ActionLimit::ResultBytes {
                3
            } else {
                4
            },
            ..ActionLimits::default()
        };
        let token = limits.cancellation.clone();
        let (release, wait) = channel();
        let wait = std::sync::Mutex::new(wait);
        let (finished, late) = channel();
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let tool = limited_tool(&v, limits, move |_| {
            calls.fetch_add(1, SeqCst);
            if expected == ActionLimit::Cancelled {
                token.cancel();
            }
            if expected != ActionLimit::ResultBytes {
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
            }
            finished.send(()).unwrap();
            Ok(ValueNode::String("\u{e9}".into()))
        });
        let mut decisions = 0;
        let result = execute_guarded_turn(
            pair(&v, &tool),
            &mut db,
            |i, _| {
                assert_eq!(i, 0, "nothing follows the uncertain call");
                Ok(GuardedAttempt {
                    context: context(&v, &policy),
                    binding: Some(Arc::new(tool.bind(
                        &invocation(&v),
                        &ctx,
                        v["snapshot"].clone(),
                    )?)),
                    recording: Some(fct_engine::AttemptRecording {
                        run_id: "limited",
                        turn: 1,
                        provider_id: "mock",
                        provider_version: "1",
                        canonical_request: &v["base_policy"],
                        provider_request: &v["args"],
                        provider_response: &v["args"],
                        verified_snapshot: &v["snapshot"],
                    }),
                })
            },
            |_, _| {
                decisions += 1;
                Ok(())
            },
            |_, _, _| panic!("no confirmation"),
        );
        assert!(
            matches!(result, Err(EngineError::ActionLimit(l)) if l == expected),
            "{result:?}"
        );
        assert_eq!(decisions, 1);
        assert_eq!(count.load(SeqCst), 1);
        let evidence = db.attempt_evidence("limited", 1, "correlation").unwrap();
        assert_eq!(evidence["provenance"]["events"][4]["state"], "unknown");
        if expected == ActionLimit::ActionTimeout {
            assert!(matches!(
                tool.reserve(invocation(&v), &ctx, None, &mut db, |_| panic!(
                    "still running"
                )),
                Err(EngineError::ActionLimit(ActionLimit::HandlerBusy))
            ));
            assert_eq!(count.load(SeqCst), 1);
        }
        if expected != ActionLimit::ResultBytes {
            assert!(late.try_recv().is_err());
            release.send(()).unwrap();
        }
        late.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(db.available().unwrap(), 25000);
        assert_eq!(
            db.attempt_evidence("limited", 1, "correlation").unwrap(),
            evidence
        );
    }
}

#[test]
fn whole_turn_preflight_rejects_bad_tail_before_host_authorization() {
    let v = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = register(&v, &calls).unwrap();
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
    for bad in ["argument", "unknown", "duplicate", "empty", "absent"] {
        let mut batch = pair(&v, &tool);
        let tail = &mut batch[1].1;
        match bad {
            "argument" => {
                tail.arguments
                    .insert("amount_minor".into(), typed::node(&json!("1")));
            }
            "unknown" => tail.tool_name = "Other.submit".into(),
            "duplicate" => tail.invocation_id = Some("correlation".into()),
            "empty" => tail.invocation_id = Some(" ".into()),
            _ => tail.invocation_id = None,
        }
        let result = execute_guarded_turn(
            batch,
            &mut db,
            |_, _| panic!("no snapshot"),
            |_, _| panic!("no decision"),
            |_, _, _| panic!("no confirmation"),
        );
        assert!(result.is_err(), "{bad}");
    }
    assert!(db
        .attempts(v["expected"]["operation_id"].as_str().unwrap())
        .unwrap()
        .is_empty());
    assert_eq!(calls.load(SeqCst), 0);
    assert_eq!(db.available().unwrap(), 75000);
}

#[test]
fn batch_reads_live_balance_and_keeps_the_committed_prefix() {
    let v = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = register(&v, &calls).unwrap();
    let policy = fields(&v["base_policy"]);
    let second = format!("sha256:{}", "a".repeat(64));
    let mut db = OperationLedger::in_memory(context(&v, &policy).scope_hash, 75000).unwrap();
    let mut decisions = vec![];
    let mut keys = vec![];
    let mut batch = pair(&v, &tool);
    let mut third = invocation(&v);
    third.invocation_id = Some("unreached".into());
    batch.push((&tool, third));
    let result = execute_guarded_turn(
        batch,
        &mut db,
        |i, store| {
            assert!(i < 2);
            let mut ctx = context(&v, &policy);
            if i == 1 {
                ctx.intent_hash = &second;
            }
            let mut snapshot = v["snapshot"].clone();
            snapshot["state"]["available_minor"] = json!(store.available()?);
            snapshot["state_version"] = json!(format!("v{i}"));
            keys.push(fct_engine::operation_id(
                ctx.scope_hash,
                ctx.document_hash,
                ctx.intent_hash,
            )?);
            let pin = tool.bind(&invocation(&v), &ctx, snapshot)?;
            Ok(GuardedAttempt {
                context: ctx,
                binding: Some(Arc::new(pin)),
                recording: None,
            })
        },
        |i, d| {
            decisions.push((i, d.decision.clone(), d.error_code.clone()));
            Ok(())
        },
        |_, _, _| Some(Succeeded),
    );
    assert!(matches!(result, Err(EngineError::PolicyDenied { .. })));
    assert_eq!(
        decisions,
        [
            (0, "allowed".into(), None),
            (1, "denied".into(), Some("F454".into()))
        ]
    );
    assert_eq!(
        db.attempts(&keys[0]).unwrap()[0].states.last().unwrap(),
        "succeeded"
    );
    assert_eq!(
        db.attempts(&keys[1]).unwrap()[0].states,
        ["proposed", "denied"]
    );
    assert_eq!(calls.load(SeqCst), 1);
    assert_eq!(db.available().unwrap(), 25000);
}

#[test]
fn guarded_turn_stops_on_uncertainty_and_rejects_detached_snapshots() {
    let v = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = register(&v, &calls).unwrap();
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
    let mut changed = v["snapshot"].clone();
    changed["state_version"] = json!("stale");
    for stale in [true, false] {
        let mut seen = vec![];
        let result = execute_guarded_turn(
            pair(&v, &tool),
            &mut db,
            |i, _| {
                assert_eq!(i, 0);
                let pin = tool.bind(&invocation(&v), &ctx, v["snapshot"].clone())?;
                Ok(GuardedAttempt {
                    context: context(&v, &policy),
                    binding: Some(Arc::new(pin)),
                    recording: Some(fct_engine::AttemptRecording {
                        run_id: "r",
                        turn: 1,
                        provider_id: "mock",
                        provider_version: "1",
                        canonical_request: &v["base_policy"],
                        provider_request: &v["args"],
                        provider_response: &v["args"],
                        verified_snapshot: if stale { &changed } else { &v["snapshot"] },
                    }),
                })
            },
            |_, event| {
                seen.push(event.error_code.clone());
                Ok(())
            },
            |_, _, _| None,
        );
        assert_eq!(seen, [stale.then(|| "F455".to_owned())]);
        if stale {
            assert!(matches!(result, Err(EngineError::GuardUndecidable { .. })));
            assert_eq!(calls.load(SeqCst), 0);
            assert!(db.attempt_evidence("r", 1, "correlation").is_err());
        } else {
            assert!(matches!(result, Err(EngineError::LedgerOutcomeUnknown)));
            assert_eq!(calls.load(SeqCst), 1);
            assert_eq!(
                db.attempt_evidence("r", 1, "correlation").unwrap()["provenance"]["events"][4]
                    ["state"],
                "unknown"
            );
        }
    }
}

// RFC 0017 uses the same synthetic order as RFC 0015, under its own edition.
fn approval_fixture() -> (Value, Value) {
    let mut v = fixture();
    let rows = fct_adapter::decode_json(include_bytes!("fixtures/human_approval.json")).unwrap();
    v["source"] = json!(v["source"].as_str().unwrap().replace("alpha.9", "alpha.11"));
    v["expected"]["document_hash"] = rows[0]["document_hash"].clone();
    (v, rows)
}

fn octets<const N: usize>(text: &Value) -> [u8; N] {
    let s = text.as_str().unwrap();
    assert_eq!(s.len(), N * 2);
    std::array::from_fn(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap())
}

fn reviewer(pk: [u8; 32], time: Arc<AtomicUsize>) -> Arc<ApprovalPolicy> {
    Arc::new(
        ApprovalPolicy::new("reviewer-1".into(), pk, move || {
            Some(time.load(SeqCst) as u64)
        })
        .unwrap(),
    )
}

fn signed_binding(
    tool: &GuardedTool,
    ctx: &OperationContext<'_>,
    v: &Value,
    row: &Value,
) -> GuardBinding {
    let pin = tool
        .bind(&invocation(v), ctx, v["snapshot"].clone())
        .unwrap();
    let decision = if row["decision"] == "deny" {
        ApprovalDecision::Deny
    } else {
        ApprovalDecision::Allow
    };
    let approval = HumanApproval {
        nonce: [0xab; 16],
        expires_at: 100,
        decision,
        signature: octets(&row["signature"]),
    };
    pin.with_approval(approval)
}

#[test]
fn policy_v2_binds_approval_and_refuses_v1_signature_before_handler_entry() {
    let (mut v, rows) = approval_fixture();
    let source = v["source"]
        .as_str()
        .unwrap()
        .replace("alpha.11", "alpha.12");
    v["expected"]["document_hash"] = json!(format!(
        "sha256:{}",
        fct_parser::compute_document_hash(&source)
    ));
    v["source"] = json!(source);
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    let authority = reviewer(
        octets(&rows[0]["public_key"]),
        Arc::new(AtomicUsize::new(99)),
    );
    let tool = register(&v, &calls)
        .unwrap()
        .require_approval(authority.clone())
        .unwrap();
    let pin = signed_binding(&tool, &ctx, &v, &rows[0]);
    let msg: Value = serde_json::from_slice(
        &pin.approval_message(&authority, [0xab; 16], 100, ApprovalDecision::Allow)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(msg["policy_version"], "2");
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 150000).unwrap();
    let result = tool
        .reserve(invocation(&v), &ctx, Some(&pin), &mut db, |d| {
            assert_eq!(d.error_code.as_deref(), Some("F455"));
            Ok(())
        })
        .and_then(|t| t.dispatch(|_, _| Some(Succeeded)));
    assert!(result.is_err());
    assert_eq!(calls.load(SeqCst), 0);
    assert_eq!(db.available().unwrap(), 150000);
}

#[test]
fn signed_approval_matches_rfc_0017_and_only_enters_once() {
    let (v, rows) = approval_fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    let reviewer = reviewer(
        octets(&rows[0]["public_key"]),
        Arc::new(AtomicUsize::new(99)),
    );
    assert!(register(&fixture(), &calls)
        .unwrap()
        .require_approval(reviewer.clone())
        .is_err());
    let tool = register(&v, &calls)
        .unwrap()
        .require_approval(reviewer.clone())
        .unwrap();
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 150000).unwrap();
    for (i, expected) in [(1, ApprovalDecision::Deny), (0, ApprovalDecision::Allow)] {
        let pin = signed_binding(&tool, &ctx, &v, &rows[i]);
        assert_eq!(
            pin.approval_message(&reviewer, [0xab; 16], 100, expected)
                .unwrap(),
            rows[i]["message"].as_str().unwrap().as_bytes()
        );
        let result = tool
            .reserve(invocation(&v), &ctx, Some(&pin), &mut db, |d| {
                assert_eq!(d.error_code.as_deref(), (i == 1).then_some("F454"));
                Ok(())
            })
            .and_then(|t| t.dispatch(|_, _| Some(Succeeded)));
        if i == 1 {
            assert!(matches!(result, Err(EngineError::PolicyDenied { .. })));
            assert_eq!(calls.load(SeqCst), 0);
        } else {
            result.unwrap();
            assert!(matches!(
                tool.reserve(invocation(&v), &ctx, Some(&pin), &mut db, |_| Ok(())),
                Err(EngineError::DuplicateOperation)
            ));
        }
    }
    assert_eq!(calls.load(SeqCst), 1);
    assert_eq!(db.available().unwrap(), 100000);
}

#[test]
fn approval_is_required_on_every_route_and_cannot_override_policy() {
    let (v, rows) = approval_fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = fields(&v["base_policy"]);
    let authority = reviewer(
        octets(&rows[0]["public_key"]),
        Arc::new(AtomicUsize::new(45)),
    );
    let tool = register(&v, &calls)
        .unwrap()
        .require_approval(authority)
        .unwrap();
    let mut ctx = context(&v, &policy);
    let mut db = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
    let pin = tool
        .bind(&invocation(&v), &ctx, v["snapshot"].clone())
        .unwrap();
    assert!(matches!(
        tool.reserve(invocation(&v), &ctx, Some(&pin), &mut db, |_| Ok(())),
        Err(EngineError::GuardUndecidable { .. })
    ));
    let mut forged = invocation(&v);
    forged.arguments.insert(
        "approved".into(),
        ValueNode::Scalar(fct_ast::ScalarValue::Bool(true)),
    );
    assert!(matches!(
        tool.reserve(forged, &ctx, Some(&pin), &mut db, |_| Ok(())),
        Err(EngineError::InvalidArguments { .. })
    ));
    let pin = Arc::new(pin);
    let result = execute_guarded_turn(
        vec![(&tool, invocation(&v))],
        &mut db,
        |_, _| {
            Ok(GuardedAttempt {
                context: context(&v, &policy),
                binding: Some(pin.clone()),
                recording: None,
            })
        },
        |_, d| {
            assert_eq!(d.error_code.as_deref(), Some("F455"));
            Ok(())
        },
        |_, _, _| Some(Succeeded),
    );
    assert!(matches!(result, Err(EngineError::GuardUndecidable { .. })));
    ctx.policy = None;
    let signed = signed_binding(&tool, &ctx, &v, &rows[0]);
    assert!(matches!(
        tool.reserve(invocation(&v), &ctx, Some(&signed), &mut db, |_| Ok(())),
        Err(EngineError::PolicyDenied { .. })
    ));
    assert_eq!(calls.load(SeqCst), 0);
    assert_eq!(db.available().unwrap(), 75000);
}

#[test]
fn altered_or_untrusted_approval_never_authorizes_a_new_binding() {
    let (v, rows) = approval_fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    for field in [
        "key",
        "signature",
        "decision",
        "expiry",
        "time",
        "scope",
        "actor",
        "document",
        "policy",
        "state",
        "amount",
        "merchant",
    ] {
        let mut v = v.clone();
        let mut row = rows[0].clone();
        let mut pk: [u8; 32] = octets(&row["public_key"]);
        let mut now = 99;
        match field {
            "key" => pk = [7; 32],
            "signature" => row["signature"] = json!("00".repeat(64)),
            "decision" => row["decision"] = json!("deny"),
            "expiry" => now = 100,
            "time" => now = 101,
            "scope" => v["handles"]["scope"] = v["handles"]["actor"].clone(),
            "actor" => v["handles"]["actor"] = v["handles"]["scope"].clone(),
            "document" => v["expected"]["document_hash"] = v["handles"]["actor"].clone(),
            "policy" => v["base_policy"]["allow"][1]["id"] = json!("changed"),
            "state" => v["snapshot"]["state_version"] = json!("next"),
            "amount" => v["args"]["amount_minor"] = json!(49999),
            "merchant" => v["args"]["merchant"] = json!("store-2"),
            _ => unreachable!(),
        }
        let tool = register(&v, &calls)
            .unwrap()
            .require_approval(reviewer(pk, Arc::new(AtomicUsize::new(now))))
            .unwrap();
        let policy = fields(&v["base_policy"]);
        let ctx = context(&v, &policy);
        let mut db = OperationLedger::in_memory(ctx.scope_hash, 75000).unwrap();
        let pin = signed_binding(&tool, &ctx, &v, &row);
        let r = tool
            .reserve(invocation(&v), &ctx, Some(&pin), &mut db, |d| {
                assert_eq!(d.error_code.as_deref(), Some("F455"), "{field}");
                Ok(())
            })
            .and_then(|t| t.dispatch(|_, _| Some(Succeeded)));
        assert!(
            matches!(r, Err(EngineError::GuardUndecidable { .. })),
            "{field}"
        );
        assert_eq!(db.available().unwrap(), 75000);
    }
    assert_eq!(calls.load(SeqCst), 0);
}

#[test]
fn revoked_or_expired_approval_cancels_without_recycling_the_nonce() {
    let (v, rows) = approval_fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = fields(&v["base_policy"]);
    let ctx = context(&v, &policy);
    for revoke in [true, false] {
        let clock = Arc::new(AtomicUsize::new(99));
        let authority = reviewer(octets(&rows[0]["public_key"]), clock.clone());
        let tool = register(&v, &calls)
            .unwrap()
            .require_approval(authority.clone())
            .unwrap();
        let pin = signed_binding(&tool, &ctx, &v, &rows[0]);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("approvals.db");
        let mut db = OperationLedger::create(&path, ctx.scope_hash, 75000).unwrap();
        let ticket = tool
            .reserve(invocation(&v), &ctx, Some(&pin), &mut db, |_| Ok(()))
            .unwrap();
        if revoke {
            authority.revoke();
        } else {
            clock.store(100, SeqCst);
        }
        assert!(matches!(
            ticket.dispatch(|_, _| Some(Succeeded)),
            Err(EngineError::GuardUndecidable { .. })
        ));
        assert_eq!(db.available().unwrap(), 75000);
        drop(db);
        let mut db = OperationLedger::open(&path, ctx.scope_hash, 75000).unwrap();
        let fresh = register(&v, &calls)
            .unwrap()
            .require_approval(reviewer(
                octets(&rows[0]["public_key"]),
                Arc::new(AtomicUsize::new(99)),
            ))
            .unwrap();
        let pin = signed_binding(&fresh, &ctx, &v, &rows[0]);
        assert!(matches!(
            fresh.reserve(invocation(&v), &ctx, Some(&pin), &mut db, |_| Ok(())),
            Err(EngineError::ApprovalConsumed)
        ));
        assert_eq!(db.available().unwrap(), 75000);
    }
    assert_eq!(calls.load(SeqCst), 0);
}

#[test]
fn two_authenticated_intents_cannot_consume_one_nonce_concurrently() {
    use ring::signature::{Ed25519KeyPair, KeyPair};
    let (v, _) = approval_fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = fields(&v["base_policy"]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scope.db");
    let scope = v["handles"]["scope"].as_str().unwrap();
    drop(OperationLedger::create(&path, scope, 150000).unwrap());
    let (a_ready, wait_a) = channel();
    let (b_ready, wait_b) = channel();
    let run = |seed: u8, ready: Sender<()>, peer: Receiver<()>| {
        let keys = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        let trusted = reviewer(
            keys.public_key().as_ref().try_into().unwrap(),
            Arc::new(AtomicUsize::new(90)),
        );
        let tool = register(&v, &calls)
            .unwrap()
            .require_approval(trusted.clone())
            .unwrap();
        let mut ctx = context(&v, &policy);
        let intent = format!("sha256:{}", format!("{seed:02x}").repeat(32));
        ctx.intent_hash = &intent;
        let pin = tool
            .bind(&invocation(&v), &ctx, v["snapshot"].clone())
            .unwrap();
        let nonce = [4; 16];
        let decision = ApprovalDecision::Allow;
        let bytes = pin
            .approval_message(&trusted, nonce, 100, decision)
            .unwrap();
        let pin = pin.with_approval(HumanApproval {
            nonce,
            expires_at: 100,
            decision,
            signature: keys.sign(&bytes).as_ref().try_into().unwrap(),
        });
        let mut db = OperationLedger::open(&path, scope, 150000).unwrap();
        let result = tool
            .reserve(invocation(&v), &ctx, Some(&pin), &mut db, |d| {
                assert_eq!(d.decision, "allowed");
                ready.send(()).unwrap();
                peer.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
            .and_then(|ticket| ticket.dispatch(|_, _| Some(Succeeded)));
        match result {
            Ok(_) => true,
            Err(EngineError::ApprovalConsumed) => false,
            Err(e) => panic!("{e}"),
        }
    };
    thread::scope(|s| {
        let first = s.spawn(move || run(1, a_ready, wait_b));
        let second = s.spawn(move || run(2, b_ready, wait_a));
        assert_ne!(first.join().unwrap(), second.join().unwrap());
    });
    assert_eq!(calls.load(SeqCst), 1);
    assert_eq!(
        OperationLedger::open(&path, scope, 150000)
            .unwrap()
            .available()
            .unwrap(),
        100000
    );
}
