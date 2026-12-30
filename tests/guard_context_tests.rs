//! RFC 0003 offline host. Fixture data is NOT authenticated runtime context.
#[path = "../crates/fct-engine/src/tool_executor/guarded/predicate.rs"]
mod guard_context;

use fct_ast::{FacetNode, ScalarValue, ValueNode, FACET_VERSION, POLICY_VERSION};
use fct_engine::{
    value_node_map_to_json, EngineError, ExecutionContext, RDagEngine, ToolExecutor, ToolInvocation,
};
use fct_validator::{ToolContract, TypeChecker};
use guard_context::{Guard, PROFILE};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

fn digest(value: &Value) -> String {
    let bytes = serde_json_canonicalizer::to_vec(value).unwrap();
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn fixture() -> Value {
    fct_adapter::decode_json(include_bytes!("fixtures/guard_context.json")).unwrap()
}

fn overlay(base: &Value, patch: &Value) -> Value {
    let mut value = base.clone();
    if let Some(fields) = patch.as_object() {
        value.as_object_mut().unwrap().extend(fields.clone());
    }
    value
}

fn binding(
    v: &Value,
    ctx: &ExecutionContext,
    schema: &ToolContract,
    args: &Value,
    predicate: &Value,
    host: &Value,
) -> Value {
    let schema_hash = schema.schema_hash().unwrap();
    let guard_policy = json!({
        "guard_profile": PROFILE, "schema_hash": schema_hash, "policy_hash": ctx.policy_hash,
        "state_types": v["state_types"], "predicate": predicate,
    });
    json!({
        "guard_profile": PROFILE, "op": "tool_call", "profile": "hypervisor", "mode": "exec",
        "facet_version": FACET_VERSION, "host_profile_id": ctx.host_profile_id,
        "registry_id": host["registry_id"], "operation_id": v["operation_id"],
        "name": schema.name(), "effect_class": schema.effect(), "schema_hash": schema_hash,
        "document_hash": format!("sha256:{:x}", Sha256::digest(v["source"].as_str().unwrap().as_bytes())),
        "policy_version": POLICY_VERSION, "policy_hash": ctx.policy_hash,
        "guard_policy_hash": digest(&guard_policy), "args_hash": digest(args),
        "state_hash": digest(&host["state"]), "snapshot_hash": digest(host),
    })
}

fn run_case(v: &Value, row: &Value, calls: Arc<AtomicUsize>) -> (&'static str, Option<String>) {
    let mut source = v["source"].as_str().unwrap().to_owned();
    if row["no_policy"] == true {
        source.truncate(source.find("@policy").unwrap());
    } else if row["no_grant"] == true {
        source = source.replace("op: \"tool_call\"", "op: \"tool_expose\"");
    } else if row["deny"] == true {
        source.push_str("  deny: [{id: \"blocked\", op: \"tool_call\", name: \"Payments.*\"}]\n");
    }
    let doc = fct_parser::parse_document(&source).unwrap();
    TypeChecker::new().validate(&doc).unwrap();
    let FacetNode::Interface(api) = &doc.blocks[0] else {
        panic!("missing interface")
    };
    let schema = ToolContract::from_signature(&api.name, &api.functions[0]).unwrap();
    assert_eq!(serde_json::to_value(&schema).unwrap(), v["contract"]);
    let mut engine = RDagEngine::new();
    engine.build(&doc).unwrap();
    let mut ctx = ExecutionContext::new(1000);
    ctx.host_profile_id = v["host_profile_id"].as_str().unwrap().to_owned();
    engine.execute(&mut ctx).unwrap();

    let predicate = row.get("policy").unwrap_or(&v["policy"]);
    let Some(guard) = Guard::compile(predicate, schema.input_schema(), &v["state_types"]) else {
        return ("invalid_policy", None);
    };
    let name = schema.name().to_owned();
    let mut executor = ToolExecutor::new();
    executor.register_contract(schema, String::new()).unwrap();
    executor
        .register_handler(name.clone(), move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(ValueNode::String("mock".into()))
        })
        .unwrap();
    let schema = executor.contract(&name).unwrap();
    let arguments = overlay(&v["args"], &row["args"]);
    let invocation = ToolInvocation {
        tool_name: name,
        invocation_id: Some("correlation-only".into()),
        arguments: arguments
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, value)| {
                let node = match value {
                    Value::String(s) => ValueNode::String(s.clone()),
                    Value::Bool(b) => ValueNode::Scalar(ScalarValue::Bool(*b)),
                    Value::Number(n) => ValueNode::Scalar(ScalarValue::Int(n.as_i64().unwrap())),
                    _ => panic!("unexpected fixture argument"),
                };
                (k.clone(), node)
            })
            .collect(),
    };
    if let Err(e) = executor.validate_invocation(&invocation) {
        assert!(matches!(e, EngineError::InvalidArguments { .. }));
        return ("invalid_arguments", None);
    }
    let policy = ctx.effective_policy.as_ref();
    let event = executor
        .evaluate_tool_call_guard(
            &invocation,
            policy,
            Some(&ctx.variables),
            "exec",
            &ctx.host_profile_id,
            Some(schema.effect()),
        )
        .unwrap();
    if event.decision != "allowed" {
        assert_eq!(event.error_code.as_deref(), Some("F454"));
        return ("F454", None);
    }
    if row["snapshot_missing"] == true {
        return ("F455", None);
    }
    let mut host = overlay(&v["snapshot"], &row["host"]);
    host["state"] = overlay(&host["state"], &row["state"]);
    if let Some(key) = row["omit"].as_str() {
        host["state"].as_object_mut().unwrap().remove(key).unwrap();
    }
    let args = value_node_map_to_json(&invocation.arguments).unwrap();
    let proposal = binding(v, &ctx, schema, &args, predicate, &host);
    if row["id"] == "at_limit" {
        assert_eq!(proposal, v["binding"]);
        assert_eq!(digest(&proposal), v["binding_hash"]);
    }
    let mut pinned = row.get("prior").unwrap_or(&proposal).clone();
    if let Some(field) = row["stale"].as_str() {
        assert!(pinned.get(field).is_some());
        pinned[field] = json!("replaced");
    }
    let fingerprint = Some(digest(&proposal));
    if pinned != proposal || !guard_context::valid_snapshot(&host) {
        return ("F455", fingerprint);
    }
    match guard.evaluate(&args, &host) {
        None => return ("F455", fingerprint),
        Some(false) => return ("F454", fingerprint),
        Some(true) => {}
    }
    // Reuse the normal executor; this check can never override the base guard.
    let (_, decision) = executor
        .execute_recorded(
            invocation,
            policy,
            Some(&ctx.variables),
            "exec",
            &ctx.host_profile_id,
            Some(schema.effect()),
            |d| {
                assert_eq!(d.input_hash, event.input_hash);
                assert_eq!(d.policy_rule_id.as_deref(), Some("submit"));
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(decision.decision, "allowed");
    ("allow", fingerprint)
}

#[test]
fn rfc_0003_replays_the_same_decision_and_counts_actual_mock_entries() {
    let v = fixture();
    assert_eq!(v["profile"], PROFILE);
    assert_eq!(v["policy_version"], POLICY_VERSION);
    let mut seen = std::collections::HashSet::new();
    for row in v["cases"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        assert!(seen.insert(id));
        let run = || {
            let calls = Arc::new(AtomicUsize::new(0));
            let out = run_case(&v, row, Arc::clone(&calls));
            assert_eq!(
                calls.load(Ordering::SeqCst),
                usize::from(row["expect"] == "allow"),
                "{id}"
            );
            assert_eq!(out.0, row["expect"].as_str().unwrap(), "{id}");
            out
        };
        assert_eq!(run(), run(), "{id}");
    }
    assert_eq!(seen.len(), 53);
}

#[test]
fn a_different_but_independently_valid_operation_needs_a_new_decision() {
    let v = fixture();
    for mut row in [
        json!({"args":{"amount_minor":49999}}),
        json!({"args":{"merchant":"store-2"}}),
        json!({"state":{"available_minor":199999}}),
        json!({"host":{"state_version":"v8"}}),
        json!({"host":{"observed_at":43}}),
        json!({"host":{"registry_id":"mock-v2"}}),
        json!({"policy":true}),
    ] {
        let counter = Arc::new(AtomicUsize::new(0));
        row["prior"] = v["binding"].clone();
        let (stop, hash) = run_case(&v, &row, Arc::clone(&counter));
        assert_eq!(stop, "F455");
        assert_ne!(hash.as_deref(), v["binding_hash"].as_str());
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        row.as_object_mut().unwrap().remove("prior");
        assert_eq!(run_case(&v, &row, Arc::clone(&counter)), ("allow", hash));
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn guard_profile_is_not_a_v1_policy_operator() {
    let doc = fct_parser::parse_document(
        "@interface Orders\n  fn check() -> string (effect=\"read\")\n@policy\n  allow: [{op: \"tool_call\", name: \"Orders.check\", when: {eq: [true, true]}}]\n"
    ).unwrap();
    assert!(TypeChecker::new()
        .validate(&doc)
        .unwrap_err()
        .to_string()
        .contains("F452"));
}

#[test]
fn predicate_depth_and_integer_bounds_are_inclusive() {
    let v = fixture();
    let valid =
        |p: &Value| Guard::compile(p, &v["contract"]["input_schema"], &v["state_types"]).is_some();
    let mut predicate = json!({"lt":[-9007199254740991_i64, 9007199254740991_i64]});
    for _ in 1..16 {
        predicate = json!({"not":predicate});
    }
    assert!(valid(&predicate));
    assert!(!valid(&json!({"not":predicate})));
    assert!(!valid(&json!({"lt":[0,9007199254740992_i64]})));
    assert!(!valid(&json!({"eq":[1.0,1]})));
}
