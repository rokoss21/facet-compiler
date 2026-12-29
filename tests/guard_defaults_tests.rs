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
