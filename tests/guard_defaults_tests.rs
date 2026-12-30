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
        .all(|r| matches!(r, Err(EngineError::GuardUndecidable { .. }))));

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
fn explicit_effect_grants_enter_one_handler_after_recording() {
    for effect in [
        "read",
        "write",
        "payment",
        "filesystem",
        "external",
        "network",
    ] {
        let source = format!("@interface Orders\n  fn reserve() -> string (effect=\"{effect}\")\n");
        let doc = fct_parser::parse_document(&source).unwrap();
        let fct_ast::FacetNode::Interface(api) = &doc.blocks[0] else {
            panic!("interface")
        };
        let contract =
            fct_validator::ToolContract::from_signature(&api.name, &api.functions[0]).unwrap();
        let mut executor = ToolExecutor::new();
        executor.register_contract(contract, String::new()).unwrap();
        let step = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&step);
        executor
            .register_handler("Orders.reserve".into(), move |_| {
                assert_eq!(counter.fetch_add(1, Ordering::SeqCst), 1);
                Ok(ValueNode::String("mock".into()))
            })
            .unwrap();
        let policy = raw_policy(&format!(
            r#"  allow: [{{id: "approved", op: "tool_call", name: "Orders.reserve", effect: "{effect}"}}]"#
        ));
        let invocation = ToolInvocation {
            tool_name: "Orders.reserve".into(),
            arguments: HashMap::new(),
            invocation_id: None,
        };
        executor
            .execute_recorded(
                invocation,
                Some(&policy),
                None,
                "exec",
                "local.default.v1",
                Some(effect),
                |event| {
                    assert_eq!(event.op, "tool_call");
                    assert_eq!(event.name, "Orders.reserve");
                    assert_eq!(event.mode, "exec");
                    assert_eq!(event.decision, "allowed");
                    assert_eq!(event.policy_rule_id.as_deref(), Some("approved"));
                    assert_eq!(event.effect_class.as_deref(), Some(effect));
                    assert_eq!(event.error_code, None);
                    assert_eq!(step.fetch_add(1, Ordering::SeqCst), 0);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(step.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn tool_input_digest_uses_jcs_numbers_and_utf16_key_order() {
    use fct_ast::ScalarValue;
    use sha2::{Digest, Sha256};
    let float = |v| ValueNode::Scalar(ScalarValue::Float(v));
    let labels = ValueNode::Map(OrderedMap::from([
        ("\u{e000}".into(), ValueNode::String("second".into())),
        ("\u{1f600}".into(), ValueNode::String("first".into())),
    ]));
    let invocation = ToolInvocation {
        tool_name: "Orders.quote".into(),
        arguments: HashMap::from([
            ("labels".into(), labels),
            (
                "elements".into(),
                ValueNode::List(vec![float(-0.0), float(1e20), float(1e21)]),
            ),
            ("amount".into(), float(1e-7)),
        ]),
        invocation_id: None,
    };
    // Explicit JCS bytes, not serde_json::Value's ordering or the production canonicalizer.
    let canonical = concat!(
        r#"{"args":{"amount":1e-7,"elements":[0,100000000000000000000,1e+21],"labels":{"#,
        "\"\u{1f600}\":\"first\",\"\u{e000}\":\"second\"",
        r#"}},"facet_version":"2.1.3","fn":"quote","host_profile_id":"local.default.v1","interface":"Orders"}"#
    );
    let policy = raw_policy(r#"  allow: [{op: "tool_call", name: "Orders.quote"}]"#);
    let executor = ToolExecutor::new();
    for (rules, expected) in [(Some(&policy), "allowed"), (None, "denied")] {
        let event = executor
            .evaluate_tool_call_guard(
                &invocation,
                rules,
                None,
                "exec",
                "local.default.v1",
                Some("read"),
            )
            .unwrap();
        assert_eq!(event.decision, expected);
        assert_eq!(
            event.input_hash,
            format!("sha256:{:x}", Sha256::digest(canonical.as_bytes()))
        );
    }
}

#[test]
fn nonfinite_tool_arguments_cannot_reach_a_handler_or_be_hashed_as_null() {
    let mut executor = ToolExecutor::new();
    let policy = raw_policy(r#"  allow: [{op: "tool_call", name: "Orders.quote"}]"#);
    executor
        .register_tool(fct_engine::ToolDefinition {
            name: "Orders.quote".into(),
            description: String::new(),
            input_schema: serde_json::json!({}),
            output_schema: None,
        })
        .unwrap();
    executor
        .register_handler("Orders.quote".into(), |_| {
            panic!("invalid input was dispatched")
        })
        .unwrap();
    for value in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        let invocation = ToolInvocation {
            tool_name: "Orders.quote".into(),
            arguments: HashMap::from([(
                "amount".into(),
                ValueNode::Scalar(fct_ast::ScalarValue::Float(value)),
            )]),
            invocation_id: None,
        };
        let result = executor.execute_recorded(
            invocation,
            Some(&policy),
            None,
            "exec",
            "local.default.v1",
            Some("read"),
            |_| panic!("non-canonical input was recorded"),
        );
        assert!(result.unwrap_err().to_string().contains("Invalid float"));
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
        input_schema: serde_json::json!({"type":"object","properties":{},"required":[],"additionalProperties":false}),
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

fn raw_policy(source: &str) -> OrderedMap<String, ValueNode> {
    use fct_ast::{BodyNode, FacetNode};
    let doc = fct_parser::parse_document(&format!("@policy\n{source}\n")).unwrap();
    let FacetNode::Policy(policy) = &doc.blocks[0] else {
        panic!("missing policy")
    };
    policy
        .body
        .iter()
        .map(|entry| {
            let BodyNode::KeyValue(kv) = entry else {
                panic!("expected a policy key")
            };
            (kv.key.clone(), kv.value.clone())
        })
        .collect()
}

#[test]
fn malformed_deny_cannot_fall_through_to_a_tool_grant() {
    let mut executor = ToolExecutor::new();
    let name = "Orders.reserve";
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    executor
        .register_tool(fct_engine::ToolDefinition {
            name: name.into(),
            description: String::new(),
            input_schema: serde_json::json!({}),
            output_schema: None,
        })
        .unwrap();
    executor
        .register_handler(name.into(), move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(ValueNode::String("mock".into()))
        })
        .unwrap();
    for deny in [
        "false",
        "[false]",
        "[{ name: \"Orders.reserve\" }]",
        "[{ op: \"bogus\", name: \"Orders.reserve\" }]",
        "[{ op: \"tool_call\", name: \"Orders.*.*\" }]",
        "[{ op: \"tool_call\", name: \"Orders.reserve\", action: false }]",
    ] {
        let policy = raw_policy(&format!(
            "  deny: {deny}\n  allow: [{{ op: \"tool_call\", name: \"Orders.reserve\" }}]"
        ));
        let mut events = Vec::new();
        let res = executor.execute_recorded(
            ToolInvocation {
                tool_name: name.into(),
                arguments: HashMap::new(),
                invocation_id: None,
            },
            Some(&policy),
            None,
            "exec",
            "test",
            Some("write"),
            |event| {
                events.push(event.clone());
                Ok(())
            },
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0, "{deny}");
        assert!(
            matches!(res, Err(EngineError::GuardUndecidable { .. })),
            "{deny}"
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].error_code.as_deref(), Some("F455"));
    }
}

#[test]
fn malformed_deny_cannot_fall_through_to_a_lens_grant() {
    for deny in [
        "false",
        "[false]",
        "[{ op: \"lens_call\", name: \"x.test.counted\", id: 1 }]",
    ] {
        let doc = fct_parser::parse_document(&format!(
            "@vars\n  v: \"hello\" |> x.test.counted()\n@policy\n  deny: {deny}\n  allow: [{{ op: \"lens_call\", name: \"x.test.counted\" }}]\n"
        )).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut ctx = ExecutionContext::new_with_mode(1000, ExecutionMode::Exec);
        ctx.lens_registry
            .register(Box::new(CountingLens(
                TrustLevel::Bounded,
                Arc::clone(&calls),
                Some("network"),
            )))
            .unwrap();
        let mut engine = RDagEngine::new();
        engine.build(&doc).unwrap();
        let res = engine.execute(&mut ctx);
        assert_eq!(calls.load(Ordering::Relaxed), 0, "{deny}");
        assert!(
            matches!(res, Err(EngineError::GuardUndecidable { .. })),
            "{deny}"
        );
        assert_eq!(ctx.guard_decisions.len(), 1);
        assert_eq!(ctx.guard_decisions[0].error_code.as_deref(), Some("F455"));
    }
}

#[test]
fn raw_tool_policy_preserves_deny_order_and_lazy_conditions() {
    let executor = ToolExecutor::new();
    let invocation = ToolInvocation {
        tool_name: "Orders.reserve".into(),
        arguments: HashMap::new(),
        invocation_id: None,
    };
    for (deny, code, rule) in [
        (
            r#"{id: "first", op: "tool_call", name: "Orders.*"}, false"#,
            Some("F454"),
            "first",
        ),
        (
            r#"{id: "blocked", op: "tool_call", name: "Orders.*", when: {any: [true, $missing]}}"#,
            Some("F454"),
            "blocked",
        ),
        (
            r#"{id: "eval", op: "tool_call", name: "Orders.*", when: {any: [false, $missing]}}"#,
            Some("F455"),
            "eval",
        ),
        (
            r#"{op: "tool_call", name: "Orders.*", when: {all: [false, $missing]}, unless: $absent}"#,
            None,
            "grant",
        ),
        (
            r#"{op: "tool_call", name: "Orders.*", unless: true}"#,
            None,
            "grant",
        ),
        (
            r#"{op: "tool_call", name: "Orders.*", effect: "read", when: $missing}"#,
            None,
            "grant",
        ),
        (
            r#"{op: "tool_call", name: "Order.*", when: $missing}"#,
            None,
            "grant",
        ),
    ] {
        let policy = raw_policy(&format!(
            "  deny: [{deny}]\n  allow: [{{id: \"grant\", op: \"tool_call\", name: \"Orders.reserve\", effect: \"write\"}}]"
        ));
        let event = executor
            .evaluate_tool_call_guard(
                &invocation,
                Some(&policy),
                None,
                "exec",
                "test",
                Some("write"),
            )
            .unwrap();
        assert_eq!(event.error_code.as_deref(), code, "{deny}");
        assert_eq!(event.policy_rule_id.as_deref(), Some(rule));
        assert_eq!(event.decision == "allowed", code.is_none());
    }
}

struct CountingLens(TrustLevel, Arc<AtomicUsize>, Option<&'static str>);

impl Lens for CountingLens {
    fn signature(&self) -> LensSignature {
        LensSignature {
            name: "x.test.counted".into(),
            input_type: "string".into(),
            output_type: "string".into(),
            trust_level: self.0,
            deterministic: self.0 == TrustLevel::Bounded,
        }
    }

    fn effect_class(&self) -> Option<&'static str> {
        self.2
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
fn extension_registry_rejects_collisions_before_dispatch() {
    use fct_ast::{FacetType, LensSignatureRegistry};
    struct Named(&'static str);
    impl Lens for Named {
        fn signature(&self) -> LensSignature {
            LensSignature {
                name: self.0.into(),
                ..fct_std::TrimLens.signature()
            }
        }
        fn execute(
            &self,
            _: ValueNode,
            _: Vec<ValueNode>,
            _: HashMap<String, ValueNode>,
            _: &LensContext,
        ) -> LensResult<ValueNode> {
            panic!("not a built-in")
        }
    }
    let mut registry = fct_std::LensRegistry::new();
    let mut types = LensSignatureRegistry::with_standard_lenses();
    let signature = |name: &str| {
        fct_ast::LensSignature::new(name.into(), FacetType::Any, FacetType::Any, vec![])
    };
    for name in [
        "trim",
        "bare",
        "x_acme_trim",
        "x.demo",
        "x.h.st.extra",
        "X.a.b",
        "x.9.a",
        "x.a.",
        "x.a.b ",
        "x.fct.llm_call",
    ] {
        assert!(registry.register(Box::new(Named(name))).is_err(), "{name}");
        assert!(types.register(signature(name)).is_err(), "{name}");
    }
    for name in ["x.A.trim", "x.a.trim", "x._demo2.trim"] {
        registry.register(Box::new(Named(name))).unwrap();
        types.register(signature(name)).unwrap();
        assert!(registry.register(Box::new(Named(name))).is_err());
        assert!(types.register(signature(name)).is_err());
    }
    assert_eq!(
        registry
            .get("trim")
            .unwrap()
            .execute(
                ValueNode::String(" ok ".into()),
                vec![],
                HashMap::new(),
                &LensContext::new()
            )
            .unwrap(),
        ValueNode::String("ok".into())
    );
    assert!(types
        .register_all([signature("x.a.first"), signature("trim")])
        .is_err());
    types.register(signature("x.a.first")).unwrap();
}

#[test]
fn qualified_lens_type_policy_and_execution_share_the_exact_registry_name() {
    use fct_ast::{FacetType, LensSignatureRegistry, PrimitiveType};
    for version in [fct_ast::FACET_VERSION, fct_ast::PREVIEW_VERSION] {
        let mut types = LensSignatureRegistry::with_standard_lenses();
        let text = FacetType::Primitive(PrimitiveType::String);
        types
            .register(fct_ast::LensSignature::new(
                "x.test.counted".into(),
                text.clone(),
                text,
                vec![],
            ))
            .unwrap();
        let mut checker = fct_validator::TypeChecker::with_provider(types);
        let source = format!("@meta\n  facet_version: \"{version}\"\n@vars\n  answer: \" ok \" |> x.test.counted() |> trim()\n@policy\n  allow: [{{id: \"permit\", op: \"lens_call\", name: \"x.test.*\", effect: \"network\"}}]\n");
        for (bad, code) in [
            (source.replace("x.test.*", "x.tes.*"), "F452"),
            (source.replace("x.test.*", "x.Test.counted"), "F452"),
            (source.replace("x.test.counted", "x.other.counted"), "F802"),
            (source.replace("\" ok \"", "42"), "F451"),
        ] {
            let doc = fct_parser::parse_document(&bad).unwrap();
            let err = checker.validate(&doc).unwrap_err();
            assert!(err.to_string().starts_with(code), "{bad}: {err}");
        }
        for matcher in ["x.test.*", "x.test.counted"] {
            let doc = fct_parser::parse_document(&source.replace("x.test.*", matcher)).unwrap();
            checker.validate(&doc).unwrap();
            let mut engine = RDagEngine::new();
            engine.build(&doc).unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let mut ctx = counted_context(ExecutionMode::Exec, TrustLevel::Bounded, &calls);
            engine.execute(&mut ctx).unwrap();
            assert_eq!(calls.load(Ordering::Relaxed), 1);
            assert_eq!(
                ctx.get_variable("answer"),
                Some(&ValueNode::String("ok".into()))
            );
            let event = &ctx.guard_decisions[0];
            assert_eq!(event.name, "x.test.counted");
            assert_eq!(event.policy_rule_id.as_deref(), Some("permit"));
            assert_eq!(event.decision, "allowed");
        }
    }
}

#[test]
fn host_catalog_and_policy_follow_the_selected_edition_without_aliases() {
    use fct_ast::{Edition, LensSignatureProvider};
    use fct_std::LensRegistryExt;
    let mut checker = fct_validator::TypeChecker::new();
    let mut adapter = fct_std::LensRegistry::new().into_signature_provider();
    for edition in [
        Edition::Legacy,
        Edition::Preview,
        Edition::Alpha10,
        Edition::Preview,
    ] {
        let preview = edition == Edition::Preview;
        let (name, other) = if preview {
            ("x.fct.llm_call", "llm_call")
        } else {
            ("llm_call", "x.fct.llm_call")
        };
        adapter.select_edition(edition);
        let registry = adapter.inner();
        let mut cli = fct_ast::LensSignatureRegistry::with_standard_lenses();
        cli.select_edition(edition);
        if preview {
            let keys = cli.lens_names();
            assert_eq!(keys.len(), 18);
            assert!(keys.iter().all(|key| registry.get(key).is_some()));
            for local in ["filter", "join", "llm_call", "embedding", "rag_search"] {
                assert!(cli.has_lens(&format!("x.fct.{local}")));
                assert!(!cli.has_lens(local));
            }
            for unsupported in ["reduce", "to_string", "to_number"] {
                assert!(!cli.has_lens(unsupported));
            }
        }
        let names = registry.list_lenses();
        assert_eq!(names.len(), 32);
        assert_eq!(
            names.iter().filter(|key| key.starts_with("x.fct.")).count(),
            if preview { 19 } else { 0 }
        );
        for key in names {
            assert_eq!(registry.get(&key).unwrap().signature().name, key);
            assert_eq!(registry.get_metadata(&key).unwrap().name, key);
            assert_eq!(adapter.get_signature(&key).unwrap().name, key);
        }
        assert!(registry.get(other).is_none());
        assert!(!adapter.has_lens(other));
        let source = format!("@meta\n  facet_version: \"{}\"\n@vars\n  answer: \"test\" |> {name}()\n@policy\n  deny: [{{op: \"lens_call\", name: \"{name}\"}}]\n",edition.version());
        for (bad, code) in [
            (
                source.replace(&format!("{name}()"), &format!("{other}()")),
                "F802",
            ),
            (
                source.replace(&format!("\"{name}\""), &format!("\"{other}\"")),
                "F452",
            ),
        ] {
            let err = checker
                .validate(&fct_parser::parse_document(&bad).unwrap())
                .unwrap_err();
            assert!(err.to_string().starts_with(code), "{bad}: {err}");
        }
        let doc = fct_parser::parse_document(&source).unwrap();
        checker.validate(&doc).unwrap();
        let mut ctx = ExecutionContext::new_with_mode(100, ExecutionMode::Exec);
        let err = argument_engine(&source).execute(&mut ctx).unwrap_err();
        assert!(err.to_string().contains("F454"));
        assert_eq!(ctx.guard_decisions[0].name, name);
        assert_eq!(ctx.guard_decisions[0].decision, "denied");
        assert!(ctx.lens_cache.is_empty());
    }
}

#[test]
fn external_lenses_require_a_valid_effect_before_first_use() {
    let engine = argument_engine("@vars\n  value: \"ok\" |> x.test.counted()\n@policy\n  allow: [{op: \"lens_call\", name: \"x.test.counted\"}]\n");
    for level in [TrustLevel::Bounded, TrustLevel::Volatile] {
        for effect in [
            None,
            Some(""),
            Some("custom"),
            Some("x.bad-host.put"),
            Some("x.store"),
            Some("x.store.put.extra"),
            Some("x.store.put"),
        ] {
            let mut ctx = ExecutionContext::new_with_mode(1000, ExecutionMode::Exec);
            let calls = Arc::new(AtomicUsize::new(0));
            ctx.lens_registry
                .register(Box::new(CountingLens(level, Arc::clone(&calls), effect)))
                .unwrap();
            let result = engine.execute(&mut ctx);
            if effect == Some("x.store.put") {
                result.unwrap();
                assert_eq!(calls.load(Ordering::Relaxed), 1);
                assert_eq!(ctx.guard_decisions.len(), 1);
                assert_eq!(ctx.guard_decisions[0].effect_class.as_deref(), effect);
            } else {
                assert!(
                    result.unwrap_err().to_string().contains("F456"),
                    "{effect:?}"
                );
                assert_eq!(calls.load(Ordering::Relaxed), 0);
                assert!(ctx.guard_decisions.is_empty());
            }
        }
    }
}

#[test]
fn pure_lens_modes_never_dispatch_and_record_volatile_denials() {
    use sha2::{Digest, Sha256};
    let doc = fct_parser::parse_document(
        r#"@vars
  answer: "hello" |> x.test.counted()
@policy
  allow: [{ op: "lens_call", name: "x.test.counted", effect: "network" }]
"#,
    )
    .unwrap();
    let mut engine = RDagEngine::new();
    engine.build(&doc).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    for (level, hit) in [
        (TrustLevel::Bounded, false),
        (TrustLevel::Bounded, true),
        (TrustLevel::Volatile, true),
    ] {
        let mut ctx = ExecutionContext::new_with_mode(1_000, ExecutionMode::Pure);
        ctx.lens_registry
            .register(Box::new(CountingLens(
                level,
                Arc::clone(&calls),
                Some("network"),
            )))
            .unwrap();
        let input = serde_json::json!({
            "lens":{"name":"x.test.counted","version":"1"}, "input":"hello","args":[],"named_args":{},
            "facet_version":"2.1.3","host_profile_id":ctx.host_profile_id,
        });
        let key = format!("{:x}", Sha256::digest(serde_json::to_vec(&input).unwrap()));
        if hit {
            ctx.set_lens_cache_entry(key.clone(), ValueNode::String("cached".into()));
        }
        let result = engine.execute(&mut ctx);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        if level == TrustLevel::Volatile {
            assert!(result.unwrap_err().to_string().contains("F801"));
            assert_eq!(ctx.guard_decisions.len(), 1);
            let event = &ctx.guard_decisions[0];
            assert_eq!(event.op, "lens_call");
            assert_eq!(event.name, "x.test.counted");
            assert_eq!(event.decision, "denied");
            assert_eq!(event.mode, "pure");
            assert_eq!(event.effect_class.as_deref(), Some("network"));
            assert_eq!(event.seq, 1);
            assert_eq!(event.input_hash, format!("sha256:{key}"));
            assert_eq!(event.error_code.as_deref(), Some("F801"));
        } else if hit {
            result.unwrap();
            assert_eq!(ctx.variables["answer"], ValueNode::String("cached".into()));
        } else {
            assert!(result.unwrap_err().to_string().contains("F803"));
        }
    }
}

fn counted_context(
    mode: ExecutionMode,
    level: TrustLevel,
    calls: &Arc<AtomicUsize>,
) -> ExecutionContext {
    let mut ctx = ExecutionContext::new_with_mode(1_000, mode);
    ctx.lens_registry
        .register(Box::new(CountingLens(
            level,
            Arc::clone(calls),
            Some("network"),
        )))
        .unwrap();
    ctx
}

fn argument_engine(source: &str) -> RDagEngine {
    let doc = fct_parser::parse_document(source).unwrap();
    let mut engine = RDagEngine::new();
    engine.build(&doc).unwrap();
    engine
}

#[test]
fn edition_isolates_lens_cache_and_guard_input_even_for_identical_values() {
    use sha2::{Digest, Sha256};
    let source = r#"@vars
  answer: "hello" |> x.test.counted()
@policy
  allow: [{ op: "lens_call", name: "x.test.counted", effect: "network" }]
"#;
    let calls = Arc::new(AtomicUsize::new(0));
    let mut old = counted_context(ExecutionMode::Exec, TrustLevel::Bounded, &calls);
    argument_engine(source).execute(&mut old).unwrap();
    for (i, edition) in [
        "2.2.0-alpha.1",
        "2.2.0-alpha.2",
        "2.2.0-alpha.3",
        "2.2.0-alpha.4",
        "2.2.0-alpha.5",
        "2.2.0-alpha.6",
        "2.2.0-alpha.7",
        "2.2.0-alpha.8",
        "2.2.0-alpha.9",
        "2.2.0-alpha.10",
        "2.2.0-alpha.11",
    ]
    .iter()
    .enumerate()
    {
        let active = argument_engine(&format!("@meta\n  facet_version: \"{edition}\"\n{source}"));
        let mut pure = counted_context(ExecutionMode::Pure, TrustLevel::Bounded, &calls);
        pure.lens_cache = old.lens_cache.clone();
        assert!(active
            .execute(&mut pure)
            .unwrap_err()
            .to_string()
            .contains("F803"));
        assert_eq!(calls.load(Ordering::SeqCst), i + 1);
        let mut new = counted_context(ExecutionMode::Exec, TrustLevel::Bounded, &calls);
        active.execute(&mut new).unwrap();
        let input = serde_json::json!({
            "lens":{"name":"x.test.counted","version":"1"}, "input":"hello","args":[],"named_args":{},
            "facet_version":edition,"host_profile_id":new.host_profile_id,
        });
        let key = format!("{:x}", Sha256::digest(serde_json::to_vec(&input).unwrap()));
        assert!(new.lens_cache.contains_key(&key));
        assert_eq!(new.guard_decisions[0].input_hash, format!("sha256:{key}"));
        assert_ne!(
            old.guard_decisions[0].input_hash,
            new.guard_decisions[0].input_hash
        );
        assert_eq!(calls.load(Ordering::SeqCst), i + 2);
        old = new;
    }
}

#[test]
fn denied_outer_lens_never_evaluates_an_allowed_bounded_argument() {
    for arg in [
        r#""inner" |> x.test.counted()"#,
        r#"key=[{nested: "inner" |> x.test.counted()}]"#,
    ] {
        let engine = argument_engine(&format!(
            r#"@vars
  answer: "hello" |> llm_call({arg})
@policy
  allow: [{{ op: "lens_call", name: "x.test.counted", effect: "network" }}]
"#
        ));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut ctx = counted_context(ExecutionMode::Exec, TrustLevel::Bounded, &calls);
        let result = engine.execute(&mut ctx);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(matches!(result, Err(EngineError::PolicyDenied { .. })));
        assert!(ctx.lens_cache.is_empty());
        assert_eq!(ctx.guard_decisions.len(), 1);
        let decision = &ctx.guard_decisions[0];
        assert_eq!(decision.name, "llm_call");
        assert_eq!(decision.decision, "denied");
        assert_eq!(decision.error_code.as_deref(), Some("F454"));
    }
}

#[test]
fn guarded_arguments_use_materialized_values_for_hash_cache_and_gas() {
    // RFC 0006: independent digests computed in facet-standard.
    let alpha = "ce7954ee8997271918e8231b5a7145399e7c1b56732521cd8e2bf64416e81ac8";
    let beta = "58b91ea835dc2aec688fe6219b52fdd40c5cef6546f0c2c43350757985780edf";
    let engine = argument_engine(
        r#"@vars
  answer: "hello" |> x.test.counted($query |> trim(), tags=[{name: $query |> trim()}])
  query: @input(type="string")
@policy
  allow: [{op: "lens_call", name: "x.test.counted", effect: "network"}]
"#,
    );
    let calls = Arc::new(AtomicUsize::new(0));
    for (query, key) in [(" alpha ", alpha), ("alpha", alpha), ("beta", beta)] {
        let mut ctx = counted_context(ExecutionMode::Exec, TrustLevel::Bounded, &calls);
        ctx.set_input("query".into(), ValueNode::String(query.into()));
        engine.execute(&mut ctx).unwrap();
        assert_eq!(ctx.gas.consumed, 5);
        assert_eq!(ctx.guard_decisions.len(), 1);
        assert_eq!(ctx.guard_decisions[0].input_hash, format!("sha256:{key}"));
        assert_eq!(ctx.guard_decisions[0].decision, "allowed");
        assert!(ctx.lens_cache.contains_key(key));
    }
    for (query, limit, error) in [
        ("alpha", 5, None),
        ("beta", 5, Some("F803")),
        (" alpha ", 4, Some("F902")),
    ] {
        let mut ctx = counted_context(ExecutionMode::Pure, TrustLevel::Bounded, &calls);
        ctx.set_input("query".into(), ValueNode::String(query.into()));
        ctx.set_lens_cache_entry(alpha.into(), ValueNode::String("cached".into()));
        ctx.gas.limit = limit;
        let result = engine.execute(&mut ctx);
        if let Some(code) = error {
            assert!(result.unwrap_err().to_string().contains(code));
            assert!(!ctx.variables.contains_key("answer"));
        } else {
            result.unwrap();
            assert_eq!(ctx.variables["answer"], ValueNode::String("cached".into()));
            assert_eq!(ctx.gas.consumed, 5);
        }
        assert!(ctx.guard_decisions.is_empty());
    }
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[test]
fn variable_argument_does_not_alias_a_different_pure_cache_entry() {
    let engine = argument_engine(
        r#"@vars
  value: @input(type="string")
  result: "hello" |> x.test.counted(name=$value)
@policy
  allow: [{op: "lens_call", name: "x.test.counted"}]
"#,
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let mut exec = counted_context(ExecutionMode::Exec, TrustLevel::Bounded, &calls);
    exec.set_input("value".into(), ValueNode::String("first".into()));
    engine.execute(&mut exec).unwrap();
    let mut pure = counted_context(ExecutionMode::Pure, TrustLevel::Bounded, &calls);
    pure.lens_cache = exec.lens_cache;
    pure.set_input("value".into(), ValueNode::String("second".into()));
    assert!(engine
        .execute(&mut pure)
        .unwrap_err()
        .to_string()
        .contains("F803"));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn nested_calls_have_independent_permissions_and_pure_mode_checks() {
    for (mode, level, grant, failure) in [
        (ExecutionMode::Pure, TrustLevel::Bounded, true, Some("F803")),
        (
            ExecutionMode::Pure,
            TrustLevel::Volatile,
            true,
            Some("F801"),
        ),
        (
            ExecutionMode::Exec,
            TrustLevel::Bounded,
            false,
            Some("F454"),
        ),
        (ExecutionMode::Exec, TrustLevel::Bounded, true, None),
    ] {
        let outer = if mode == ExecutionMode::Pure {
            "default"
        } else {
            "llm_call"
        };
        let allow = if grant {
            r#", {op:"lens_call", name:"x.test.counted"}"#
        } else {
            ""
        };
        let engine = argument_engine(&format!(
            r#"@vars
  result: "hello" |> {outer}("inner" |> x.test.counted())
@policy
  allow: [{{op:"lens_call", name:"llm_call"}}{allow}]
"#
        ));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut ctx = counted_context(mode, level, &calls);
        let result = engine.execute(&mut ctx);
        if let Some(code) = failure {
            assert!(result.unwrap_err().to_string().contains(code));
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            assert!(ctx.lens_cache.is_empty());
            assert!(!ctx.variables.contains_key("result"));
            if code != "F803" {
                assert_eq!(ctx.guard_decisions[0].name, "x.test.counted");
                assert_eq!(ctx.guard_decisions[0].error_code.as_deref(), Some(code));
            }
        } else {
            result.unwrap();
            assert_eq!(calls.load(Ordering::Relaxed), 1);
            assert_eq!(ctx.guard_decisions.len(), 2);
            assert_eq!(ctx.guard_decisions[0].name, "x.test.counted");
            assert_eq!(ctx.guard_decisions[1].name, "llm_call");
            assert!(
                matches!(&ctx.variables["result"], ValueNode::String(s) if s.contains("'inner'"))
            );
        }
    }
}

#[test]
fn layout_has_no_unguarded_route_into_bounded_lenses() {
    use fct_ast::{BodyNode, FacetNode};
    use fct_engine::{Section, TokenBoxModel};
    let calls = Arc::new(AtomicUsize::new(0));
    for mode in [ExecutionMode::Pure, ExecutionMode::Exec] {
        let ctx = counted_context(mode, TrustLevel::Bounded, &calls);
        let model = TokenBoxModel::new(4);
        for (source, allowed) in [
            ("x.test.counted()", false),
            (r#"default(value="x" |> x.test.counted())"#, false),
            (r#"replace(" X " |> trim(), "")"#, true),
        ] {
            let doc = fct_parser::parse_document(&format!("@vars\n  compress: \"\" |> {source}\n"))
                .unwrap();
            let FacetNode::Vars(block) = &doc.blocks[0] else {
                panic!("vars")
            };
            let BodyNode::KeyValue(kv) = &block.body[0] else {
                panic!("strategy")
            };
            let ValueNode::Pipeline(strategy) = &kv.value else {
                panic!("pipeline")
            };
            let section = Section::from_content(
                "user#1".into(),
                ValueNode::String("aXbcX".into()),
                model.tokenizer(),
            )
            .with_strategy(strategy.clone());
            let result = section.apply_compression(&ctx.lens_registry, model.tokenizer(), mode);
            assert_eq!(calls.load(Ordering::Relaxed), 0, "{source} {mode:?}");
            if allowed {
                assert_eq!(result.unwrap(), (ValueNode::String("abc".into()), 3));
            } else {
                assert!(result.unwrap_err().to_string().contains("F801"));
            }
        }
    }
}

#[test]
fn lens_guard_requires_a_name_and_evaluates_only_active_conditions() {
    for (rule, code) in [
        ("", Some("F455")),
        (r#", name: "x.test.counted", when: $absent"#, Some("F455")),
        (
            r#", name: "x.test.counted", when: {all: [false, $absent]}"#,
            Some("F454"),
        ),
        (
            r#", name: "x.test.counted", when: {any: [true, $absent]}, unless: false"#,
            None,
        ),
        (r#", name: "x.test.counted", unless: true"#, Some("F454")),
        (
            r#", name: "x.test.counted", unless: {all: [false, $absent]}"#,
            None,
        ),
        (r#", name: "x.test.counted", effect: "read""#, Some("F454")),
    ] {
        let doc = fct_parser::parse_document(&format!(
            "@vars\n  answer: \"hello\" |> x.test.counted()\n@policy\n  allow: [{{op: \"lens_call\"{rule}}}]\n"
        )).unwrap();
        let mut engine = RDagEngine::new();
        engine.build(&doc).unwrap();
        let mut ctx = ExecutionContext::new_with_mode(1000, ExecutionMode::Exec);
        let calls = Arc::new(AtomicUsize::new(0));
        ctx.lens_registry
            .register(Box::new(CountingLens(
                TrustLevel::Bounded,
                Arc::clone(&calls),
                Some("network"),
            )))
            .unwrap();
        let result = engine.execute(&mut ctx);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            usize::from(code.is_none()),
            "{rule}"
        );
        assert_eq!(ctx.guard_decisions.len(), 1);
        let event = &ctx.guard_decisions[0];
        assert_eq!(event.effect_class.as_deref(), Some("network"));
        assert_eq!(event.error_code.as_deref(), code);
        if let Some(code) = code {
            assert!(result.unwrap_err().to_string().contains(code));
            assert_eq!(event.decision, "denied");
        } else {
            result.unwrap();
            assert_eq!(event.decision, "allowed");
        }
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
                r#"allow: [{ op: "lens_call", name: "x.test.counted", effect: "network" }]"#,
                true,
            ),
        ] {
            let doc = fct_parser::parse_document(&format!(
                "@vars\n  answer: \"hello\" |> x.test.counted()\n@policy\n  {policy}\n"
            ))
            .unwrap();
            let mut engine = RDagEngine::new();
            engine.build(&doc).unwrap();
            let mut ctx = ExecutionContext::new_with_mode(1_000, ExecutionMode::Exec);
            let calls = Arc::new(AtomicUsize::new(0));
            ctx.lens_registry
                .register(Box::new(CountingLens(
                    level,
                    Arc::clone(&calls),
                    Some("network"),
                )))
                .unwrap();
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
