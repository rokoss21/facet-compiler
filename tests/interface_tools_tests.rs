use fct_ast::{
    FacetDocument, FacetNode, FunctionSignature, InterfaceNode, Parameter, Span, TypeNode,
    ValueNode,
};
use fct_engine::{Section, TokenBoxModel};
use fct_parser::{compute_document_hash, parse_document};
use fct_render::{RenderContext, Renderer};
use fct_std::LensRegistry;
use fct_validator::TypeChecker;

fn validate(source: &str) -> Result<fct_ast::FacetDocument, String> {
    let doc = parse_document(source)?;
    let mut checker = TypeChecker::new();
    checker.validate(&doc).map_err(|e| e.to_string())?;
    Ok(doc)
}

#[test]
fn typed_tool_values_are_finite_and_match_exactly_one_union_branch() {
    use fct_ast::{OrderedMap, ScalarValue};
    use fct_validator::validate_tool_result;
    let doc = validate(
        r#"@interface Demo
  fn vector() -> embedding<size=2> (effect="read")
  fn mixed() -> bool | string (effect="read")
  fn data() -> any (effect="read")
"#,
    )
    .unwrap();
    let FacetNode::Interface(api) = &doc.blocks[0] else {
        panic!("expected interface")
    };
    let int = ValueNode::Scalar(ScalarValue::Int(1));
    let float = ValueNode::Scalar(ScalarValue::Float(2.5));
    let nan = ValueNode::Scalar(ScalarValue::Float(f64::NAN));
    let vector = &api.functions[0];
    assert!(validate_tool_result(vector, &ValueNode::List(vec![int.clone(), float])).is_ok());
    assert!(validate_tool_result(vector, &ValueNode::List(vec![int.clone()])).is_err());
    assert!(
        validate_tool_result(vector, &ValueNode::List(vec![int.clone(), nan.clone()])).is_err()
    );
    let union = &api.functions[1];
    assert!(validate_tool_result(union, &ValueNode::String("yes".into())).is_ok());
    assert!(validate_tool_result(union, &int).is_err());
    let mut ambiguous = union.clone();
    ambiguous.return_type = TypeNode::Union(vec![
        TypeNode::Primitive("int".into()),
        TypeNode::Primitive("any".into()),
    ]);
    assert!(validate_tool_result(&ambiguous, &int).is_err());
    let any = &api.functions[2];
    let secret = ValueNode::Map(OrderedMap::from([("secret".into(), nan)]));
    assert!(validate_tool_result(any, &secret).is_err());
    for i in [-9_007_199_254_740_991_i64, 9_007_199_254_740_991] {
        assert!(validate_tool_result(any, &ValueNode::Scalar(ScalarValue::Int(i))).is_ok());
    }
    for i in [i64::MIN, i64::MAX] {
        assert!(validate_tool_result(any, &ValueNode::Scalar(ScalarValue::Int(i))).is_err());
    }
}

#[test]
fn validator_rejects_unknown_system_tool_reference() {
    let source = r#"
@interface WeatherAPI
  fn get(city: string) -> string (effect="read")

@system
  tools: [$MissingAPI]
  content: "x"
"#;
    let err = validate(source).unwrap_err();
    assert!(err.contains("F452"), "expected F452, got: {}", err);
}

#[test]
fn validator_rejects_duplicate_interface_names() {
    let source = r#"
@interface WeatherAPI
  fn get(city: string) -> string (effect="read")

@interface WeatherAPI
  fn get2(city: string) -> string (effect="read")
"#;
    let err = validate(source).unwrap_err();
    assert!(err.contains("F452"), "expected F452, got: {}", err);
}

#[test]
fn validator_rejects_duplicate_function_names_within_interface() {
    let source = r#"
@interface WeatherAPI
  fn get(city: string) -> string (effect="read")
  fn get(city: string) -> string (effect="read")
"#;
    let err = validate(source).unwrap_err();
    assert!(err.contains("F452"), "expected F452, got: {}", err);
}

#[test]
fn validator_rejects_missing_function_effect() {
    let source = r#"
@interface WeatherAPI
  fn get(city: string) -> string
"#;
    let err = validate(source).unwrap_err();
    assert!(err.contains("F456"), "expected F456, got: {}", err);
}

#[test]
fn validator_rejects_invalid_function_effect() {
    let source = r#"
@interface WeatherAPI
  fn get(city: string) -> string (effect="unknown")
"#;
    let err = validate(source).unwrap_err();
    assert!(err.contains("F456"), "expected F456, got: {}", err);
}

#[test]
fn validator_accepts_namespaced_effect_class() {
    let source = r#"
@interface WeatherAPI
  fn get(city: string) -> string (effect="x.acme.custom")
"#;
    let result = validate(source);
    assert!(
        result.is_ok(),
        "expected valid namespaced effect, got {:?}",
        result
    );
}

#[test]
fn validator_rejects_unmappable_interface_primitive_type() {
    let source = r#"
@interface WeatherAPI
  fn get(city: custom) -> string (effect="read")
"#;
    let err = validate(source).unwrap_err();
    assert!(err.contains("F452"), "expected F452, got: {}", err);
}

#[test]
fn validator_rejects_unmappable_interface_image_type() {
    let span = Span {
        start: 0,
        end: 0,
        line: 1,
        column: 1,
    };
    let doc = FacetDocument {
        blocks: vec![FacetNode::Interface(InterfaceNode {
            name: "VisionAPI".to_string(),
            functions: vec![FunctionSignature {
                name: "describe".to_string(),
                params: vec![Parameter {
                    name: "image".to_string(),
                    type_node: TypeNode::Image {
                        max_dim: Some(1024),
                        format: Some("jpeg".to_string()),
                    },
                    span: span.clone(),
                }],
                return_type: TypeNode::Primitive("string".to_string()),
                effect: Some("read".to_string()),
                span: span.clone(),
            }],
            span: span.clone(),
        })],
        span,
    };

    let mut checker = TypeChecker::new();
    let err = checker.validate(&doc).unwrap_err().to_string();
    assert!(err.contains("F452"), "expected F452, got: {}", err);
}

#[test]
fn visibility_decisions_bind_operation_and_render_context() {
    let doc = validate(
        r#"@interface Orders
  fn reserve() -> string (effect="write")
@system
  tools: [$Orders]
  content: "x"
@policy
  deny: [{id: "hidden", op: "tool_expose", name: "Orders.reserve", effect: "write"}]
"#,
    )
    .unwrap();
    let section = Section::new("system#1".into(), ValueNode::String("x".into()), 1);
    let allocation = TokenBoxModel::new(100)
        .allocate(vec![section], &LensRegistry::new())
        .unwrap();
    for mode in ["pure", "exec"] {
        let context = RenderContext {
            profile: Some("hypervisor".into()),
            mode: Some(mode.into()),
            host_profile_id: Some("test.host.v1".into()),
            ..Default::default()
        };
        let out = Renderer::new()
            .render_with_trace(&doc, &allocation, context)
            .unwrap();
        assert_eq!(out.payload.metadata.profile, "hypervisor");
        assert_eq!(out.payload.metadata.mode, mode);
        assert_eq!(out.payload.messages.len(), 1);
        assert!(out.payload.tools.is_empty());
        let [message, tool] = out.guard_decisions.as_slice() else {
            panic!("expected one message and one tool decision")
        };
        assert_eq!(message.op, "message_emit");
        assert_eq!(message.name, "system#1");
        assert_eq!(message.effect_class, None);
        assert_eq!(message.mode, mode);
        assert_eq!(message.decision, "allowed");
        assert_eq!(tool.op, "tool_expose");
        assert_eq!(tool.name, "Orders.reserve");
        assert_eq!(tool.effect_class.as_deref(), Some("write"));
        assert_eq!(tool.mode, mode);
        assert_eq!(tool.decision, "denied");
        assert_eq!(tool.policy_rule_id.as_deref(), Some("hidden"));
    }
}

#[test]
fn core_renderer_omits_denied_schemas_and_descriptors_without_enabling_interfaces() {
    let source = r#"@meta
  facet_version: "2.2.0-alpha.12"
@interface Tasks
  fn get() -> string (effect="read")
@system
  tools: [$Tasks]
  content: "check"
"#;
    let doc = validate(source).unwrap();
    let allocation = TokenBoxModel::new(100)
        .allocate(
            vec![Section::new(
                "system#1".into(),
                ValueNode::String("check".into()),
                5,
            )],
            &LensRegistry::new(),
        )
        .unwrap();
    for profile in ["core", "hypervisor"] {
        let result = Renderer::new()
            .render_with_trace(
                &doc,
                &allocation,
                RenderContext {
                    profile: Some(profile.into()),
                    mode: Some("pure".into()),
                    policy_hash: Some("stale".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(result.payload.metadata.policy_hash.is_none());
        assert!(result.payload.tools.is_empty() && result.tool_contracts.is_empty());
        assert_eq!(result.guard_decisions[1].decision, "denied");
        assert_eq!(
            result.guard_decisions[1].error_code.as_deref(),
            Some("F454")
        );
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.facet"), source).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(dir.path())
        .args(["core", "--input", "main.facet"])
        .output()
        .unwrap();
    assert!(!out.status.success() && out.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&out.stderr);
    assert!(
        diagnostic
            .trim_start_matches("Error: ")
            .starts_with("F801:"),
        "{diagnostic}"
    );
    assert!(!dir.path().join("execution.json").exists());
}

#[test]
fn invalid_visibility_context_fails_closed_before_emission() {
    let message = validate("@user\n  content: \"x\"\n").unwrap();
    let tool = validate("@interface Orders\n  fn get() -> string (effect=\"read\")\n").unwrap();
    let section = Section::new("user#1".into(), ValueNode::String("x".into()), 1);
    for (doc, sections, expected) in [
        (message, vec![section], "user#1"),
        (tool, vec![], "Orders.get"),
    ] {
        let allocation = TokenBoxModel::new(100)
            .allocate(sections, &LensRegistry::new())
            .unwrap();
        for (profile, mode) in [("test.host.v1", "exec"), ("hypervisor", "EXEC")] {
            let context = RenderContext {
                profile: Some(profile.into()),
                mode: Some(mode.into()),
                ..Default::default()
            };
            let error = Renderer::new()
                .render_with_trace(&doc, &allocation, context)
                .unwrap_err();
            assert!(
                matches!(error, fct_render::RenderError::GuardUndecidable { name } if name == expected)
            );
        }
    }
}

#[test]
fn renderer_emits_only_system_referenced_tools() {
    let source = r#"
@interface WeatherAPI
  fn get(city: string) -> string (effect="read")

@interface PaymentAPI
  fn charge(amount: int) -> string (effect="payment")

@system
  tools: [$PaymentAPI]
  content: "x"
"#;

    let doc = validate(source).expect("document should validate");

    let mut sections = Vec::new();
    for block in &doc.blocks {
        if let FacetNode::System(system) = block {
            let content = system
                .body
                .iter()
                .find_map(|entry| match entry {
                    fct_ast::BodyNode::KeyValue(kv) if kv.key == "content" => {
                        Some(kv.value.clone())
                    }
                    _ => None,
                })
                .unwrap_or(ValueNode::String("system".to_string()));

            sections.push(Section::new("system".to_string(), content, 10));
        }
    }

    let box_model = TokenBoxModel::new(1000);
    let allocation = box_model
        .allocate(sections, &LensRegistry::new())
        .expect("allocation should succeed");
    let payload = Renderer::new()
        .render_with_context(
            &doc,
            &allocation,
            RenderContext {
                document_hash: Some(compute_document_hash(source)),
                policy_hash: None,
                profile: Some("hypervisor".to_string()),
                mode: Some("exec".to_string()),
                host_profile_id: Some("local.default.v1".to_string()),
                budget_units: Some(1000),
                target_provider_id: Some("test-provider".to_string()),
                computed_vars: None,
            },
        )
        .expect("render should succeed");

    let names: Vec<String> = payload.tools.iter().map(|t| t.name.clone()).collect();
    // §18.1 / §16.2.6: the canonical tool name is the same `Interface.fn` string
    // policy rules match on, not the bare function name.
    assert_eq!(names, vec!["PaymentAPI.charge".to_string()]);
}
