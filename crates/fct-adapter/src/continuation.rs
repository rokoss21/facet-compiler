//! RFC 0004: offline continuation state. No I/O, policy decisions or tool execution.
use crate::{AdapterError, AdapterResult, CanonicalToolCall, ProviderAdapter, ProviderTurn};
use fct_render::CanonicalPayload;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

pub const TURN_VERSION: &str = "facet.turn/1";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TurnProfile {
    Chat,
    Messages,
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
    Call(CanonicalToolCall, Value),
    Protected(Value),
}

impl TurnEnvelope {
    pub fn projection(&self) -> ProviderTurn {
        let mut turn = ProviderTurn::default();
        for block in &self.blocks {
            match block {
                AssistantBlock::Text(part) => {
                    turn.text.get_or_insert_with(String::new).push_str(part)
                }
                AssistantBlock::Call(call, _) => turn.tool_calls.push(call.clone()),
                AssistantBlock::Protected(_) => {}
            }
        }
        turn
    }

    fn into_native(self, profile: TurnProfile) -> AdapterResult<Value> {
        let mut chat_text = None;
        let mut blocks = Vec::with_capacity(self.blocks.len());
        for block in self.blocks {
            match (profile, block) {
                (_, AssistantBlock::Call(_, native)) => blocks.push(native),
                (TurnProfile::Messages, AssistantBlock::Protected(native)) => blocks.push(native),
                (TurnProfile::Messages, AssistantBlock::Text(text)) => {
                    blocks.push(json!({"type":"text","text":text}))
                }
                (TurnProfile::Chat, AssistantBlock::Text(text))
                    if blocks.is_empty() && chat_text.is_none() =>
                {
                    chat_text = Some(text)
                }
                _ => return Err(unsupported("assistant block not representable in Chat")),
            }
        }
        Ok(match profile {
            TurnProfile::Chat => {
                json!({"role":"assistant","content":chat_text,"tool_calls":blocks})
            }
            TurnProfile::Messages => json!({"role":"assistant","content":blocks}),
        })
    }
}
enum State {
    Ready,
    Pending { assistant: Value, ids: Vec<String> },
    Closed,
}

/// One immutable base, provider and model. Only complete exchanges enter the
/// native request. A failed operation closes the session, not a retry prompt.
pub struct ToolSession {
    adapter: Box<dyn ProviderAdapter>,
    profile: TurnProfile,
    canonical: CanonicalPayload,
    request: Value,
    seen: HashSet<String>,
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
        if !request["messages"].is_array()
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
            request,
            seen: HashSet::new(),
            state: State::Ready,
        })
    }

    /// Provider-bound content, not a loggable or portable transcript.
    pub fn request(&self) -> AdapterResult<&Value> {
        match self.state {
            State::Ready => Ok(&self.request),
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
        let envelope = self.adapter.parse_turn(&self.canonical, raw)?;
        let turn = envelope.projection();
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
        let assistant = envelope.into_native(self.profile)?;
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
        let messages = self.request["messages"]
            .as_array_mut()
            .ok_or_else(|| unsupported("missing message array"))?;
        messages.push(assistant);
        match self.profile {
            TurnProfile::Chat => messages.extend(results),
            TurnProfile::Messages => messages.push(json!({"role":"user","content":results})),
        }
        self.state = State::Ready;
        Ok(())
    }
}
