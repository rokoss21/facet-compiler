#![cfg(feature = "streaming")]

use fct_adapter::{
    openai::ChatStreamAdapter, AdapterError, ProviderAdapter, ToolReply, ToolSession,
};
use fct_render::CanonicalPayload;
use serde_json::{json, Value};

fn setup() -> (ChatStreamAdapter, CanonicalPayload, Value) {
    let adapter = ChatStreamAdapter::new("fixture-model");
    let base = serde_json::from_value(json!({
        "metadata":{
            "facet_version":"2.1.3","profile":"hypervisor","mode":"exec","host_profile_id":"offline",
            "document_hash":"sha256:test","policy_version":"1","policy_hash":null,
            "budget_units":32000,"target_provider_id":adapter.provider_id()
        },
        "tools":[{"name":"WeatherAPI.get_current","description":"Weather",
            "parameters":{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}}],
        "messages":[{"role":"user","content":"Compare both cities."}]
    })).unwrap();
    let fixture: Value =
        serde_json::from_str(include_str!("../../../examples/agent/chat-sse.json")).unwrap();
    (adapter, base, fixture["responses"].clone())
}

fn bytes(turn: &Value) -> String {
    turn.as_array()
        .unwrap()
        .iter()
        .map(|v| v["sse"].as_str().unwrap())
        .collect()
}

#[test]
fn interleaved_calls_keep_original_ids_and_native_history() {
    let (adapter, base, turns) = setup();
    let mut session = ToolSession::new(Box::new(adapter), &base).unwrap();
    assert_eq!(session.request().unwrap()["stream"], true);
    let turn = session.accept(&turns[0]).unwrap();
    assert_eq!(turn.text.as_deref(), Some("Checking."));
    assert_eq!(turn.tool_calls.len(), 2);
    for (i, id, city) in [(0, "c1", "Minsk"), (1, "c2", "Vilnius")] {
        let call = &turn.tool_calls[i];
        assert_eq!(call.id.as_deref(), Some(id));
        assert_eq!(call.name, "WeatherAPI.get_current");
        assert_eq!(call.arguments["city"], city);
    }
    let replies: Vec<ToolReply> = serde_json::from_value(json!([
        {"id":"c1","kind":"tool_result","value":"first"},
        {"id":"c2","kind":"tool_result","value":"second"}
    ]))
    .unwrap();
    session.finish(&replies).unwrap();
    let req = session.request().unwrap();
    assert_eq!(req["stream"], true);
    assert_eq!(
        req["messages"][1]["tool_calls"][1]["function"]["arguments"],
        r#"{"city":"Vilnius"}"#
    );
    assert_eq!(req["messages"][2]["tool_call_id"], "c1");
    assert_eq!(req["messages"][3]["tool_call_id"], "c2");
    assert_eq!(
        session.accept(&turns[1]).unwrap().text.as_deref(),
        Some("Both cities.")
    );
}

#[test]
fn every_byte_split_including_utf8_and_crlf_reassembles_and_every_prefix_fails() {
    let (adapter, base, turns) = setup();
    let body = bytes(&turns[1])
        .replace("Both", "Caf\u{e9}")
        .replace('\n', "\r\n");
    let raw = body.as_bytes();
    for i in 1..raw.len() {
        let prefix = &raw[..i];
        assert!(adapter.parse_frames(&base, [Ok((1, prefix))]).is_err());
        let complete = adapter
            .parse_frames(&base, [Ok((1, prefix)), Ok((2, &raw[i..]))])
            .unwrap();
        assert_eq!(
            complete.projection().text.as_deref(),
            Some("Caf\u{e9} cities.")
        );
    }
}

#[test]
fn cancellation_stops_pulling_even_after_done_and_retry_has_no_partial_state() {
    let (adapter, base, turns) = setup();
    let raw = bytes(&turns[0]);
    for split in [raw.len() / 2, raw.find("data: [DONE]").unwrap(), raw.len()] {
        let frames = [
            Ok((1, &raw.as_bytes()[..split])),
            Err(AdapterError::RejectedTurn {
                provider: adapter.provider_id().into(),
                reason: "cancelled".into(),
            }),
        ]
        .into_iter()
        .chain(std::iter::from_fn(|| panic!("pulled after cancellation")));
        let result = adapter.parse_frames(&base, frames);
        assert_eq!(result.err().unwrap().public_reason(), "cancelled");
    }
    assert_eq!(
        adapter
            .parse_frames(&base, [Ok((1, &raw))])
            .unwrap()
            .projection()
            .tool_calls
            .len(),
        2
    );
    let mut failed = turns[0].clone();
    failed.as_array_mut().unwrap().pop();
    let mut session = ToolSession::new(Box::new(adapter), &base).unwrap();
    assert!(session.accept(&failed).is_err());
    assert!(session.request().is_err());
    assert!(session.accept(&turns[0]).is_err());
}

#[test]
fn enforce_event_and_call_caps_on_coalesced_input() {
    let (adapter, base, turns) = setup();
    let text = &turns[1];
    let mut wire = text[0]["sse"].as_str().unwrap().to_owned();
    let step = text[1]["sse"].as_str().unwrap();
    wire.push_str(&step.repeat(4093));
    let end = format!("{}data: [DONE]\n\n", text[2]["sse"].as_str().unwrap());
    assert!(adapter
        .parse_frames(&base, [Ok((1, format!("{wire}{end}")))])
        .is_ok());
    assert!(adapter
        .parse_frames(&base, [Ok((1, format!("{wire}{step}{end}")))])
        .is_err());

    for n in [128, 129] {
        let mut start: Value = serde_json::from_str(
            turns[0][1]["sse"]
                .as_str()
                .unwrap()
                .strip_prefix("data: ")
                .unwrap(),
        )
        .unwrap();
        start["choices"][0]["delta"]["tool_calls"] = Value::Array(
            (0..n)
                .map(|index| {
                    json!({
                        "id":format!("id-{index}"),"index":index,"type":"function",
                        "function":{"name":"WeatherAPI__get_current","arguments":"{\"city\":\"A\"}"}
                    })
                })
                .collect(),
        );
        let bytes = format!(
            "{}data: {start}\n\n{}data: [DONE]\n\n",
            turns[0][0]["sse"].as_str().unwrap(),
            turns[0][4]["sse"].as_str().unwrap()
        );
        let result = adapter.parse_frames(&base, [Ok((1, bytes))]);
        if n == 128 {
            assert_eq!(result.unwrap().projection().tool_calls.len(), n);
        } else {
            assert!(result.is_err());
        }
    }
}

#[test]
fn repeated_argument_text_is_not_a_duplicate_transport_chunk() {
    let (adapter, base, turns) = setup();
    let part = |s: &str| {
        let mut value: Value = serde_json::from_str(
            turns[0][3]["sse"]
                .as_str()
                .unwrap()
                .strip_prefix("data: ")
                .unwrap(),
        )
        .unwrap();
        value["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"] = json!(s);
        format!("data: {value}\n\n")
    };
    let raw = bytes(&turns[0]).replace(
        turns[0][3]["sse"].as_str().unwrap(),
        &[part("\""), part("ba"), part("ba"), part("\"}")].concat(),
    );
    let turn = adapter
        .parse_frames(&base, [Ok((1, raw))])
        .unwrap()
        .projection();
    assert_eq!(turn.tool_calls[0].arguments["city"], "baba");
}

#[test]
fn resource_and_framing_limits_stop_pulling_at_the_bad_chunk() {
    let (adapter, base, turns) = setup();
    let raw = bytes(&turns[1]);
    for bad in [
        vec![],
        vec![b'x'; 65537],
        vec![0xff, b'\n', b'\n'],
        b"data: {}\ndata: [DONE]\n\n".to_vec(),
        raw.replace("\"index\":0", "\"index\":0,\"index\":0")
            .into_bytes(),
        (raw.clone() + "data: [DONE]\n\n").into_bytes(),
    ] {
        let input = [Ok((1, bad))]
            .into_iter()
            .chain(std::iter::from_fn(|| panic!("pulled after rejection")));
        assert!(adapter.parse_frames(&base, input).is_err());
    }
    let tiny = (1..=4097)
        .map(|n| Ok((n, b"x")))
        .chain(std::iter::from_fn(|| panic!("chunk limit")));
    assert!(adapter.parse_frames(&base, tiny).is_err());
    let first = turns[1][0]["sse"].as_str().unwrap();
    let more = turns[1][1]["sse"]
        .as_str()
        .unwrap()
        .replace("cities.", &"a".repeat(60000));
    let large = std::iter::once(Ok((1, first)))
        .chain((2..=19).map(|n| Ok((n, more.as_str()))))
        .chain(std::iter::from_fn(|| panic!("wire budget")));
    assert!(adapter.parse_frames(&base, large).is_err());
}
