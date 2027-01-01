//! Offline conformance tests for native Anthropic Messages translation.
use fct_adapter::{
    AdapterError, AnthropicMessagesAdapter, ProviderAdapter, ToolOutcome, ToolReply, ToolSession,
};
use fct_render::{
    CanonicalMessage, CanonicalPayload, Content, ContentItem, Metadata, ParametersSchema,
    ToolDefinition,
};
use serde_json::{json, Value};

fn schema(param: &str) -> ParametersSchema {
    let mut properties = serde_json::Map::new();
    properties.insert(param.to_string(), serde_json::json!({ "type": "string" }));
    ParametersSchema {
        schema_type: "object".to_string(),
        properties,
        required: vec![param.to_string()],
    }
}

fn payload(tools: Vec<ToolDefinition>) -> CanonicalPayload {
    CanonicalPayload {
        metadata: Metadata {
            facet_version: "2.1.3".to_string(),
            profile: "hypervisor".to_string(),
            mode: "exec".to_string(),
            host_profile_id: "local.default.v1".to_string(),
            document_hash: "sha256:test".to_string(),
            policy_hash: None,
            policy_version: "1".to_string(),
            budget_units: 32000,
            target_provider_id: "anthropic-messages.v1".to_string(),
        },
        tools,
        messages: vec![
            CanonicalMessage {
                role: "system".to_string(),
                content: Content::Text("You are precise.".to_string()),
            },
            CanonicalMessage {
                role: "user".to_string(),
                content: Content::Text("Weather in Minsk?".to_string()),
            },
        ],
    }
}

fn weather_tool() -> ToolDefinition {
    ToolDefinition {
        name: "WeatherAPI.get_current".to_string(),
        description: "Function get_current of interface WeatherAPI".to_string(),
        parameters: schema("city"),
    }
}

fn response(stop: &str, content: Value) -> Value {
    json!({"type":"message","role":"assistant","stop_reason":stop,"content":content})
}
fn call(id: &str, name: &str, input: Value) -> Value {
    json!({"type":"tool_use","id":id,"name":name,"input":input})
}
#[test]
fn renders_system_order_roles_and_unchanged_input_schema() {
    let adapter = AnthropicMessagesAdapter::new("claude-test", 4096);
    let mut canonical = payload(vec![weather_tool()]);
    canonical.messages.insert(
        1,
        CanonicalMessage {
            role: "system".into(),
            content: Content::Items(vec![ContentItem::Text {
                text: "Second instruction.".into(),
            }]),
        },
    );
    let request = adapter.render_request(&canonical).unwrap();
    assert_eq!(request["model"], "claude-test");
    assert_eq!(request["max_tokens"], 4096);
    assert_eq!(
        request["system"],
        json!([{"type":"text","text":"You are precise."},{"type":"text","text":"Second instruction."}])
    );
    assert_eq!(
        request["messages"],
        json!([{"role":"user","content":[{"type":"text","text":"Weather in Minsk?"}]}])
    );
    assert_eq!(request["tools"][0]["name"], "WeatherAPI__get_current");
    assert_eq!(
        request["tools"][0]["input_schema"],
        serde_json::to_value(&canonical.tools[0].parameters).unwrap()
    );
}
#[test]
fn maps_client_calls_to_canonical_identity_and_preserves_order() {
    let adapter = AnthropicMessagesAdapter::new("claude-test", 4096);
    let canonical = payload(vec![weather_tool()]);
    let raw = response(
        "tool_use",
        json!([{"type":"text","text":"Looking up."},call("t1","WeatherAPI__get_current",json!({"city":"Minsk"})),call("t2","WeatherAPI__get_current",json!({"city":"Yerevan"}))]),
    );
    let turn = adapter.parse_response(&canonical, &raw).unwrap();
    assert_eq!(turn.text.as_deref(), Some("Looking up."));
    assert_eq!(turn.tool_calls.len(), 2);
    assert_eq!(turn.tool_calls[0].name, "WeatherAPI.get_current");
    assert_eq!(turn.tool_calls[0].id.as_deref(), Some("t1"));
    assert_eq!(turn.tool_calls[1].arguments["city"], "Yerevan");
}
#[test]
fn rejects_failed_turn_even_when_tool_call_looks_valid() {
    let adapter = AnthropicMessagesAdapter::new("claude-test", 4096);
    let canonical = payload(vec![weather_tool()]);
    for reason in [
        "schema_enforcement_failed",
        "max_tokens",
        "refusal",
        "pause_turn",
        "stop_sequence",
        "unexpected",
    ] {
        let raw = response(
            reason,
            json!([call(
                "t1",
                "WeatherAPI__get_current",
                json!({"city":"Minsk"})
            )]),
        );
        assert!(
            matches!(adapter.parse_response(&canonical,&raw), Err(AdapterError::RejectedTurn{reason:actual,..}) if actual==reason)
        );
    }
}
#[test]
fn rejects_unknown_invalid_or_duplicate_calls_as_a_whole() {
    let adapter = AnthropicMessagesAdapter::new("claude-test", 4096);
    let canonical = payload(vec![weather_tool()]);
    for invalid in [
        call("t2", "Payments__charge", json!({})),
        call("t2", "WeatherAPI__get_current", json!("not an object")),
        call("t1", "WeatherAPI__get_current", json!({"city":"Minsk"})),
        json!({"type":"server_tool_use"}),
    ] {
        let raw = response(
            "tool_use",
            json!([
                call("t1", "WeatherAPI__get_current", json!({"city":"Minsk"})),
                invalid
            ]),
        );
        assert!(adapter.parse_response(&canonical, &raw).is_err());
    }
}
#[test]
fn text_completion_and_terminal_status_must_agree() {
    let adapter = AnthropicMessagesAdapter::new("claude-test", 4096);
    let canonical = payload(vec![weather_tool()]);
    assert_eq!(
        adapter
            .parse_response(
                &canonical,
                &response("end_turn", json!([{"type":"text","text":"Done."}]))
            )
            .unwrap()
            .text
            .as_deref(),
        Some("Done.")
    );
    for raw in [
        response("tool_use", json!([])),
        response(
            "end_turn",
            json!([call("t1", "WeatherAPI__get_current", json!({}))]),
        ),
        response("end_turn", json!([])),
        json!({"type":"message","role":"assistant","content":[{"type":"text","text":"Done"}]}),
    ] {
        assert!(adapter.parse_response(&canonical, &raw).is_err());
    }
}
#[test]
fn messages_preserve_explicit_null_cache_control_through_tool_continuation() {
    let adapter = AnthropicMessagesAdapter::new("local", 128);
    let mut session = ToolSession::new(Box::new(adapter), &payload(vec![weather_tool()])).unwrap();
    let blocks = json!([
        {"type":"text","text":"Checking.","cache_control":null},
        call("t1", "WeatherAPI__get_current", json!({"city":"Minsk"})),
        {"type":"text","text":"One moment."}
    ]);
    let turn = session
        .accept(&response("tool_use", blocks.clone()))
        .unwrap();
    assert_eq!(turn.tool_calls.len(), 1);
    session
        .finish(&[ToolReply {
            id: "t1".into(),
            outcome: ToolOutcome::ToolResult {
                value: json!("Rain"),
            },
        }])
        .unwrap();
    assert_eq!(session.request().unwrap()["messages"][1]["content"], blocks);
    let answer = response(
        "end_turn",
        json!([{"type":"text","text":"Rain.","cache_control":null}]),
    );
    let turn = session.accept(&answer).unwrap();
    assert_eq!(turn.text.as_deref(), Some("Rain."));
    assert!(turn.tool_calls.is_empty());
}

#[test]
fn unsupported_text_metadata_rejects_the_entire_tool_turn() {
    let adapter = AnthropicMessagesAdapter::new("local", 128);
    let canonical = payload(vec![weather_tool()]);
    for block in [
        json!({"type":"text","text":"ok","unknown":null}),
        json!({"type":"text","text":"ok","cache_control":{"type":"ephemeral"}}),
        json!({"type":"text","text":"ok","cache_control":null,"extra":null}),
        json!({"type":"text","text":null,"cache_control":null}),
    ] {
        let raw = response(
            "tool_use",
            json!([
                call("t1", "WeatherAPI__get_current", json!({"city":"Minsk"})),
                block
            ]),
        );
        assert!(matches!(
            adapter.parse_response(&canonical, &raw),
            Err(AdapterError::MalformedResponse(_))
        ));
    }
}

#[test]
fn unsupported_request_is_not_silently_reordered_or_dropped() {
    let adapter = AnthropicMessagesAdapter::new("claude-test", 4096);
    let mut canonical = payload(vec![weather_tool()]);
    canonical.messages.swap(0, 1);
    assert!(adapter.render_request(&canonical).is_err());
    canonical.messages.swap(0, 1);
    canonical.messages[1].content = Content::Items(vec![ContentItem::Image { asset: json!({}) }]);
    assert!(adapter.render_request(&canonical).is_err());
}
