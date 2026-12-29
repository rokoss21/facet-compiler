//! OpenAI-compatible chat completions.
//!
//! Offline Chat Completions profile, not the separate Responses protocol.

use crate::continuation::AssistantBlock;
use crate::{
    mangle_tool_name, rejected_turn, AdapterError, AdapterResult, CanonicalToolCall,
    ProviderAdapter, ToolNameMap, TurnEnvelope,
};
use fct_render::{CanonicalPayload, Content, ContentItem};
use serde_json::Value;
use std::collections::HashSet;

pub struct OpenAiCompatAdapter {
    model: String,
    provider_id: String,
}

impl OpenAiCompatAdapter {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            provider_id: "openai-compat.v1".to_string(),
        }
    }

    /// Distinguish one deployment from another where it matters for hashes.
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

    fn content_to_json(content: &Content) -> AdapterResult<Value> {
        match content {
            Content::Text(text) => Ok(Value::String(text.clone())),
            Content::Items(items) => {
                let mut blocks = Vec::new();
                for item in items {
                    match item {
                        ContentItem::Text { text } => {
                            blocks.push(serde_json::json!({"type":"text", "text":text}))
                        }
                        _ => {
                            return Err(AdapterError::UnsupportedRequest(
                                "OpenAI-compatible canonical media needs explicit host mapping"
                                    .into(),
                            ))
                        }
                    }
                }
                Ok(Value::Array(blocks))
            }
        }
    }
}

impl ProviderAdapter for OpenAiCompatAdapter {
    fn turn_profile(&self) -> Option<crate::TurnProfile> {
        Some(crate::TurnProfile::Chat)
    }

    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn render_request(&self, canonical: &CanonicalPayload) -> AdapterResult<serde_json::Value> {
        let names = Self::name_map(canonical)?;

        // §18.1.2 fixes message order; it is carried across as-is.
        let messages: Vec<Value> = canonical
            .messages
            .iter()
            .map(|message| {
                if !matches!(message.role.as_str(), "system" | "user" | "assistant") {
                    return Err(AdapterError::UnsupportedRequest(
                        "unknown canonical role".into(),
                    ));
                }
                Ok(serde_json::json!({
                    "role": message.role,
                    "content": Self::content_to_json(&message.content)?,
                }))
            })
            .collect::<AdapterResult<_>>()?;

        let tools: Vec<serde_json::Value> = canonical
            .tools
            .iter()
            .map(|tool| {
                let provider_name = names
                    .to_provider(&tool.name)
                    .expect("every canonical tool is in the map");
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": provider_name,
                        "description": tool.description,
                        // Appendix D schema crosses the boundary unchanged.
                        "parameters": tool.parameters,
                    }
                })
            })
            .collect();

        let mut request = serde_json::json!({
            "model": self.model,
            "messages": messages,
        });

        if !tools.is_empty() {
            request["tools"] = serde_json::Value::Array(tools);
        }

        Ok(request)
    }

    fn parse_turn(
        &self,
        canonical: &CanonicalPayload,
        response: &serde_json::Value,
    ) -> AdapterResult<TurnEnvelope> {
        crate::check_envelope(self.provider_id(), response)?;
        let choices = response
            .get("choices")
            .and_then(Value::as_array)
            .ok_or_else(|| AdapterError::MalformedResponse("missing choices array".into()))?;
        if choices.len() != 1 {
            return Err(AdapterError::MalformedResponse(
                "expected exactly one choice".into(),
            ));
        }
        let choice = &choices[0];
        crate::check_envelope(self.provider_id(), choice)?;
        let finish = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AdapterError::MalformedResponse("missing terminal finish_reason".into())
            })?;
        if !matches!(finish, "stop" | "tool_calls") {
            return Err(rejected_turn(self.provider_id(), finish));
        }
        let names = Self::name_map(canonical)?;
        let message = choice
            .get("message")
            .and_then(Value::as_object)
            .ok_or_else(|| AdapterError::MalformedResponse("no choices[0].message".into()))?;
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            return Err(AdapterError::MalformedResponse(
                "expected assistant response".into(),
            ));
        }
        if let Some(refusal) = message.get("refusal") {
            if !refusal.is_null() && refusal.as_str() != Some("") {
                return Err(rejected_turn(self.provider_id(), "refusal"));
            }
        }
        if message.iter().any(|(key, value)| {
            !matches!(key.as_str(), "role" | "content" | "refusal" | "tool_calls")
                && !value.is_null()
        }) {
            return Err(AdapterError::MalformedResponse(
                "unsupported assistant content".into(),
            ));
        }
        let text = match message.get("content") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            _ => {
                return Err(AdapterError::MalformedResponse(
                    "assistant content must be text or null".into(),
                ))
            }
        };
        let empty = Vec::new();
        let raw_calls = match message.get("tool_calls") {
            None | Some(Value::Null) => &empty,
            Some(Value::Array(calls)) => calls,
            _ => {
                return Err(AdapterError::MalformedResponse(
                    "tool_calls must be an array".into(),
                ))
            }
        };
        if (finish == "tool_calls") != !raw_calls.is_empty() {
            return Err(AdapterError::MalformedResponse(
                "finish_reason disagrees with tool calls".into(),
            ));
        }
        if finish == "stop" && text.as_deref().unwrap_or_default().is_empty() {
            return Err(AdapterError::MalformedResponse(
                "empty completed turn".into(),
            ));
        }
        let mut blocks = Vec::new();
        if let Some(text) = text {
            blocks.push(AssistantBlock::Text(text));
        }
        let mut ids = HashSet::new();
        for call in raw_calls {
            if call.get("type").and_then(Value::as_str) != Some("function")
                || call.as_object().is_none_or(|obj| obj.len() != 3)
                || call["function"]
                    .as_object()
                    .is_none_or(|obj| obj.len() != 2)
            {
                return Err(AdapterError::MalformedResponse(
                    "unsupported tool call type".into(),
                ));
            }
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| AdapterError::MalformedResponse("missing tool call id".into()))?;
            if !ids.insert(id) {
                return Err(AdapterError::MalformedResponse(
                    "duplicate tool call id".into(),
                ));
            }
            let provider_name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AdapterError::MalformedResponse("tool call without function.name".into())
                })?;
            let canonical_name = names
                .to_canonical(provider_name)
                .ok_or_else(|| AdapterError::UnknownToolCall(provider_name.into()))?;
            let raw = call
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AdapterError::MalformedResponse("missing JSON string function.arguments".into())
                })?;
            let Value::Object(arguments) = crate::decode_json(raw.as_bytes())? else {
                return Err(AdapterError::MalformedResponse(
                    "tool call arguments must be a JSON object".into(),
                ));
            };
            blocks.push(AssistantBlock::Call(
                CanonicalToolCall {
                    name: canonical_name.into(),
                    arguments,
                    id: Some(id.into()),
                },
                call.clone(),
            ));
        }
        Ok(TurnEnvelope { blocks })
    }
}
