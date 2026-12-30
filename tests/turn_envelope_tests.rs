//! Golden data from facet-standard RFC 0004. No provider or network required.
use fct_adapter::{
    AnthropicMessagesAdapter, OpenAiCompatAdapter, ProviderAdapter, ToolOutcome, ToolReply,
    ToolSession, TURN_VERSION,
};
use fct_render::CanonicalPayload;
use serde_json::{json, Value};

fn vectors() -> Value {
    let v: Value = serde_json::from_str(include_str!("fixtures/turn_envelope.json")).unwrap();
    assert_eq!(v["version"], TURN_VERSION);
    v
}

fn setup(client: &Value) -> (Box<dyn ProviderAdapter>, CanonicalPayload) {
    let model = client["model"].as_str().unwrap();
    let adapter: Box<dyn ProviderAdapter> = match client["provider_id"].as_str().unwrap() {
        "openai-compat.v1" => Box::new(OpenAiCompatAdapter::new(model)),
        "anthropic-messages.v1" => Box::new(AnthropicMessagesAdapter::new(model, 512)),
        _ => panic!("unknown mapping"),
    };
    let base = serde_json::from_value(json!({
        "metadata":{
            "facet_version":"2.1.3","profile":"hypervisor","mode":"exec","host_profile_id":"offline",
            "document_hash":"sha256:test","policy_version":"1","policy_hash":null,
            "budget_units":32000,"target_provider_id":adapter.provider_id()
        },
        "tools":[{
            "name":"Inventory.lookup","description":"Inventory",
            "parameters":{"type":"object","properties":{"sku":{"type":"string"}},"required":["sku"]}
        }],
        "messages":[
            {"role":"system","content":"Only report available stock."},
            {"role":"system","content":"Keep product codes unchanged."},
            {"role":"user","content":"Check A and B."}
        ]
    })).unwrap();
    (adapter, base)
}

fn session(client: &Value) -> ToolSession {
    let (adapter, base) = setup(client);
    ToolSession::new(adapter, &base).unwrap()
}

#[test]
fn both_next_requests_match_the_entire_rfc_suffix_without_modifying_the_base() {
    let v = vectors();
    let replies: Vec<ToolReply> = serde_json::from_value(v["results"].clone()).unwrap();
    assert_eq!(json!(replies), v["results"]);
    for client in v["clients"].as_array().unwrap() {
        let (adapter, base) = setup(client);
        let canonical = serde_json::to_vec(&base).unwrap();
        let mut expected = adapter.render_request(&base).unwrap();
        let mut session = ToolSession::new(adapter, &base).unwrap();
        assert_eq!(session.request().unwrap(), &expected);
        let turn = session.accept(&client["response"]).unwrap();
        assert_eq!(json!(turn.tool_calls), v["calls"]);
        assert!(!json!(turn).to_string().contains("opaque"));
        assert!(session.request().is_err());
        session.finish(&replies).unwrap();
        expected["messages"]
            .as_array_mut()
            .unwrap()
            .extend(client["tail"].as_array().unwrap().iter().cloned());
        assert_eq!(session.request().unwrap(), &expected);
        assert_eq!(serde_json::to_vec(&base).unwrap(), canonical);
        assert!(session.accept(&client["response"]).is_err());
        assert!(session.request().is_err());
    }
}

#[test]
fn both_dialects_charge_complete_exchanges_and_close_on_overflow() {
    let v = vectors();
    let replies: Vec<ToolReply> = serde_json::from_value(v["results"].clone()).unwrap();
    for client in v["clients"].as_array().unwrap() {
        let tail = client["tail"].as_array().unwrap();
        let base_units =
            "Only report available stock.Keep product codes unchanged.Check A and B.".len();
        let assistant = serde_json::to_vec(&tail[0]).unwrap().len();
        let full = base_units
            + tail
                .iter()
                .map(|m| serde_json::to_vec(m).unwrap().len())
                .sum::<usize>();
        let bounded = |budget| {
            let (adapter, mut base) = setup(client);
            base.metadata.budget_units = budget;
            ToolSession::new(adapter, &base)
        };
        assert!(matches!(
            bounded(base_units - 1),
            Err(fct_adapter::AdapterError::ContextBudget)
        ));
        let mut early = bounded(base_units + assistant - 1).unwrap();
        assert!(matches!(
            early.accept(&client["response"]),
            Err(fct_adapter::AdapterError::ContextBudget)
        ));
        assert!(early.request().is_err());
        let mut late = bounded(full - 1).unwrap();
        late.accept(&client["response"]).unwrap();
        assert!(matches!(
            late.finish(&replies),
            Err(fct_adapter::AdapterError::ContextBudget)
        ));
        assert!(late.request().is_err());
        assert!(late.finish(&replies).is_err());
        let mut exact = bounded(full).unwrap();
        let mut expected = exact.request().unwrap().clone();
        expected["messages"]
            .as_array_mut()
            .unwrap()
            .extend(tail.iter().cloned());
        exact.accept(&client["response"]).unwrap();
        exact.finish(&replies).unwrap();
        assert_eq!(
            serde_json::to_vec(exact.request().unwrap()).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
        let raw = client["response"]
            .to_string()
            .replace("c1", "a1")
            .replace("c2", "b2");
        assert!(matches!(
            exact.accept(&serde_json::from_str(&raw).unwrap()),
            Err(fct_adapter::AdapterError::ContextBudget)
        ));
        assert!(exact.request().is_err());
    }
}

#[test]
fn normalized_text_items_charge_keys_and_values_without_changing_text() {
    use fct_render::{Content, ContentItem};
    for client in vectors()["clients"].as_array().unwrap() {
        let (adapter, mut base) = setup(client);
        base.messages.truncate(1);
        base.messages[0].role = "user".into();
        let text = "e\u{301}\r\n";
        base.messages[0].content = Content::Items(vec![ContentItem::Text { text: text.into() }]);
        base.metadata.budget_units = 15; // type + text + text + two NFC bytes and LF
        let expected = adapter.render_request(&base).unwrap();
        let exact = ToolSession::new(adapter, &base).unwrap();
        assert_eq!(exact.request().unwrap(), &expected);
        base.metadata.budget_units -= 1;
        assert!(matches!(
            ToolSession::new(setup(client).0, &base),
            Err(fct_adapter::AdapterError::ContextBudget)
        ));
    }
}

#[test]
fn a_changed_model_never_receives_protected_history() {
    use fct_adapter::{AdapterResult, TurnEnvelope, TurnProfile};
    use std::{cell::Cell, rc::Rc};
    struct Switching {
        adapter: Box<dyn ProviderAdapter>,
        switched: Rc<Cell<bool>>,
    }
    impl ProviderAdapter for Switching {
        fn provider_id(&self) -> &str {
            self.adapter.provider_id()
        }
        fn turn_profile(&self) -> Option<TurnProfile> {
            self.adapter.turn_profile()
        }
        fn render_request(&self, base: &CanonicalPayload) -> AdapterResult<Value> {
            let mut request = self.adapter.render_request(base)?;
            if self.switched.get() {
                request["model"] = json!("other-model");
            }
            Ok(request)
        }
        fn parse_turn(&self, base: &CanonicalPayload, raw: &Value) -> AdapterResult<TurnEnvelope> {
            self.adapter.parse_turn(base, raw)
        }
    }
    let v = vectors();
    let replies: Vec<ToolReply> = serde_json::from_value(v["results"].clone()).unwrap();
    for client in v["clients"].as_array().unwrap() {
        for before_accept in [true, false] {
            let (adapter, base) = setup(client);
            let switched = Rc::new(Cell::new(false));
            let mut session = ToolSession::new(
                Box::new(Switching {
                    adapter,
                    switched: switched.clone(),
                }),
                &base,
            )
            .unwrap();
            if before_accept {
                switched.set(true);
                assert!(session.request().is_err());
                assert!(session.accept(&client["response"]).is_err());
            } else {
                session.accept(&client["response"]).unwrap();
                switched.set(true);
                assert!(session.finish(&replies).is_err());
            }
            assert!(session.request().is_err());
        }
    }
}

#[test]
fn invalid_batches_never_produce_a_partial_or_repaired_request() {
    let v = vectors();
    for client in v["clients"].as_array().unwrap() {
        for case in v["reject"].as_array().unwrap() {
            let mut session = session(client);
            session.accept(&client["response"]).unwrap();
            let replies: Vec<_> = case["ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| ToolReply {
                    id: id.as_str().unwrap().into(),
                    outcome: ToolOutcome::ToolResult { value: Value::Null },
                })
                .collect();
            assert!(session.finish(&replies).is_err(), "{}", case["case"]);
            let valid: Vec<ToolReply> = serde_json::from_value(v["results"].clone()).unwrap();
            assert!(session.finish(&valid).is_err());
            assert!(session.request().is_err());
        }
    }
}

#[test]
fn successive_batches_preserve_history_and_distinguish_null_from_errors() {
    let v = vectors();
    for client in v["clients"].as_array().unwrap() {
        let mut session = session(client);
        let chat = client["provider_id"] == "openai-compat.v1";
        for round in 1..=2 {
            let mut expected = session.request().unwrap().clone();
            let raw = client["response"]
                .to_string()
                .replace("c1", &format!("a{round}"))
                .replace("c2", &format!("b{round}"));
            let turn = session
                .accept(&serde_json::from_str(&raw).unwrap())
                .unwrap();
            let replies: Vec<_> = turn
                .tool_calls
                .into_iter()
                .zip([
                    Value::Null,
                    json!({"kind":"tool_error","code":"not_an_error"}),
                ])
                .map(|(call, value)| ToolReply {
                    id: call.id.unwrap(),
                    outcome: ToolOutcome::ToolResult { value },
                })
                .collect();
            session.finish(&replies).unwrap();
            let next = session.request().unwrap();
            let prior = expected["messages"].as_array_mut().unwrap();
            let messages = next["messages"].as_array().unwrap();
            assert_eq!(&messages[..prior.len()], prior);
            for (i, reply) in replies.iter().enumerate() {
                let item = if chat {
                    &messages[prior.len() + 1 + i]
                } else {
                    let block = &messages[prior.len() + 1]["content"][i];
                    assert_eq!(block["is_error"], false);
                    block
                };
                assert_eq!(
                    item[if chat { "tool_call_id" } else { "tool_use_id" }],
                    reply.id
                );
                let body: Value = serde_json::from_str(item["content"].as_str().unwrap()).unwrap();
                assert_eq!(body, json!(reply.outcome));
            }
        }
    }
}

#[test]
fn unsupported_content_missing_protection_and_wrong_target_fail_closed() {
    let v = vectors();
    for client in v["clients"].as_array().unwrap() {
        let (adapter, mut base) = setup(client);
        base.metadata.target_provider_id = "other".into();
        assert!(ToolSession::new(adapter, &base).is_err());
        let mut raw = client["response"].clone();
        if client["provider_id"] == "openai-compat.v1" {
            raw["choices"][0]["message"]["reasoning_content"] = "opaque".into();
        } else {
            raw["content"][0]["signature"] = " ".into();
            assert!(session(client).accept(&raw).is_err());
            raw = client["response"].clone();
            raw["content"][4]["data"] = Value::Null;
        }
        let mut closed = session(client);
        assert!(closed.accept(&raw).is_err());
        assert!(closed.accept(&client["response"]).is_err());

        let mut invalid = session(client);
        invalid.accept(&client["response"]).unwrap();
        let mut replies = v["results"].clone();
        replies[1]["code"] = "raw exception text".into();
        let replies: Vec<ToolReply> = serde_json::from_value(replies).unwrap();
        assert!(invalid.finish(&replies).is_err());
        assert!(invalid.request().is_err());
    }
}
