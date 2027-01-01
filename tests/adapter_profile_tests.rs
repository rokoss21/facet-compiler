use fct_adapter::{AdapterError, AnthropicMessagesAdapter, OpenAiCompatAdapter, ProviderAdapter};
use fct_render::{
    CanonicalMessage, CanonicalPayload, Content, ContentItem, ParametersSchema, Renderer,
};
use serde_json::{json, Value};

fn fixture() -> CanonicalPayload {
    let vector: Value =
        serde_json::from_str(include_str!("fixtures/interface_constraints.json")).unwrap();
    let doc = fct_parser::parse_document(vector["source"].as_str().unwrap()).unwrap();
    fct_validator::TypeChecker::new().validate(&doc).unwrap();
    let layout = fct_engine::TokenBoxModel::new(512)
        .allocate(vec![], &fct_std::LensRegistry::new())
        .unwrap();
    let mut base = Renderer::new()
        .render_with_trace(&doc, &layout, Default::default())
        .unwrap()
        .payload;
    base.messages.push(CanonicalMessage {
        role: "user".into(),
        content: Content::Text("fixture".into()),
    });
    base
}

fn adapters() -> [Box<dyn ProviderAdapter>; 2] {
    [
        Box::new(OpenAiCompatAdapter::new("fixture")),
        Box::new(AnthropicMessagesAdapter::new("fixture", 128)),
    ]
}

fn recorded_profiles() -> Vec<Box<dyn ProviderAdapter>> {
    vec![
        Box::new(OpenAiCompatAdapter::new("offline")),
        Box::new(AnthropicMessagesAdapter::new("offline", 128)),
        Box::new(fct_adapter::OpenAiResponsesAdapter::new("offline")),
        #[cfg(feature = "streaming")]
        Box::new(fct_adapter::openai::ChatStreamAdapter::new("offline")),
    ]
}

#[test]
fn documented_profiles_preserve_scalar_constraints_and_reject_assets() {
    use fct_adapter::TurnProfile;
    for adapter in recorded_profiles() {
        let mut base = fixture();
        base.metadata.target_provider_id = adapter.provider_id().into();
        let params = &mut base.tools[0].parameters;
        params.properties.insert(
            "lane".into(),
            json!({"type":"string","enum":["normal","rush"]}),
        );
        params.properties.insert("detail".into(),json!({
            "type":"object","additionalProperties":false,"required":["flags","score"],
            "properties":{"flags":{"type":"array","items":{"type":"boolean"}},"score":{"type":"number"}}
        }));
        params.required.push("detail".into());
        let mut expected = json!(params);
        assert_eq!(expected["properties"]["sku"]["pattern"], "^[A-Z]{2}[0-9]+$");
        assert_eq!(
            expected["properties"]["units"],
            json!({"type":"integer","minimum":1,"maximum":8})
        );
        let request = adapter.render_request(&base).unwrap();
        let tool = &request["tools"][0];
        let profile = adapter.turn_profile().unwrap();
        let (definition, field) = match profile {
            TurnProfile::Chat => (&tool["function"], "parameters"),
            TurnProfile::Messages => (tool, "input_schema"),
            TurnProfile::Responses => {
                expected["additionalProperties"] = json!(false);
                (tool, "parameters")
            }
        };
        assert_eq!(definition[field], expected);
        assert_eq!(
            definition.get("strict"),
            (profile == TurnProfile::Responses).then_some(&Value::Bool(true))
        );
        for item in [
            ContentItem::Image { asset: json!({}) },
            ContentItem::Audio { asset: json!({}) },
        ] {
            base.messages[0].content = Content::Items(vec![item]);
            assert!(matches!(
                adapter.render_request(&base),
                Err(AdapterError::UnsupportedRequest(_))
            ));
        }
    }
}

#[test]
fn noncanonical_base_roles_are_rejected_without_repair() {
    for roles in [["user", "system"], ["assistant", "user"], ["user", "tool"]] {
        for adapter in recorded_profiles() {
            let mut base = fixture();
            // The constrained fixture uses a union outside the Responses subset.
            base.tools.clear();
            base.metadata.target_provider_id = adapter.provider_id().into();
            base.messages = roles
                .map(|role| CanonicalMessage {
                    role: role.into(),
                    content: Content::Text("private".into()),
                })
                .into();
            assert!(
                matches!(
                    adapter.render_request(&base),
                    Err(AdapterError::UnsupportedRequest(_))
                ),
                "{}: {roles:?}",
                adapter.provider_id()
            );
            assert!(fct_adapter::ToolSession::new(adapter, &base).is_err());
        }
    }
}

#[test]
fn compiled_request_preserves_only_included_messages_and_tools() {
    use fct_adapter::{ToolSession, TurnProfile};

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("base.facet"),
        r#"@meta
  facet_version: "2.2.0-alpha.11"
@context
  budget: 4096
@interface Stock
  fn lookup(units: int<min=1, max=8>) -> string (effect="read")
  fn adjust(units: int) -> string (effect="write")
@interface Catalog
  fn find(sku: string) -> string (effect="read")
@policy
  deny: [{op: "tool_expose", name: "Stock.adjust"}]
  allow: [{op: "tool_expose", name: "Catalog.*"}, {op: "tool_expose", name: "Stock.*"}]
@assistant
  content: "ack"
@system
  content: "first"
  tools: [$Catalog, $Stock]
@user
  content: [{type: "text", text: "A "}, {type: "text", text: "B"}]
@system
  content: [{type: "text", text: "second"}, {type: "text", text: "third"}]
@user(when=false)
  content: "omitted"
@user
  content: "last"
"#,
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(dir.path())
        .args(["run", "--input", "base.facet", "--pure", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let canonical: Value = serde_json::from_slice(&out.stdout).unwrap();
    let messages = &canonical["messages"];
    let tools = canonical["tools"].as_array().unwrap();
    let text = |s: &str| json!({"type":"text","text":s});
    assert_eq!(
        messages,
        &json!([
            {"role":"system","content":"first"},
            {"role":"system","content":[text("second"),text("third")]},
            {"role":"user","content":[text("A "),text("B")]},
            {"role":"user","content":"last"},
            {"role":"assistant","content":"ack"}
        ])
    );
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], "Stock.lookup");
    assert_eq!(tools[1]["name"], "Catalog.find");
    assert_eq!(
        tools[0]["parameters"]["properties"]["units"],
        json!({"type":"integer","minimum":1,"maximum":8})
    );
    assert_eq!(canonical["metadata"]["facet_version"], "2.2.0-alpha.11");
    assert!(canonical["metadata"]["policy_hash"].is_string());

    for adapter in recorded_profiles() {
        let mut base: CanonicalPayload = serde_json::from_value(canonical.clone()).unwrap();
        // Standalone run has no target; the host binds one before starting a session.
        base.metadata.target_provider_id = adapter.provider_id().into();
        let before = fct_render::to_json_compact(&base).unwrap();
        let profile = adapter.turn_profile().unwrap();
        let wire = adapter.render_request(&base).unwrap();
        let session = ToolSession::new(adapter, &base).unwrap();
        assert_eq!(session.request().unwrap(), &wire);
        assert_eq!(fct_render::to_json_compact(&base).unwrap(), before);
        match profile {
            TurnProfile::Chat => assert_eq!(&wire["messages"], messages),
            TurnProfile::Messages => {
                assert_eq!(
                    wire["system"],
                    json!([text("first"), text("second"), text("third")])
                );
                assert_eq!(
                    wire["messages"],
                    json!([
                        messages[2],
                        {"role":"user","content":[text("last")]},
                        {"role":"assistant","content":[text("ack")]}
                    ])
                );
            }
            TurnProfile::Responses => {
                let mut input = messages.clone();
                for index in [1, 2] {
                    for block in input[index]["content"].as_array_mut().unwrap() {
                        block["type"] = json!("input_text");
                    }
                }
                assert_eq!(wire["input"], input);
            }
        }
        let functions = wire["tools"].as_array().unwrap();
        assert_eq!(functions.len(), tools.len());
        for (tool, function) in tools.iter().zip(functions) {
            let mut parameters = tool["parameters"].clone();
            let (function, schema) = match profile {
                TurnProfile::Chat => (&function["function"], "parameters"),
                TurnProfile::Messages => (function, "input_schema"),
                TurnProfile::Responses => {
                    assert_eq!(function["strict"], true);
                    parameters["additionalProperties"] = json!(false);
                    (function, "parameters")
                }
            };
            assert_eq!(
                function["name"],
                tool["name"].as_str().unwrap().replace('.', "__")
            );
            assert_eq!(function["description"], tool["description"]);
            assert_eq!(function[schema], parameters);
        }
    }
}

fn response(chat: bool, name: &str) -> Value {
    let args = json!({"sku":"AB1","units":3,"lane":null,"nested":{"labels":{},"vectors":[[1,2]],"fallback":null}});
    if chat {
        json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,
        "tool_calls":[{"id":"a","type":"function","function":{"name":name,"arguments":args.to_string()}}]}}]})
    } else {
        json!({"type":"message","role":"assistant","stop_reason":"tool_use",
        "content":[{"type":"tool_use","name":name,"id":"a","input":args}]})
    }
}

#[test]
fn exact_names_and_nested_contract_survive_both_dialects() {
    for (idx, adapter) in adapters().iter().enumerate() {
        let mut base = fixture();
        base.metadata.target_provider_id = adapter.provider_id().into();
        base.tools[0].name = format!("_X.{}", "f".repeat(60));
        let wire = format!("_X__{}", "f".repeat(60));
        let params = &mut base.tools[0].parameters;
        params.required.push("nested".into());
        params.properties.insert("nested".into(),json!({"type":"object","additionalProperties":false,
            "required":["labels","vectors","fallback"],"properties":{
                "labels":{"type":"object","additionalProperties":{"oneOf":[{"type":"null"},{"type":"string"}]}},
                "vectors":{"type":"array","items":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}},
                "fallback":{}
            }}));
        let old = serde_json::to_value(&base).unwrap();
        let request = adapter.render_request(&base).unwrap();
        let tool = &request["tools"][0];
        let (name, schema) = if idx == 0 {
            (&tool["function"]["name"], &tool["function"]["parameters"])
        } else {
            (&tool["name"], &tool["input_schema"])
        };
        assert_eq!(name, &wire);
        assert_eq!(schema, &old["tools"][0]["parameters"]);
        assert_eq!(schema["properties"]["units"]["maximum"], 8);
        let turn = adapter
            .parse_response(&base, &response(idx == 0, &wire))
            .unwrap();
        assert_eq!(turn.tool_calls[0].name, base.tools[0].name);
        assert!(matches!(
            adapter.parse_response(&base, &response(idx == 0, &wire.to_lowercase())),
            Err(AdapterError::UnknownToolCall(_))
        ));
        assert_eq!(old, serde_json::to_value(&base).unwrap());
    }
}

#[test]
fn malformed_names_and_ambiguous_maps_are_rejected_on_both_paths() {
    let base = fixture();
    for (idx, adapter) in adapters().iter().enumerate() {
        for name in [
            "Stock__buy",
            "Stock.submit__now",
            "A.1",
            "3A.b",
            "A.b-c",
            "A.é",
            "A.b.c",
            ".b",
            "A.",
            &format!("Ab.{}", "f".repeat(61)),
        ] {
            let mut bad = base.clone();
            bad.tools[0].name = name.to_owned();
            assert!(
                matches!(
                    adapter.render_request(&bad),
                    Err(AdapterError::UnrepresentableToolName { .. })
                ),
                "{name}"
            );
            assert!(matches!(
                adapter.parse_response(&bad, &response(idx == 0, "A__b")),
                Err(AdapterError::UnrepresentableToolName { .. })
            ));
        }
        let mut bad = base.clone();
        bad.tools = ["Z_.f", "Z._f", "A_.f", "A._f"]
            .map(|name| {
                let mut t = base.tools[0].clone();
                t.name = name.into();
                t
            })
            .into();
        for err in [
            adapter.render_request(&bad).unwrap_err(),
            adapter
                .parse_response(&bad, &response(idx == 0, "A___f"))
                .unwrap_err(),
        ] {
            let AdapterError::AmbiguousToolName {
                provider_name,
                canonical,
            } = err
            else {
                panic!("{err}")
            };
            assert_eq!(provider_name, "A___f");
            assert_eq!(canonical, ["A_.f", "A._f"]);
        }
    }
}

#[test]
fn unsupported_schema_never_loses_keywords_or_accepts_a_response() {
    let base = fixture();
    for key in [
        "$ref",
        "default",
        "additionalProperties",
        "unevaluatedProperties",
    ] {
        let mut root = serde_json::to_value(&base.tools[0].parameters).unwrap();
        root[key] = json!(false);
        assert!(serde_json::from_value::<ParametersSchema>(root).is_err());
    }
    for (idx, adapter) in adapters().iter().enumerate() {
        for unsupported in [
            json!({"$ref":"local"}),
            json!({"type":"image"}),
            json!({"type":"audio"}),
            json!({"type":"string","default":"X"}),
            json!({"type":"integer","pattern":"."}),
            json!({"type":"number","maximum":"5"}),
            json!({"type":"boolean","enum":[1]}),
            json!({"type":"array","items":{"type":"number"},"minItems":1,"maxItems":2}),
            json!({"type":"object","properties":{"x":{}},"required":[],"additionalProperties":false}),
            json!({"oneOf":[]}),
            json!({"oneOf":[{"type":"integer"}],"type":"integer"}),
            json!({"type":"object","additionalProperties":true}),
        ] {
            let mut bad = base.clone();
            bad.tools[0].parameters.properties.insert(
                "sku".into(),
                json!({"type":"array","items":{
                "type":"object","additionalProperties":{"oneOf":[{"type":"null"},unsupported]}}}),
            );
            assert!(
                matches!(
                    adapter.render_request(&bad),
                    Err(AdapterError::UnsupportedRequest(_))
                ),
                "{unsupported}"
            );
            assert!(matches!(
                adapter.parse_response(&bad, &response(idx == 0, "Stock__reserve")),
                Err(AdapterError::UnsupportedRequest(_))
            ));
        }
        let mut bad = base.clone();
        bad.tools[0].parameters.required.push("units".into());
        assert!(adapter.render_request(&bad).is_err());
        for item in [
            ContentItem::Image { asset: json!({}) },
            ContentItem::Audio { asset: json!({}) },
        ] {
            let mut bad = base.clone();
            bad.messages[0].content = Content::Items(vec![item]);
            assert!(matches!(
                adapter.parse_response(&bad, &response(idx == 0, "Stock__reserve")),
                Err(AdapterError::UnsupportedRequest(_))
            ));
            assert!(matches!(
                adapter.render_request(&bad),
                Err(AdapterError::UnsupportedRequest(_))
            ));
        }
    }
}
