//! Section 16.6.3: a contract default is not authorization to perform I/O.
use fct_ast::{OrderedMap, ValueNode};
use fct_engine::{
    EngineError, ExecutionContext, ExecutionMode, RDagEngine, ToolExecutor, ToolInvocation,
};
use fct_std::{Lens, LensContext, LensResult, LensSignature, TrustLevel};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[test]
fn unguarded_public_routes_cannot_dispatch_even_registered_handlers() {
    let mut executor = ToolExecutor::new();
    let name = "Payments.submit";
    executor
        .register_tool(fct_engine::ToolDefinition {
            name: name.into(),
            description: String::new(),
            input_schema: serde_json::json!({}),
            output_schema: None,
        })
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    executor
        .register_handler(name.into(), move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(ValueNode::String("mock".into()))
        })
        .unwrap();
    let invocation = ToolInvocation {
        tool_name: name.into(),
        arguments: HashMap::new(),
        invocation_id: Some("direct".into()),
    };
    let single = executor.execute(invocation.clone());
    let batch = executor.execute_batch(vec![invocation.clone(), invocation.clone()]);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(matches!(single, Err(EngineError::GuardUndecidable { .. })));
    assert_eq!(batch.len(), 2);
    assert!(batch
        .iter()
        .all(|r| r.error.as_ref().is_some_and(|e| e.contains("F455"))));

    for (target, effect) in [
        (None, Some("payment")),
        (Some(name), None),
        (Some(name), Some("bogus")),
    ] {
        let mut rule = OrderedMap::from([("op".into(), ValueNode::String("tool_call".into()))]);
        if let Some(target) = target {
            rule.insert("name".into(), ValueNode::String(target.into()));
        }
        let grant =
            OrderedMap::from([("allow".into(), ValueNode::List(vec![ValueNode::Map(rule)]))]);
        let error = executor
            .execute_with_guard(
                invocation.clone(),
                Some(&grant),
                None,
                "exec",
                "test",
                effect,
            )
            .unwrap_err();
        assert!(matches!(error, EngineError::GuardUndecidable { .. }));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn typed_executor_does_not_accept_a_substituted_effect() {
    use fct_ast::FacetNode;
    use fct_engine::ToolDefinition;
    let doc = fct_parser::parse_document(
        "@interface Payments\n  fn submit() -> string (effect=\"payment\")\n",
    )
    .unwrap();
    let FacetNode::Interface(api) = &doc.blocks[0] else {
        panic!("expected interface")
    };
    let name = "Payments.submit";
    let mut executor = ToolExecutor::new();
    let definition = ToolDefinition {
        name: name.into(),
        description: String::new(),
        input_schema: serde_json::json!({"type":"object"}),
        output_schema: Some(serde_json::json!({"type":"string"})),
    };
    let signature = &api.functions[0];
    let mut missing = signature.clone();
    missing.effect = None;
    let mut invalid = signature.clone();
    invalid.effect = Some("unknown".into());
    let mut mismatch = signature.clone();
    mismatch.name = "quote".into();
    assert!(executor
        .register_interface_tool(definition.clone(), &mismatch)
        .is_err());
    for bad in [missing, invalid] {
        assert!(matches!(
            executor.register_interface_tool(definition.clone(), &bad),
            Err(EngineError::InvalidEffectDeclaration { .. })
        ));
    }
    executor
        .register_interface_tool(definition, signature)
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    executor
        .register_handler(name.into(), move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(ValueNode::String("mock".into()))
        })
        .unwrap();
    let invocation = ToolInvocation {
        tool_name: name.into(),
        arguments: HashMap::new(),
        invocation_id: Some("c1".into()),
    };
    let policy = |effect: &str| {
        OrderedMap::from([(
            "allow".into(),
            ValueNode::List(vec![ValueNode::Map(OrderedMap::from([
                ("op".into(), ValueNode::String("tool_call".into())),
                ("name".into(), ValueNode::String(name.into())),
                ("effect".into(), ValueNode::String(effect.into())),
            ]))]),
        )])
    };
    for grant in ["read", "payment"] {
        let err = executor
            .execute_with_guard(
                invocation.clone(),
                Some(&policy(grant)),
                None,
                "exec",
                "test",
                Some("read"),
            )
            .unwrap_err();
        assert!(matches!(
            (grant, err),
            ("read", EngineError::PolicyDenied { .. })
                | ("payment", EngineError::GuardUndecidable { .. })
        ));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }
    for mode in ["pure", "invalid"] {
        let result = executor.execute_with_guard(
            invocation.clone(),
            Some(&policy("payment")),
            None,
            mode,
            "test",
            Some("payment"),
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(result.unwrap_err().to_string().contains(if mode == "pure" {
            "F801"
        } else {
            "F455"
        }));
    }
    let err = executor
        .execute_recorded(
            invocation.clone(),
            Some(&policy("payment")),
            None,
            "exec",
            "test",
            Some("payment"),
            |decision| {
                assert_eq!(calls.load(Ordering::Relaxed), 0);
                assert_eq!(decision.decision, "allowed");
                Err(EngineError::ExecutionError {
                    message: "recorder failed".into(),
                })
            },
        )
        .unwrap_err();
    assert!(matches!(err, EngineError::GuardUndecidable { .. }));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let (_, decision) = executor
        .execute_with_guard(
            invocation,
            Some(&policy("payment")),
            None,
            "exec",
            "test",
            Some("payment"),
        )
        .unwrap();
    assert_eq!(decision.effect_class.as_deref(), Some("payment"));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn raw_guard_distinguishes_absent_from_malformed_defaults() {
    let executor = ToolExecutor::new();
    let invocation = ToolInvocation {
        tool_name: "Payments.submit".into(),
        arguments: HashMap::new(),
        invocation_id: None,
    };
    for (defaults, code) in [
        (None, "F454"),
        (Some(ValueNode::Map(OrderedMap::new())), "F454"),
        (Some(ValueNode::String("allow".into())), "F455"),
        (
            Some(ValueNode::Map(OrderedMap::from([(
                "tool_call".into(),
                ValueNode::String("maybe".into()),
            )]))),
            "F455",
        ),
    ] {
        let policy = defaults.map(|value| OrderedMap::from([("defaults".into(), value)]));
        let decision = executor
            .evaluate_tool_call_guard(
                &invocation,
                policy.as_ref(),
                None,
                "exec",
                "local.default.v1",
                Some("payment"),
            )
            .unwrap();
        assert_eq!(decision.decision, "denied");
        assert_eq!(decision.error_code.as_deref(), Some(code));
    }
}

struct CountingLens(TrustLevel, Arc<AtomicUsize>);

impl Lens for CountingLens {
    fn signature(&self) -> LensSignature {
        LensSignature {
            name: "counted".into(),
            input_type: "string".into(),
            output_type: "string".into(),
            trust_level: self.0,
            deterministic: self.0 == TrustLevel::Bounded,
        }
    }

    fn effect_class(&self) -> Option<&'static str> {
        Some("network")
    }

    fn execute(
        &self,
        input: ValueNode,
        _: Vec<ValueNode>,
        _: HashMap<String, ValueNode>,
        _: &LensContext,
    ) -> LensResult<ValueNode> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Ok(input)
    }
}

#[test]
fn guarded_lens_defaults_never_replace_an_explicit_allow() {
    for level in [TrustLevel::Bounded, TrustLevel::Volatile] {
        for (policy, permitted) in [
            (r#"defaults: { lens_call: "allow" }"#, false),
            ("defaults: { lens_call: true }", false),
            ("defaults: { lens_call: false }", false),
            (
                r#"allow: [{ op: "lens_call", name: "counted", effect: "network" }]"#,
                true,
            ),
        ] {
            let doc = fct_parser::parse_document(&format!(
                "@vars\n  answer: \"hello\" |> counted()\n@policy\n  {policy}\n"
            ))
            .unwrap();
            let mut engine = RDagEngine::new();
            engine.build(&doc).unwrap();
            let mut ctx = ExecutionContext::new_with_mode(1_000, ExecutionMode::Exec);
            let calls = Arc::new(AtomicUsize::new(0));
            ctx.lens_registry
                .register(Box::new(CountingLens(level, Arc::clone(&calls))));
            let outcome = engine.execute(&mut ctx);
            assert_eq!(
                calls.load(Ordering::Relaxed),
                usize::from(permitted),
                "{level:?}: {policy}"
            );
            assert_eq!(ctx.guard_decisions.len(), 1);
            let decision = &ctx.guard_decisions[0];
            if permitted {
                outcome.unwrap();
                assert_eq!(decision.decision, "allowed");
            } else {
                assert!(matches!(outcome, Err(EngineError::PolicyDenied { .. })));
                assert_eq!(decision.decision, "denied");
                assert_eq!(decision.error_code.as_deref(), Some("F454"));
                assert_eq!(decision.policy_rule_id, None);
            }
        }
    }
}
