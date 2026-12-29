//! Native Anthropic Messages translation for recorded, client-tool turns.
//! No HTTP, streaming or server tools are implemented here.
use crate::continuation::AssistantBlock;
use crate::{
    mangle_tool_name, rejected_turn, AdapterError, AdapterResult, CanonicalToolCall,
    ProviderAdapter, ToolNameMap, TurnEnvelope,
};
use fct_render::{CanonicalPayload, Content, ContentItem};
use serde_json::{json, Value};
use std::collections::HashSet;

pub struct AnthropicMessagesAdapter {
    model: String,
    max_tokens: usize,
    provider_id: String,
}

impl AnthropicMessagesAdapter {
    pub fn new(model: impl Into<String>, max_tokens: usize) -> Self {
        Self {
            model: model.into(),
            max_tokens,
            provider_id: "anthropic-messages.v1".into(),
        }
    }

    pub fn with_provider_id(mut self, provider_id: impl Into<String>) -> Self {
        self.provider_id = provider_id.into();
        self
    }

    fn name_map(canonical: &CanonicalPayload) -> AdapterResult<ToolNameMap> {
        ToolNameMap::build(
            canonical.tools.iter().map(|t| t.name.clone()),
            mangle_tool_name,
        )
    }

    fn blocks(content: &Content) -> AdapterResult<Vec<Value>> {
        match content {
            Content::Text(text) => Ok(vec![json!({"type":"text", "text":text})]),
            Content::Items(items) => items
                .iter()
                .map(|item| match item {
                    ContentItem::Text { text } => Ok(json!({"type":"text", "text":text})),
                    _ => Err(AdapterError::UnsupportedRequest(
                        "Anthropic canonical media needs explicit host mapping".into(),
                    )),
                })
                .collect(),
        }
    }
}

impl ProviderAdapter for AnthropicMessagesAdapter {
    fn turn_profile(&self) -> Option<crate::TurnProfile> {
        Some(crate::TurnProfile::Messages)
    }

    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn render_request(&self, canonical: &CanonicalPayload) -> AdapterResult<Value> {
        if self.model.is_empty() || self.max_tokens == 0 {
            return Err(AdapterError::UnsupportedRequest(
                "Anthropic requires a model and positive max_tokens".into(),
            ));
        }
        let names = Self::name_map(canonical)?;
        let mut system = Vec::new();
        let mut messages = Vec::new();
        for message in &canonical.messages {
            let blocks = Self::blocks(&message.content)?;
            if blocks.is_empty() {
                return Err(AdapterError::UnsupportedRequest(
                    "empty content block list".into(),
                ));
            }
            match message.role.as_str() {
                "system" if messages.is_empty() => system.extend(blocks),
                "system" => {
                    return Err(AdapterError::UnsupportedRequest(
                        "system message after conversation would have to be reordered".into(),
                    ))
                }
                "user" | "assistant" => {
                    messages.push(json!({"role":message.role, "content":blocks}))
                }
                _ => {
                    return Err(AdapterError::UnsupportedRequest(
                        "unknown canonical role".into(),
                    ))
                }
            }
        }
        if messages.is_empty() {
            return Err(AdapterError::UnsupportedRequest(
                "Anthropic requires conversation messages".into(),
            ));
        }
        let mut request =
            json!({"model":self.model, "max_tokens":self.max_tokens, "messages":messages});
        if !system.is_empty() {
            request["system"] = Value::Array(system);
        }
        if !canonical.tools.is_empty() {
            request["tools"] = Value::Array(
                canonical
                    .tools
                    .iter()
                    .map(|tool| {
                        json!({
                            "name":names.to_provider(&tool.name).expect("mapped tool"),
                            "description":tool.description,
                            "input_schema":tool.parameters,
                        })
                    })
                    .collect(),
            );
        }
        Ok(request)
    }

    fn parse_turn(
        &self,
        canonical: &CanonicalPayload,
        response: &Value,
    ) -> AdapterResult<TurnEnvelope> {
        // Read terminal status first. Even a perfectly formed earlier tool block
        // must never escape a failed or incomplete turn into the execution loop.
        crate::check_envelope(self.provider_id(), response)?;
        let stop = response
            .get("stop_reason")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AdapterError::MalformedResponse("missing terminal stop_reason".into())
            })?;
        if !matches!(stop, "end_turn" | "tool_use") {
            return Err(rejected_turn(self.provider_id(), stop));
        }
        if response.get("type").and_then(Value::as_str) != Some("message")
            || response.get("role").and_then(Value::as_str) != Some("assistant")
        {
            return Err(AdapterError::MalformedResponse(
                "expected assistant message".into(),
            ));
        }
        let names = Self::name_map(canonical)?;
        let blocks = response
            .get("content")
            .and_then(Value::as_array)
            .ok_or_else(|| AdapterError::MalformedResponse("missing content block array".into()))?;
        let mut ordered = Vec::with_capacity(blocks.len());
        let mut has_text = false;
        let mut ids = HashSet::new();
        for block in blocks {
            let fields = block.as_object().map_or(0, |object| object.len());
            let nonblank = |key: &str| block[key].as_str().is_some_and(|s| !s.trim().is_empty());
            match block.get("type").and_then(Value::as_str) {
                // Only the session retains these blocks. Never expose them as display text.
                Some("thinking")
                    if fields == 3 && block["thinking"].is_string() && nonblank("signature") =>
                {
                    ordered.push(AssistantBlock::Protected(block.clone()));
                }
                Some("redacted_thinking") if fields == 2 && nonblank("data") => {
                    ordered.push(AssistantBlock::Protected(block.clone()));
                }
                Some("text") if fields == 2 => {
                    let part = block.get("text").and_then(Value::as_str).ok_or_else(|| {
                        AdapterError::MalformedResponse("missing text in content block".into())
                    })?;
                    has_text |= !part.is_empty();
                    ordered.push(AssistantBlock::Text(part.to_owned()));
                }
                Some("tool_use") if fields == 4 => {
                    let provider_name =
                        block.get("name").and_then(Value::as_str).ok_or_else(|| {
                            AdapterError::MalformedResponse("missing tool_use name".into())
                        })?;
                    let name = names
                        .to_canonical(provider_name)
                        .ok_or_else(|| AdapterError::UnknownToolCall(provider_name.into()))?;
                    let id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.trim().is_empty())
                        .ok_or_else(|| {
                            AdapterError::MalformedResponse("missing tool_use id".into())
                        })?;
                    if !ids.insert(id) {
                        return Err(AdapterError::MalformedResponse(
                            "duplicate tool_use id".into(),
                        ));
                    }
                    let arguments = block
                        .get("input")
                        .and_then(Value::as_object)
                        .cloned()
                        .ok_or_else(|| {
                            AdapterError::MalformedResponse(
                                "tool_use input must be an object".into(),
                            )
                        })?;
                    ordered.push(AssistantBlock::Call(
                        CanonicalToolCall {
                            name: name.into(),
                            arguments,
                            id: Some(id.into()),
                        },
                        block.clone(),
                    ));
                }
                _ => {
                    return Err(AdapterError::MalformedResponse(
                        "unsupported Anthropic content block; cannot preserve it".into(),
                    ))
                }
            }
        }
        if (stop == "tool_use") == ids.is_empty() {
            return Err(AdapterError::MalformedResponse(
                "stop_reason disagrees with tool_use blocks".into(),
            ));
        }
        if stop == "end_turn" && !has_text {
            return Err(AdapterError::MalformedResponse(
                "empty completed turn".into(),
            ));
        }
        Ok(TurnEnvelope { blocks: ordered })
    }
}
