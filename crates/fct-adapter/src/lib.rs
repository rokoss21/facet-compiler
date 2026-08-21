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

use fct_render::CanonicalPayload;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;

pub mod openai;

pub use openai::OpenAiCompatAdapter;

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("tool name '{name}' cannot be represented for this provider: {reason}")]
    UnrepresentableToolName { name: String, reason: String },

    #[error(
        "provider tool name '{provider_name}' maps to more than one canonical tool: {canonical:?}"
    )]
    AmbiguousToolName {
        provider_name: String,
        canonical: Vec<String>,
    },

    #[error("provider returned a tool call for '{0}', which is not a tool this request exposed")]
    UnknownToolCall(String),

    #[error("malformed provider response: {0}")]
    MalformedResponse(String),
}

pub type AdapterResult<T> = Result<T, AdapterError>;

/// A tool call as the provider reported it, translated back into canonical terms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalToolCall {
    /// Canonical identifier form `Interface.fn` (§16.2.6) — the string the
    /// guard and the policy both match on.
    pub name: String,
    pub arguments: serde_json::Map<String, serde_json::Value>,
    pub id: Option<String>,
}

/// One turn of a conversation, in canonical terms.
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
///    across unchanged.
/// 4. **Attribute the target.** `provider_id` is what belongs in
///    `metadata.target_provider_id`, so a canonical payload records which
///    boundary it was rendered for.
pub trait ProviderAdapter {
    /// Stable identifier for this target, e.g. `openai-compat.v1`.
    fn provider_id(&self) -> &str;

    /// Render a canonical payload into the provider's request body.
    fn render_request(&self, canonical: &CanonicalPayload) -> AdapterResult<serde_json::Value>;

    /// Translate a provider response back into canonical terms.
    fn parse_response(
        &self,
        canonical: &CanonicalPayload,
        response: &serde_json::Value,
    ) -> AdapterResult<ProviderTurn>;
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
    /// Build the mapping, refusing collisions rather than resolving them.
    pub fn build(
        canonical_names: impl IntoIterator<Item = String>,
        mangle: impl Fn(&str) -> AdapterResult<String>,
    ) -> AdapterResult<Self> {
        let mut map = ToolNameMap::default();
        let mut collisions: HashMap<String, Vec<String>> = HashMap::new();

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
