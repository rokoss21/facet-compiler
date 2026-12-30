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
