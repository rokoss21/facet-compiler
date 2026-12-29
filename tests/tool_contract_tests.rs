//! RFC 0002 draft, pinned separately from the FACET 2.1.3 request.
use fct_ast::{FacetNode, FunctionSignature, TypeNode};
use fct_engine::{ToolDefinition, ToolExecutor};
use fct_parser::parse_document;
use fct_validator::{ToolContract, TypeChecker};
use serde_json::{json, Value};

fn vectors() -> Value {
    serde_json::from_str(include_str!("fixtures/typed_operations.json")).unwrap()
}

fn signature(source: &str) -> FunctionSignature {
    let doc = parse_document(source).unwrap();
    let FacetNode::Interface(api) = &doc.blocks[0] else {
        panic!("expected interface")
    };
    api.functions[0].clone()
}

#[test]
fn invalid_interface_names_and_duplicate_parameters_are_not_registrable() {
    let fixture = vectors();
    let sig = signature(fixture["source"].as_str().unwrap());
    for interface in ["", "Inventory.", "a-b", "two words", "2nd", "caf\u{e9}"] {
        let error = ToolContract::from_signature(interface, &sig).unwrap_err();
        assert!(error.to_string().contains("F452"), "{interface}: {error}");
    }
    let source = "@interface Store\n  fn put(x: int, x: bool) -> string (effect=\"write\")\n";
    let doc = parse_document(source).unwrap();
    let error = TypeChecker::new().validate(&doc).unwrap_err();
    assert!(error.to_string().contains("F452"));
    assert!(ToolContract::from_signature("Store", &signature(source)).is_err());
}

#[test]
fn unsupported_types_never_become_string_or_complex_schemas() {
    for ty in vectors()["unsupported"].as_array().unwrap() {
        let ty = ty.as_str().unwrap();
        for (param, result) in [(ty, "string"), ("string", ty)] {
            let source = format!(
                "@interface Inventory\n  fn read(x: {param}) -> {result} (effect=\"read\")\n"
            );
            let doc = parse_document(&source).unwrap();
            let reason = TypeChecker::new().validate(&doc).unwrap_err().to_string();
            assert!(reason.contains("F452"), "{ty}: {reason}");
            let sig = signature(&source);
            let node = if param == ty {
                &sig.params[0].type_node
            } else {
                &sig.return_type
            };
            assert!(fct_render::type_node_to_json_schema(node)
                .unwrap_err()
                .to_string()
                .contains("F452"));
        }
    }
    assert!(fct_render::type_node_to_json_schema(&TypeNode::Union(vec![])).is_err());
}

#[test]
fn registration_rejects_mismatched_schemas_without_mutating_the_registry() {
    let fixture = vectors();
    let signature = signature(fixture["source"].as_str().unwrap());
    let descriptor = &fixture["descriptor"];
    let definition = ToolDefinition {
        name: "Inventory.reserve".into(),
        description: String::new(),
        input_schema: descriptor["input_schema"].clone(),
        output_schema: Some(descriptor["output_schema"].clone()),
    };
    let mut executor = ToolExecutor::new();
    for field in ["input", "output", "missing", "open", "order", "name"] {
        let mut bad = definition.clone();
        match field {
            "input" => bad.input_schema = json!({"type":"object"}),
            "output" => bad.output_schema = Some(json!({"type":"boolean"})),
            "missing" => bad.output_schema = None,
            "open" => bad.input_schema["additionalProperties"] = json!(true),
            "order" => bad.input_schema["required"] = json!(["batch", "sku"]),
            _ => bad.name = ".reserve".into(),
        }
        let err = executor
            .register_interface_tool(bad, &signature)
            .unwrap_err();
        assert!(err.to_string().contains("F452"), "{field}: {err}");
        assert!(executor.list_tools().is_empty());
    }
    executor
        .register_interface_tool(definition, &signature)
        .unwrap();
}

#[test]
fn params_return_descriptor_parity() {
    let fixture = vectors();
    let source = fixture["source"].as_str().unwrap();
    let doc = parse_document(&format!("{source}@interface Internal\n  fn hidden() -> string (effect=\"read\")\n@policy\n  deny: [{{ op: \"tool_expose\", name: \"Internal.hidden\" }}]\n")).unwrap();
    TypeChecker::new().validate(&doc).unwrap();
    let allocation = fct_engine::TokenBoxModel::new(256)
        .allocate(vec![], &fct_std::LensRegistry::new())
        .unwrap();
    let rendered = fct_render::Renderer::new()
        .render_with_trace(&doc, &allocation, fct_render::RenderContext::default())
        .unwrap();
    assert_eq!(rendered.payload.tools.len(), 1);
    assert_eq!(rendered.tool_contracts.len(), 1);
    assert!(rendered
        .guard_decisions
        .iter()
        .any(|event| event.name == "Internal.hidden" && event.decision == "denied"));
    let tool = &rendered.payload.tools[0];
    let contract = rendered.tool_contracts.into_iter().next().unwrap();
    assert_eq!(
        serde_json::to_value(&contract).unwrap(),
        fixture["descriptor"]
    );
    assert_eq!(contract.schema_hash().unwrap(), fixture["schema_hash"]);
    assert_eq!(tool.name, contract.name());
    let mut wire = contract.input_schema().clone();
    assert_eq!(
        wire.as_object_mut().unwrap().remove("additionalProperties"),
        Some(json!(false))
    );
    assert_eq!(serde_json::to_value(&tool.parameters).unwrap(), wire);
    let mut executor = ToolExecutor::new();
    executor
        .register_contract(contract, tool.description.clone())
        .unwrap();
    assert!(executor.contract("Internal.hidden").is_none());
    let bound = executor.contract(&tool.name).unwrap();
    let def = executor.get_tool(&tool.name).unwrap();
    assert_eq!(bound.schema_hash().unwrap(), fixture["schema_hash"]);
    assert_eq!(&def.input_schema, bound.input_schema());
    assert_eq!(def.output_schema.as_ref(), Some(bound.output_schema()));
    let FacetNode::Interface(resolved) = &doc.blocks[0] else {
        panic!("expected interface");
    };
    assert_eq!(bound.signature(), &resolved.functions[0]);
}

#[test]
fn hash_binds_effect_name_parameter_order_and_output_not_source_spans() {
    let fixture = vectors();
    let source = fixture["source"].as_str().unwrap();
    let digest = |sig: &FunctionSignature| {
        ToolContract::from_signature("Inventory", sig)
            .unwrap()
            .schema_hash()
            .unwrap()
    };
    let original = signature(source);
    let expected = digest(&original);
    assert_eq!(expected, digest(&signature(&format!("\n{source}"))));
    for field in ["name", "effect", "order", "param", "result"] {
        let mut changed = original.clone();
        match field {
            "name" => changed.name = "cancel".into(),
            "effect" => changed.effect = Some("read".into()),
            "order" => changed.params.swap(0, 1),
            "param" => changed.params[0].type_node = TypeNode::Primitive("int".into()),
            _ => changed.return_type = TypeNode::Primitive("string".into()),
        }
        assert_ne!(digest(&changed), expected, "{field}");
    }
}

#[test]
fn overlapping_unions_preserve_request_mapping_but_never_reach_dispatch() {
    for ty in vectors()["ambiguous"].as_array().unwrap() {
        let ty = ty.as_str().unwrap();
        for (param, result) in [(format!("list<{ty}>"), "string"), ("string".to_owned(), ty)] {
            let source =
                format!("@interface V\n  fn check(x: {param}) -> {result} (effect=\"read\")\n");
            let doc = parse_document(&source).unwrap();
            TypeChecker::new().validate(&doc).unwrap();
            let sig = signature(&source);
            let contract = ToolContract::from_signature("V", &sig).unwrap();
            assert!(
                contract.output_schema().get("oneOf").is_some()
                    || contract
                        .input_schema()
                        .pointer("/properties/x/items/oneOf")
                        .is_some()
            );
            let mut executor = ToolExecutor::new();
            let err = executor
                .register_contract(contract, String::new())
                .unwrap_err();
            assert!(err.to_string().contains("F452"), "{ty}: {err}");
            assert!(executor.get_tool("V.check").is_none());
            assert!(executor.contract("V.check").is_none());
        }
    }
}

#[test]
fn media_return_attributes_are_not_treated_as_media_constraints() {
    for ty in [
        "image",
        "audio",
        "image(format=png)",
        "audio(max_duration=3)",
    ] {
        let source = format!("@interface Files\n  fn load() -> {ty} (effect=\"filesystem\")\n");
        assert_eq!(signature(&source).effect.as_deref(), Some("filesystem"));
        let missing = source.replace(" (effect=\"filesystem\")", "");
        let err = TypeChecker::new()
            .validate(&parse_document(&missing).unwrap())
            .unwrap_err();
        assert!(err.to_string().contains("F456"), "{ty}: {err}");
    }
}
