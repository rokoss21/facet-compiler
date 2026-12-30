//! RFC 0004: offline continuation state. No I/O, policy decisions or tool execution.
use crate::{AdapterError, AdapterResult, CanonicalToolCall, ProviderAdapter, ProviderTurn};
use fct_render::{count_facet_units, CanonicalPayload, Content, ContentItem};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

pub const TURN_VERSION: &str = "facet.turn/1";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TurnProfile {
    Chat,
    Messages,
    Responses,
}

impl TurnProfile {
    fn history_key(self) -> &'static str {
        match self {
            Self::Chat | Self::Messages => "messages",
            Self::Responses => "input",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ToolReply {
    pub id: String,
    #[serde(flatten)]
    pub outcome: ToolOutcome,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolOutcome {
    ToolResult {
        value: Value,
    },
    /// Explicitly recoverable host label, never a handler exception.
    ToolError {
        code: String,
    },
}

impl ToolReply {
    fn native(&self, profile: TurnProfile) -> AdapterResult<Value> {
        let is_error = if let ToolOutcome::ToolError { code } = &self.outcome {
            if code.is_empty()
                || code.len() > 64
                || !code
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            {
                return Err(unsupported("invalid tool error label"));
            }
            true
        } else {
            false
        };
        let content = serde_json::to_string(&self.outcome)
            .map_err(|_| unsupported("unrepresentable tool reply"))?;
        Ok(match profile {
            TurnProfile::Responses => {
                json!({"type":"function_call_output","call_id":self.id,"output":content})
            }
            TurnProfile::Chat => json!({"role":"tool","tool_call_id":self.id,"content":content}),
            TurnProfile::Messages => json!({
                "type":"tool_result","tool_use_id":self.id,"content":content,"is_error":is_error,
            }),
        })
    }
}

fn unsupported(reason: &str) -> AdapterError {
    AdapterError::UnsupportedRequest(reason.into())
}

/// Ordered assistant side of a facet.turn/1 exchange. The native call is
/// retained alongside its validated canonical identity to preserve argument
/// encoding. Protected blocks have no public display or serialization path.
pub struct TurnEnvelope {
    pub(crate) blocks: Vec<AssistantBlock>,
}

pub(crate) enum AssistantBlock {
    Text(String),
    ResponseMessage(String, Value),
    Call(CanonicalToolCall, Value),
    Protected(Value),
}

impl TurnEnvelope {
    pub fn projection(&self) -> ProviderTurn {
        let mut turn = ProviderTurn::default();
        for block in &self.blocks {
            match block {
                AssistantBlock::Text(part) | AssistantBlock::ResponseMessage(part, _) => {
                    turn.text.get_or_insert_with(String::new).push_str(part)
                }
                AssistantBlock::Call(call, _) => turn.tool_calls.push(call.clone()),
                AssistantBlock::Protected(_) => {}
            }
        }
        turn
    }

    fn into_native(self, profile: TurnProfile) -> AdapterResult<Vec<Value>> {
        let mut chat_text = None;
        let mut blocks = Vec::with_capacity(self.blocks.len());
        for block in self.blocks {
            match (profile, block) {
                (_, AssistantBlock::Call(_, native)) => blocks.push(native),
                (
                    TurnProfile::Messages | TurnProfile::Responses,
                    AssistantBlock::Protected(native),
                )
                | (TurnProfile::Responses, AssistantBlock::ResponseMessage(_, native)) => {
                    blocks.push(native)
                }
                (TurnProfile::Messages, AssistantBlock::Text(text)) => {
                    blocks.push(json!({"type":"text","text":text}))
                }
                (TurnProfile::Chat, AssistantBlock::Text(text))
                    if blocks.is_empty() && chat_text.is_none() =>
                {
                    chat_text = Some(text)
                }
                _ => return Err(unsupported("assistant block not representable in profile")),
            }
        }
        Ok(match profile {
            TurnProfile::Chat => {
                vec![json!({"role":"assistant","content":chat_text,"tool_calls":blocks})]
            }
            TurnProfile::Messages => vec![json!({"role":"assistant","content":blocks})],
            TurnProfile::Responses => blocks,
        })
    }
}

// The rendered base has already been packed. Keep it and all subsequent
// exchanges intact; never truncate a correlation ID, signature or result.
fn remaining_budget(base: &CanonicalPayload) -> AdapterResult<usize> {
    let mut left = base.metadata.budget_units;
    let mut charge = |s: &str| -> AdapterResult<()> {
        left = left
            .checked_sub(count_facet_units(s))
            .ok_or(AdapterError::ContextBudget)?;
        Ok(())
    };
    for message in &base.messages {
        match &message.content {
            Content::Text(s) => charge(s)?,
            Content::Items(items) => {
                for item in items {
                    let ContentItem::Text { text } = item else {
                        return Err(unsupported("unmapped media"));
                    };
                    // Same as phase 4 for {type:"text", text:<value>}.
                    for part in ["type", "text", "text", text.as_str()] {
                        charge(part)?;
                    }
                }
            }
        }
    }
    Ok(left)
}

fn charge_message(left: usize, message: &Value) -> AdapterResult<usize> {
    let compact =
        serde_json::to_string(message).map_err(|_| unsupported("unrepresentable continuation"))?;
    left.checked_sub(count_facet_units(&compact))
        .ok_or(AdapterError::ContextBudget)
}

enum State {
    Ready,
    Pending {
        assistant: Vec<Value>,
        ids: Vec<String>,
    },
    Closed,
}

/// One immutable base, provider and model. Only complete exchanges enter the
/// native request. A failed operation closes the session, not a retry prompt.
pub struct ToolSession {
    adapter: Box<dyn ProviderAdapter>,
    profile: TurnProfile,
    canonical: CanonicalPayload,
    base_request: Value,
    history: Vec<Value>,
    remaining: usize,
    request: Value,
    seen: HashSet<String>,
    seen_items: HashSet<String>,
    state: State,
}

impl ToolSession {
    pub fn new(adapter: Box<dyn ProviderAdapter>, base: &CanonicalPayload) -> AdapterResult<Self> {
        let profile = adapter
            .turn_profile()
            .ok_or_else(|| unsupported("adapter has no continuation profile"))?;
        if base.metadata.target_provider_id != adapter.provider_id() {
            return Err(unsupported("canonical target does not match adapter"));
        }
        let request = adapter.render_request(base)?;
        if !request[profile.history_key()].is_array()
            || request["model"]
                .as_str()
                .is_none_or(|m| m.trim().is_empty())
        {
            return Err(unsupported("expected a model and message array"));
        }
        Ok(Self {
            adapter,
            profile,
            canonical: base.clone(),
            base_request: request.clone(),
            history: vec![],
            remaining: remaining_budget(base)?,
            request,
            seen: HashSet::new(),
            seen_items: HashSet::new(),
            state: State::Ready,
        })
    }

    fn render_base(&self) -> AdapterResult<Value> {
        if self.adapter.turn_profile() != Some(self.profile)
            || self.adapter.provider_id() != self.canonical.metadata.target_provider_id
        {
            return Err(unsupported("session provider changed"));
        }
        let base = self.adapter.render_request(&self.canonical)?;
        if base != self.base_request {
            return Err(unsupported("session model or base changed"));
        }
        Ok(base)
    }

    /// Provider-bound content, not a loggable or portable transcript.
    pub fn request(&self) -> AdapterResult<&Value> {
        match self.state {
            State::Ready => {
                self.render_base()?;
                Ok(&self.request)
            }
            _ => Err(unsupported("session is not ready for a request")),
        }
    }

    /// Decode the entire assistant response before exposing any call to the host.
    pub fn accept(&mut self, raw: &Value) -> AdapterResult<ProviderTurn> {
        if !matches!(
            std::mem::replace(&mut self.state, State::Closed),
            State::Ready
        ) {
            return Err(unsupported("unexpected assistant turn"));
        }
        self.render_base()?;
        let envelope = self.adapter.parse_turn(&self.canonical, raw)?;
        let turn = envelope.projection();
        let assistant = envelope.into_native(self.profile)?;
        if self.profile == TurnProfile::Responses {
            for item in &assistant {
                if item["id"]
                    .as_str()
                    .is_none_or(|id| !self.seen_items.insert(id.to_owned()))
                {
                    return Err(AdapterError::MalformedResponse(
                        "missing or reused output item ID".into(),
                    ));
                }
            }
        }
        if turn.tool_calls.is_empty() {
            return Ok(turn);
        }
        let mut ids = Vec::with_capacity(turn.tool_calls.len());
        for call in &turn.tool_calls {
            let id = call.id.as_deref().unwrap_or_default();
            if id.trim().is_empty() || !self.seen.insert(id.to_owned()) {
                return Err(AdapterError::MalformedResponse(
                    "missing or reused tool call ID".into(),
                ));
            }
            ids.push(id.to_owned());
        }
        self.remaining = assistant.iter().try_fold(self.remaining, charge_message)?;
        self.state = State::Pending { assistant, ids };
        Ok(turn)
    }

    /// Host supplies all validated replies together, in original call order.
    pub fn finish(&mut self, replies: &[ToolReply]) -> AdapterResult<()> {
        let State::Pending { assistant, ids } = std::mem::replace(&mut self.state, State::Closed)
        else {
            return Err(unsupported("no pending tool turn"));
        };
        if ids.iter().ne(replies.iter().map(|r| &r.id)) {
            return Err(unsupported("tool reply IDs do not match the pending turn"));
        }
        let results = replies
            .iter()
            .map(|r| r.native(self.profile))
            .collect::<AdapterResult<Vec<_>>>()?;
        let results = match self.profile {
            TurnProfile::Chat | TurnProfile::Responses => results,
            TurnProfile::Messages => vec![json!({"role":"user","content":results})],
        };
        let remaining = results.iter().try_fold(self.remaining, charge_message)?;
        let mut next = self.render_base()?;
        let mut exchange = assistant;
        exchange.extend(results);
        let messages = next[self.profile.history_key()]
            .as_array_mut()
            .ok_or_else(|| unsupported("missing message array"))?;
        messages.extend(self.history.iter().chain(&exchange).cloned());
        self.history.extend(exchange);
        self.remaining = remaining;
        self.request = next;
        self.state = State::Ready;
        Ok(())
    }
}
