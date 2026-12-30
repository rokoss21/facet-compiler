//! Offline, stateless Responses profile. No Chat conversion or server-side tools.
use crate::continuation::AssistantBlock;
use crate::{
    check_envelope, decode_json, rejected_turn, AdapterError, AdapterResult, CanonicalToolCall,
    ProviderAdapter, ToolNameMap, TurnEnvelope, TurnProfile,
};
use fct_render::{CanonicalPayload, Content, ContentItem};
use serde_json::{json, Value};
use std::collections::HashSet;

const PROVIDER: &str = "openai-responses.v1";

pub struct OpenAiResponsesAdapter {
    model: String,
}

impl OpenAiResponsesAdapter {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
        }
    }

    fn capabilities(&self, base: &CanonicalPayload) -> AdapterResult<ToolNameMap> {
        if self.model.trim().is_empty() {
            return Err(unsupported("Responses requires a model"));
        }
        let names = ToolNameMap::for_request(base)?;
        // The shared Appendix D check already verifies all fields are required.
        // Never downgrade strict mode or turn oneOf into a weaker anyOf.
        let mut pending: Vec<_> = base
            .tools
            .iter()
            .flat_map(|t| t.parameters.properties.values())
            .collect();
        while let Some(node) = pending.pop() {
            match node["type"].as_str() {
                Some("object") if node["additionalProperties"] == false => {
                    pending.extend(
                        node["properties"]
                            .as_object()
                            .ok_or_else(|| unsupported("missing fields"))?
                            .values(),
                    );
                }
                Some("array") => pending.push(&node["items"]),
                Some("integer" | "number" | "string" | "boolean") => {}
                _ => return Err(unsupported("outside strict Responses schema subset")),
            }
        }
        Ok(names)
    }
}

fn unsupported(reason: &str) -> AdapterError {
    AdapterError::UnsupportedRequest(reason.into())
}

fn malformed() -> AdapterError {
    AdapterError::MalformedResponse("invalid or unsupported Responses item".into())
}

fn nonblank(value: &Value) -> AdapterResult<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(malformed)
}

fn fields(value: &Value, allowed: &[&str]) -> AdapterResult<()> {
    if value
        .as_object()
        .is_some_and(|obj| obj.keys().all(|k| allowed.contains(&k.as_str())))
    {
        Ok(())
    } else {
        Err(malformed())
    }
}

fn message_text(item: &Value) -> AdapterResult<String> {
    fields(item, &["type", "role", "id", "status", "content", "phase"])?;
    if item["role"] != "assistant"
        || item["status"] != "completed"
        || !(item["phase"].is_null()
            || matches!(item["phase"].as_str(), Some("commentary" | "final_answer")))
    {
        return Err(malformed());
    }
    let mut text = String::new();
    for part in item["content"].as_array().ok_or_else(malformed)? {
        if part["type"] == "refusal" {
            return Err(rejected_turn(PROVIDER, "refusal"));
        }
        fields(part, &["type", "text", "annotations", "logprobs"])?;
        if part["type"] != "output_text"
            || !part["annotations"].as_array().is_some_and(Vec::is_empty)
            || !(part["logprobs"].is_null()
                || part["logprobs"].as_array().is_some_and(Vec::is_empty))
        {
            return Err(malformed());
        }
        text.push_str(part["text"].as_str().ok_or_else(malformed)?);
    }
    if text.trim().is_empty() {
        return Err(malformed());
    }
    Ok(text)
}

impl ProviderAdapter for OpenAiResponsesAdapter {
    fn provider_id(&self) -> &str {
        PROVIDER
    }

    fn turn_profile(&self) -> Option<TurnProfile> {
        Some(TurnProfile::Responses)
    }

    fn render_request(&self, base: &CanonicalPayload) -> AdapterResult<Value> {
        let names = self.capabilities(base)?;
        let mut input = Vec::new();
        for message in &base.messages {
            if !matches!(message.role.as_str(), "system" | "user" | "assistant") {
                return Err(unsupported("unknown canonical role"));
            }
            let content = match &message.content {
                Content::Text(text) => json!(text),
                Content::Items(items) => {
                    let mut parts = Vec::new();
                    for item in items {
                        let ContentItem::Text { text } = item else {
                            return Err(unsupported("unmapped media"));
                        };
                        parts.push(json!({"type":"input_text","text":text}));
                    }
                    Value::Array(parts)
                }
            };
            input.push(json!({"role":message.role,"content":content}));
        }
        let mut body = json!({"model":self.model,"store":false,"include":["reasoning.encrypted_content"],"input":input});
        let mut tools = Vec::new();
        for tool in &base.tools {
            let name = names
                .to_provider(&tool.name)
                .ok_or_else(|| unsupported("unmapped tool"))?;
            let mut parameters = json!(tool.parameters);
            parameters["additionalProperties"] = json!(false);
            tools.push(json!({"type":"function","name":name,"description":tool.description,"parameters":parameters,"strict":true}));
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        Ok(body)
    }

    fn parse_turn(&self, base: &CanonicalPayload, response: &Value) -> AdapterResult<TurnEnvelope> {
        check_envelope(PROVIDER, response)?;
        nonblank(&response["id"])?;
        if response["object"] != "response"
            || response["status"] != "completed"
            || response["model"] != self.model
            || response.get("choices").is_some()
            || !response["refusal"].is_null()
            || !response["previous_response_id"].is_null()
        {
            return Err(malformed());
        }
        let names = self.capabilities(base)?;
        let mut item_ids = HashSet::new();
        let mut call_ids = HashSet::new();
        let mut blocks = Vec::new();
        let mut has_message = false;
        for item in response["output"].as_array().ok_or_else(malformed)? {
            check_envelope(PROVIDER, item)?;
            if !item_ids.insert(nonblank(&item["id"])?) {
                return Err(malformed());
            }
            blocks.push(match item["type"].as_str() {
                Some("reasoning") => {
                    fields(
                        item,
                        &["type", "id", "status", "summary", "encrypted_content"],
                    )?;
                    nonblank(&item["encrypted_content"])?;
                    for part in item["summary"].as_array().ok_or_else(malformed)? {
                        fields(part, &["type", "text"])?;
                        if part["type"] != "summary_text" || !part["text"].is_string() {
                            return Err(malformed());
                        }
                    }
                    AssistantBlock::Protected(item.clone())
                }
                Some("message") => {
                    has_message = true;
                    AssistantBlock::ResponseMessage(message_text(item)?, item.clone())
                }
                Some("function_call") => {
                    fields(
                        item,
                        &["type", "id", "status", "call_id", "name", "arguments"],
                    )?;
                    let id = nonblank(&item["call_id"])?;
                    if !call_ids.insert(id) {
                        return Err(malformed());
                    }
                    let name = nonblank(&item["name"])?;
                    let canonical = names
                        .to_canonical(name)
                        .ok_or_else(|| AdapterError::UnknownToolCall(name.into()))?;
                    let Value::Object(arguments) =
                        decode_json(nonblank(&item["arguments"])?.as_bytes())?
                    else {
                        return Err(malformed());
                    };
                    AssistantBlock::Call(
                        CanonicalToolCall {
                            name: canonical.into(),
                            arguments,
                            id: Some(id.into()),
                        },
                        item.clone(),
                    )
                }
                _ => return Err(malformed()),
            });
        }
        if !has_message && call_ids.is_empty() {
            return Err(malformed());
        }
        Ok(TurnEnvelope { blocks })
    }
}
