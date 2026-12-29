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
