//! OpenAI-compatible chat completions.
//!
//! One adapter covers OpenAI itself and every service that speaks the same
//! wire format — DeepSeek, Together, vLLM, llama.cpp's server, LM Studio.

use crate::{
    AdapterError, AdapterResult, CanonicalToolCall, ProviderAdapter, ProviderTurn, ToolNameMap,
};
use fct_render::{CanonicalPayload, Content};

/// Provider tool names are restricted to `[A-Za-z0-9_-]`, so the `.` in a
/// canonical `Interface.fn` name cannot survive as-is.
const NAME_SEPARATOR: &str = "__";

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

    /// `WeatherAPI.get` -> `WeatherAPI__get`.
    ///
    /// Reversible as long as no canonical name already contains the separator,
    /// which is checked; a name that cannot round-trip is refused rather than
    /// silently flattened.
    fn mangle(canonical: &str) -> AdapterResult<String> {
        if canonical.contains(NAME_SEPARATOR) {
            return Err(AdapterError::UnrepresentableToolName {
                name: canonical.to_string(),
                reason: format!("contains the reserved separator '{NAME_SEPARATOR}'"),
            });
        }

        let mangled = canonical.replace('.', NAME_SEPARATOR);
        if !mangled
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(AdapterError::UnrepresentableToolName {
                name: canonical.to_string(),
                reason: "provider tool names allow only [A-Za-z0-9_-]".to_string(),
            });
        }
        if mangled.len() > 64 {
            return Err(AdapterError::UnrepresentableToolName {
                name: canonical.to_string(),
                reason: "provider tool names are limited to 64 characters".to_string(),
            });
        }

        Ok(mangled)
    }

    fn name_map(canonical: &CanonicalPayload) -> AdapterResult<ToolNameMap> {
        ToolNameMap::build(canonical.tools.iter().map(|t| t.name.clone()), |name| {
            Self::mangle(name)
        })
    }

    fn content_to_json(content: &Content) -> serde_json::Value {
        match content {
            Content::Text(text) => serde_json::Value::String(text.clone()),
            Content::Items(items) => serde_json::to_value(items).unwrap_or(serde_json::Value::Null),
        }
    }
}

impl ProviderAdapter for OpenAiCompatAdapter {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn render_request(&self, canonical: &CanonicalPayload) -> AdapterResult<serde_json::Value> {
        let names = Self::name_map(canonical)?;

        // §18.1.2 fixes message order; it is carried across as-is.
        let messages: Vec<serde_json::Value> = canonical
            .messages
            .iter()
            .map(|message| {
                serde_json::json!({
                    "role": message.role,
                    "content": Self::content_to_json(&message.content),
                })
            })
            .collect();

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

    fn parse_response(
        &self,
        canonical: &CanonicalPayload,
        response: &serde_json::Value,
    ) -> AdapterResult<ProviderTurn> {
        let names = Self::name_map(canonical)?;

        let message = response
            .pointer("/choices/0/message")
            .ok_or_else(|| AdapterError::MalformedResponse("no choices[0].message".to_string()))?;

        let text = message
            .get("content")
            .and_then(|c| c.as_str())
            .map(str::to_string);

        let mut tool_calls = Vec::new();
        if let Some(calls) = message.get("tool_calls").and_then(|c| c.as_array()) {
            for call in calls {
                let provider_name = call
                    .pointer("/function/name")
                    .and_then(|n| n.as_str())
                    .ok_or_else(|| {
                        AdapterError::MalformedResponse("tool call without function.name".into())
                    })?;

                // The guard decides on the canonical name, so a call that does
                // not map back to one this request exposed is refused here
                // rather than guessed at.
                let canonical_name = names
                    .to_canonical(provider_name)
                    .ok_or_else(|| AdapterError::UnknownToolCall(provider_name.to_string()))?;

                let raw_arguments = call
                    .pointer("/function/arguments")
                    .and_then(|a| a.as_str())
                    .unwrap_or("{}");
                let arguments: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_str(raw_arguments).map_err(|e| {
                        AdapterError::MalformedResponse(format!(
                            "tool call arguments are not a JSON object: {e}"
                        ))
                    })?;

                tool_calls.push(CanonicalToolCall {
                    name: canonical_name.to_string(),
                    arguments,
                    id: call.get("id").and_then(|i| i.as_str()).map(str::to_string),
                });
            }
        }

        Ok(ProviderTurn { text, tool_calls })
    }
}
