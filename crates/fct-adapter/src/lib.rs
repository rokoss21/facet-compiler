//! Provider adapters: Canonical JSON in, a vendor's request out, and the
//! vendor's answer back in canonical terms.
//!
//! The point of Canonical JSON is that FACET stops at the boundary and the
//! vendor's shape starts after it. An adapter is that boundary made explicit,
//! and it carries obligations rather than conveniences — see
//! [`ProviderAdapter`].
//!
//! Nothing here performs I/O. Translation is pure and therefore testable
//! against recorded responses, which is how a "does this preserve canonical
//! semantics" claim can be checked at all.

use fct_render::{CanonicalPayload, Content, ContentItem};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use thiserror::Error;

pub mod anthropic;
mod continuation;
mod ingress;
pub mod openai;
mod responses;
mod schema;

pub use anthropic::AnthropicMessagesAdapter;
pub use continuation::{
    ToolOutcome, ToolReply, ToolSession, TurnEnvelope, TurnProfile, TURN_VERSION,
};
pub use ingress::{decode_json, MAX_JSON_BYTES};
pub use openai::OpenAiCompatAdapter;
pub use responses::OpenAiResponsesAdapter;

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("X.adapter.UNREPRESENTABLE_TOOL_NAME: tool name '{name}' cannot be represented for this provider: {reason}")]
    UnrepresentableToolName { name: String, reason: String },

    #[error(
        "X.adapter.AMBIGUOUS_TOOL_NAME: provider tool name '{provider_name}' maps to more than one canonical tool: {canonical:?}"
    )]
    AmbiguousToolName {
        provider_name: String,
        canonical: Vec<String>,
    },

    #[error("X.adapter.UNKNOWN_TOOL_CALL: provider returned a tool call for '{0}', which is not a tool this request exposed")]
    UnknownToolCall(String),

    #[error("X.adapter.MALFORMED_RESPONSE: malformed provider response: {0}")]
    MalformedResponse(String),

    #[error("X.adapter.REJECTED_TURN: {provider} rejected or incomplete turn: {reason}")]
    RejectedTurn { provider: String, reason: String },

    #[error("X.adapter.UNSUPPORTED_REQUEST: unsupported provider request: {0}")]
    UnsupportedRequest(String),

    #[error("X.adapter.CONTEXT_BUDGET: recorded context budget exceeded")]
    ContextBudget,
}

pub type AdapterResult<T> = Result<T, AdapterError>;

impl AdapterError {
    /// Only export known status labels, never provider-supplied text or tool names.
    pub fn public_reason(&self) -> &str {
        match self {
            Self::RejectedTurn { reason, .. } => match reason.as_str() {
                "incomplete" | "failed" | "cancelled" => reason,
                "schema_enforcement_failed"
                | "length"
                | "max_tokens"
                | "content_filter"
                | "refusal"
                | "pause_turn"
                | "stop_sequence"
                | "provider_error"
                | "model_context_window_exceeded" => reason,
                _ => "unsupported_terminal_status",
            },
            Self::UnrepresentableToolName { .. } => "unrepresentable_tool_name",
            Self::AmbiguousToolName { .. } => "ambiguous_tool_name",
            Self::UnknownToolCall(_) => "unknown_tool_call",
            Self::MalformedResponse(_) => "malformed_response",
            Self::UnsupportedRequest(_) => "unsupported_request",
            Self::ContextBudget => "context_budget_exceeded",
        }
    }
}

/// A tool call as the provider reported it, translated back into canonical terms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalToolCall {
    /// Canonical identifier form `Interface.fn` (§16.2.6) — the string the
    /// guard and the policy both match on.
    pub name: String,
    pub arguments: serde_json::Map<String, serde_json::Value>,
    pub id: Option<String>,
}

/// Display/dispatch projection only. Use ToolSession to preserve native block order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderTurn {
    pub text: Option<String>,
    pub tool_calls: Vec<CanonicalToolCall>,
}

/// What a provider adapter must do.
///
/// The obligations, in the order they bite:
///
/// 1. **Preserve message order and roles.** §18.1.2 fixes canonical order;
///    an adapter may not reorder, merge or drop messages.
/// 2. **Preserve tool identity.** Canonical tool names are `Interface.fn`
///    (§16.2.6). Most providers restrict names to `[A-Za-z0-9_-]`, so the
///    adapter must mangle — and the mangling must be reversible, because the
///    guard decides on the canonical name. If two canonical names collide
///    under mangling, that is an error, never a guess.
/// 3. **Preserve schemas.** Parameter schemas come from Appendix D and go
///    across without weakening constraints. A strict profile may make
///    the closed operation parameter list explicit on the wire.
/// 4. **Attribute the target.** `provider_id` is what belongs in
///    `metadata.target_provider_id`, so a canonical payload records which
///    boundary it was rendered for.
pub trait ProviderAdapter {
    /// Stable identifier for this target, e.g. `openai-compat.v1`.
    fn provider_id(&self) -> &str;

    /// Opt in to a recorded continuation dialect, independently of deployment ID.
    fn turn_profile(&self) -> Option<TurnProfile> {
        None
    }

    /// Render a canonical payload into the provider's request body.
    fn render_request(&self, canonical: &CanonicalPayload) -> AdapterResult<serde_json::Value>;

    /// Translate a provider response back into canonical terms. Decode raw
    /// envelopes with `decode_json` first; a Value cannot preserve duplicates.
    fn parse_response(
        &self,
        canonical: &CanonicalPayload,
        response: &serde_json::Value,
    ) -> AdapterResult<ProviderTurn> {
        Ok(self.parse_turn(canonical, response)?.projection())
    }

    /// Preserve ordered blocks for a provider-bound session. Single-shot
    /// adapters can still implement just `parse_response`.
    fn parse_turn(
        &self,
        _canonical: &CanonicalPayload,
        _response: &serde_json::Value,
    ) -> AdapterResult<TurnEnvelope> {
        Err(AdapterError::UnsupportedRequest(
            "continuation not supported".into(),
        ))
    }
}

/// Two-way mapping between canonical tool names and provider-safe ones.
///
/// Built per request from the payload's own tools, so a call the request never
/// exposed has nowhere to resolve to.
#[derive(Debug, Default)]
pub struct ToolNameMap {
    to_provider: HashMap<String, String>,
    to_canonical: HashMap<String, String>,
}

impl ToolNameMap {
    fn for_request(canonical: &CanonicalPayload) -> AdapterResult<Self> {
        // §18.1.2 applies to the compiled base, not the session's native turn history.
        let mut previous = 0;
        for message in &canonical.messages {
            let rank = match message.role.as_str() {
                "system" => 0,
                "user" => 1,
                "assistant" => 2,
                _ => {
                    return Err(AdapterError::UnsupportedRequest(
                        "unknown canonical role".into(),
                    ))
                }
            };
            if rank < previous {
                return Err(AdapterError::UnsupportedRequest(
                    "noncanonical message order".into(),
                ));
            }
            previous = rank;
            if let Content::Items(items) = &message.content {
                if items
                    .iter()
                    .any(|item| !matches!(item, ContentItem::Text { .. }))
                {
                    return Err(AdapterError::UnsupportedRequest(
                        "media requires explicit host mapping".into(),
                    ));
                }
            }
        }
        let names = Self::build(
            canonical.tools.iter().map(|t| t.name.clone()),
            mangle_tool_name,
        )?;
        for tool in &canonical.tools {
            schema::check(&tool.parameters)?;
        }
        Ok(names)
    }

    /// Build the mapping, refusing collisions rather than resolving them.
    pub fn build(
        canonical_names: impl IntoIterator<Item = String>,
        mangle: impl Fn(&str) -> AdapterResult<String>,
    ) -> AdapterResult<Self> {
        let mut map = ToolNameMap::default();
        let mut collisions: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for canonical in canonical_names {
            let provider = mangle(&canonical)?;
            collisions
                .entry(provider.clone())
                .or_default()
                .push(canonical.clone());
            map.to_provider.insert(canonical.clone(), provider.clone());
            map.to_canonical.insert(provider, canonical);
        }

        for (provider_name, canonical) in collisions {
            if canonical.len() > 1 {
                return Err(AdapterError::AmbiguousToolName {
                    provider_name,
                    canonical,
                });
            }
        }

        Ok(map)
    }

    pub fn to_provider(&self, canonical: &str) -> Option<&str> {
        self.to_provider.get(canonical).map(String::as_str)
    }

    pub fn to_canonical(&self, provider: &str) -> Option<&str> {
        self.to_canonical.get(provider).map(String::as_str)
    }
}

/// Reversible tool-name encoding for providers accepting 64 ASCII characters.
pub(crate) fn mangle_tool_name(canonical: &str) -> AdapterResult<String> {
    const SEPARATOR: &str = "__";
    let (interface, function) =
        canonical
            .split_once('.')
            .ok_or_else(|| AdapterError::UnrepresentableToolName {
                name: canonical.into(),
                reason: "expected Interface.fn".into(),
            })?;
    if !schema::identifier(interface)
        || !schema::identifier(function)
        || canonical.contains(SEPARATOR)
    {
        return Err(AdapterError::UnrepresentableToolName {
            name: canonical.into(),
            reason: "expected two FACET identifiers without the reserved separator".into(),
        });
    }
    let mangled = canonical.replace('.', SEPARATOR);
    if mangled.len() > 64 {
        return Err(AdapterError::UnrepresentableToolName {
            name: canonical.into(),
            reason: "provider permits at most 64 ASCII characters".into(),
        });
    }
    Ok(mangled)
}

/// An explicit failure takes precedence over a nested, successful-looking stop.
pub(crate) fn check_envelope(provider: &str, value: &serde_json::Value) -> AdapterResult<()> {
    if value.get("error").is_some_and(|error| !error.is_null()) {
        return Err(rejected_turn(provider, "provider_error"));
    }
    if value
        .get("incomplete_details")
        .is_some_and(|details| !details.is_null())
    {
        return Err(rejected_turn(provider, "incomplete"));
    }
    if let Some(status) = value.get("status") {
        if status.as_str() != Some("completed") {
            return Err(rejected_turn(
                provider,
                status.as_str().unwrap_or("unknown"),
            ));
        }
    }
    Ok(())
}

pub(crate) fn rejected_turn(provider: &str, reason: &str) -> AdapterError {
    AdapterError::RejectedTurn {
        provider: provider.into(),
        reason: reason.into(),
    }
}
