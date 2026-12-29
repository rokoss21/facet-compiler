//! Translation across the boundary, checked against recorded traffic.
//!
//! The claim an adapter makes is "Canonical JSON semantics survive this". These
//! tests are what turns that claim into something falsifiable.

use fct_adapter::{AdapterError, OpenAiCompatAdapter, ProviderAdapter};
use fct_render::{
    CanonicalMessage, CanonicalPayload, Content, Metadata, ParametersSchema, ToolDefinition,
};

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
            target_provider_id: "openai-compat.v1".to_string(),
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

#[test]
fn message_order_and_roles_survive_translation() {
    let adapter = OpenAiCompatAdapter::new("gpt-test");
    let request = adapter
        .render_request(&payload(vec![]))
        .expect("render request");

    let messages = request["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], "You are precise.");
    assert_eq!(messages[1]["role"], "user");
    assert_eq!(messages[1]["content"], "Weather in Minsk?");
}

#[test]
fn tool_names_are_mangled_reversibly_and_schemas_cross_unchanged() {
    let adapter = OpenAiCompatAdapter::new("gpt-test");
    let canonical = payload(vec![weather_tool()]);
    let request = adapter.render_request(&canonical).expect("render request");

    let tool = &request["tools"][0];
    assert_eq!(tool["type"], "function");
    assert_eq!(
        tool["function"]["name"], "WeatherAPI__get_current",
        "the dot is not a legal provider tool-name character"
    );
    assert_eq!(
        tool["function"]["parameters"],
        serde_json::json!({
            "type": "object",
            "properties": { "city": { "type": "string" } },
            "required": ["city"]
        }),
        "Appendix D schema must cross the boundary unchanged"
    );

    // A recorded response, calling the tool under its provider-side name.
    let response = serde_json::json!({
        "choices": [{
            "finish_reason":"tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_abc",
                    "type": "function",
                    "function": {
                        "name": "WeatherAPI__get_current",
                        "arguments": "{\"city\":\"Minsk\"}"
                    }
                }]
            }
        }]
    });

    let turn = adapter
        .parse_response(&canonical, &response)
        .expect("parse response");

    assert_eq!(turn.tool_calls.len(), 1);
    assert_eq!(
        turn.tool_calls[0].name, "WeatherAPI.get_current",
        "the guard decides on the canonical name, so the mangling must reverse"
    );
    assert_eq!(turn.tool_calls[0].arguments["city"], "Minsk");
    assert_eq!(turn.tool_calls[0].id.as_deref(), Some("call_abc"));
}

#[test]
fn plain_text_answer_round_trips() {
    let adapter = OpenAiCompatAdapter::new("gpt-test");
    let canonical = payload(vec![weather_tool()]);
    let response = serde_json::json!({
        "choices": [{ "finish_reason":"stop", "message": { "role": "assistant", "content": "It is raining." } }]
    });

    let turn = adapter
        .parse_response(&canonical, &response)
        .expect("parse response");

    assert_eq!(turn.text.as_deref(), Some("It is raining."));
    assert!(turn.tool_calls.is_empty());
}

#[test]
fn a_call_the_request_never_exposed_is_refused() {
    let adapter = OpenAiCompatAdapter::new("gpt-test");
    let canonical = payload(vec![weather_tool()]);
    let response = serde_json::json!({
        "choices": [{
            "finish_reason":"tool_calls",
            "message": {
                "role":"assistant",
                "tool_calls": [{
                    "id":"call_unknown", "type":"function",
                    "function": { "name": "Payments__charge", "arguments": "{}" }
                }]
            }
        }]
    });

    let error = adapter
        .parse_response(&canonical, &response)
        .expect_err("a tool outside this request must not resolve");

    assert!(
        matches!(error, AdapterError::UnknownToolCall(name) if name == "Payments__charge"),
        "an unmapped call is an error, never a guess at which tool was meant"
    );
}

#[test]
fn colliding_tool_names_are_an_error_not_a_guess() {
    // `A.b_c` and `A.b.c` would both mangle to `A__b_c` under a naive scheme;
    // more simply, two canonical names must never share a provider name.
    let adapter = OpenAiCompatAdapter::new("gpt-test");
    let canonical = payload(vec![
        ToolDefinition {
            name: "Alpha.get".to_string(),
            description: "one".to_string(),
            parameters: schema("x"),
        },
        ToolDefinition {
            name: "Alpha__get".to_string(),
            description: "collides after mangling".to_string(),
            parameters: schema("x"),
        },
    ]);

    let error = adapter
        .render_request(&canonical)
        .expect_err("a name that cannot round-trip must be refused");

    assert!(matches!(
        error,
        AdapterError::UnrepresentableToolName { .. } | AdapterError::AmbiguousToolName { .. }
    ));
}

#[test]
fn provider_id_is_stable_and_overridable() {
    assert_eq!(
        OpenAiCompatAdapter::new("gpt-test").provider_id(),
        "openai-compat.v1"
    );
    assert_eq!(
        OpenAiCompatAdapter::new("deepseek-chat")
            .with_provider_id("deepseek.v1")
            .provider_id(),
        "deepseek.v1"
    );
}

fn recorded_call() -> serde_json::Value {
    serde_json::json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"WeatherAPI__get_current","arguments":"{\"city\":\"Minsk\"}"}}]}}]})
}

#[test]
fn rejects_incomplete_turn_even_with_valid_earlier_calls() {
    let adapter = OpenAiCompatAdapter::new("gpt-test");
    let canonical = payload(vec![weather_tool()]);
    for reason in ["length", "content_filter", "function_call", "unexpected"] {
        let mut response = recorded_call();
        response["choices"][0]["finish_reason"] = serde_json::json!(reason);
        assert!(
            matches!(adapter.parse_response(&canonical, &response), Err(AdapterError::RejectedTurn { reason: actual, .. }) if actual == reason)
        );
    }
}

#[test]
fn invalid_or_missing_arguments_and_status_never_become_empty_objects() {
    let adapter = OpenAiCompatAdapter::new("gpt-test");
    let canonical = payload(vec![weather_tool()]);
    for invalid in [
        serde_json::Value::Null,
        serde_json::json!({}),
        serde_json::json!("[]"),
        serde_json::json!("{"),
    ] {
        let mut response = recorded_call();
        response["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] = invalid;
        assert!(adapter.parse_response(&canonical, &response).is_err());
    }
    let mut response = recorded_call();
    response["choices"][0]
        .as_object_mut()
        .unwrap()
        .remove("finish_reason");
    assert!(adapter.parse_response(&canonical, &response).is_err());
}

#[test]
fn bad_later_call_rejects_all_calls() {
    let adapter = OpenAiCompatAdapter::new("gpt-test");
    let canonical = payload(vec![weather_tool()]);
    let mut response = recorded_call();
    let mut invalid = response["choices"][0]["message"]["tool_calls"][0].clone();
    invalid["id"] = serde_json::json!("call_2");
    invalid["function"]["arguments"] = serde_json::json!("{");
    response["choices"][0]["message"]["tool_calls"]
        .as_array_mut()
        .unwrap()
        .push(invalid);
    assert!(adapter.parse_response(&canonical, &response).is_err());
}
