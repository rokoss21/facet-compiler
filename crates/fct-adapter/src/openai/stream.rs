//! Strict, offline Chat Completions SSE. Only a complete stream yields a turn.
use crate::{
    check_envelope, decode_json, rejected_turn, AdapterError, AdapterResult, OpenAiCompatAdapter,
    ProviderAdapter, TurnEnvelope, TurnProfile, MAX_JSON_BYTES,
};
use fct_render::CanonicalPayload;
use serde_json::{json, Value};

const MAX_CHUNKS: usize = 4096;
const MAX_FRAMES: usize = 4096;
const MAX_FRAME_BYTES: usize = 64 * 1024;
const MAX_CALLS: usize = 128;

fn invalid() -> AdapterError {
    AdapterError::MalformedResponse("invalid or excessive Chat stream".into())
}

fn fields(v: &Value, allowed: &[&str]) -> AdapterResult<()> {
    let map = v.as_object().ok_or_else(invalid)?;
    if map.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(invalid());
    }
    Ok(())
}

fn label(v: &Value) -> AdapterResult<&str> {
    v.as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(invalid)
}

// Decode UTF-8 only after reassembly. EOF is not an event delimiter.
fn data(frame: &[u8]) -> AdapterResult<&[u8]> {
    let line = frame
        .strip_suffix(b"\r\n\r\n")
        .or_else(|| frame.strip_suffix(b"\n\n"))
        .and_then(|s| s.strip_prefix(b"data:"))
        .ok_or_else(invalid)?;
    if line.contains(&b'\r') || line.contains(&b'\n') {
        return Err(invalid());
    }
    Ok(line.strip_prefix(b" ").unwrap_or(line))
}

struct Call {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Assembly {
    id: Option<String>,
    content: Option<String>,
    calls: Vec<Call>,
    finish: Option<String>,
}

impl Assembly {
    fn fragment(&mut self, v: &Value) -> AdapterResult<()> {
        fields(v, &["index", "id", "type", "function"])?;
        let function = &v["function"];
        fields(function, &["name", "arguments"])?;
        let index = v["index"].as_u64().ok_or_else(invalid)?;
        if index == self.calls.len() as u64 {
            if self.calls.len() >= MAX_CALLS || v["type"] != "function" {
                return Err(invalid());
            }
            self.calls.push(Call {
                id: label(&v["id"])?.into(),
                name: label(&function["name"])?.into(),
                arguments: String::new(),
            });
        } else if index > self.calls.len() as u64
            || !v["id"].is_null()
            || !v["type"].is_null()
            || !function["name"].is_null()
        {
            return Err(invalid());
        }
        let args = function["arguments"].as_str().ok_or_else(invalid)?;
        self.calls[index as usize].arguments.push_str(args);
        Ok(())
    }

    fn chunk(&mut self, raw: &[u8], provider: &str, model: &str) -> AdapterResult<()> {
        let chunk = decode_json(raw)?;
        check_envelope(provider, &chunk)?;
        fields(
            &chunk,
            &[
                "id",
                "object",
                "created",
                "model",
                "choices",
                "system_fingerprint",
                "service_tier",
                "usage",
                "error",
                "status",
                "incomplete_details",
                "obfuscation",
            ],
        )?;
        let id = label(&chunk["id"])?;
        let first = self.id.is_none();
        if chunk["object"] != "chat.completion.chunk"
            || chunk["model"] != model
            || self.id.get_or_insert_with(|| id.into()).as_str() != id
        {
            return Err(invalid());
        }
        let [choice] = chunk["choices"].as_array().ok_or_else(invalid)?.as_slice() else {
            return Err(invalid());
        };
        check_envelope(provider, choice)?;
        fields(
            choice,
            &[
                "index",
                "delta",
                "finish_reason",
                "logprobs",
                "error",
                "status",
                "incomplete_details",
            ],
        )?;
        if choice["index"] != 0 || choice.get("finish_reason").is_none() {
            return Err(invalid());
        }
        let delta = &choice["delta"];
        fields(delta, &["role", "content", "refusal", "tool_calls"])?;
        if (first && delta["role"] != "assistant") || (!first && !delta["role"].is_null()) {
            return Err(invalid());
        }
        if !delta["refusal"].is_null() && delta["refusal"] != "" {
            return Err(rejected_turn(provider, "refusal"));
        }
        if !delta["content"].is_null() {
            if !self.calls.is_empty() {
                return Err(invalid());
            }
            self.content
                .get_or_insert_with(String::new)
                .push_str(delta["content"].as_str().ok_or_else(invalid)?);
        }
        if !delta["tool_calls"].is_null() {
            let fragments = delta["tool_calls"].as_array().ok_or_else(invalid)?;
            let mut last = None;
            for part in fragments {
                let index = part["index"].as_u64().ok_or_else(invalid)?;
                if last.is_some_and(|previous| previous >= index) {
                    return Err(invalid());
                }
                last = Some(index);
                self.fragment(part)?;
            }
        }
        if !choice["finish_reason"].is_null() {
            let finish = label(&choice["finish_reason"])?;
            if !matches!(finish, "stop" | "tool_calls") {
                return Err(rejected_turn(provider, finish));
            }
            self.finish = Some(finish.into());
        }
        Ok(())
    }

    fn response(self) -> Value {
        let calls: Vec<_> = self
            .calls
            .into_iter()
            .map(|call| {
                json!({
                    "id":call.id, "type":"function",
                    "function":{"name":call.name,"arguments":call.arguments}
                })
            })
            .collect();
        json!({"choices":[{"finish_reason":self.finish,"message":{
            "role":"assistant","content":self.content,"tool_calls":calls
        }}]})
    }
}

/// Recorded response: an array of {seq, sse} frames. No fallback to unframed Chat.
pub struct ChatStreamAdapter(OpenAiCompatAdapter);

impl ChatStreamAdapter {
    pub fn new(model: impl Into<String>) -> Self {
        Self(OpenAiCompatAdapter::new(model).with_provider_id("openai-chat-sse.v1"))
    }

    /// Pull one byte chunk at a time. On cancellation or transport failure yield Err,
    /// not EOF. Sequence numbers start at one and are assigned before buffering.
    pub fn parse_frames<B: AsRef<[u8]>>(
        &self,
        base: &CanonicalPayload,
        frames: impl IntoIterator<Item = AdapterResult<(u64, B)>>,
    ) -> AdapterResult<TurnEnvelope> {
        let mut state = Assembly::default();
        let mut remaining = MAX_JSON_BYTES;
        let mut done = false;
        let mut events = 0;
        let mut frame = Vec::new();
        for (i, chunk) in frames.into_iter().enumerate() {
            let (seq, bytes) = chunk?;
            let raw = bytes.as_ref();
            if done || i >= MAX_CHUNKS || seq != i as u64 + 1 || raw.is_empty() {
                return Err(invalid());
            }
            remaining = remaining.checked_sub(raw.len()).ok_or_else(invalid)?;
            for &byte in raw {
                if done || frame.len() >= MAX_FRAME_BYTES {
                    return Err(invalid());
                }
                frame.push(byte);
                if !frame.ends_with(b"\n\n") && !frame.ends_with(b"\r\n\r\n") {
                    continue;
                }
                events += 1;
                if events > MAX_FRAMES {
                    return Err(invalid());
                }
                let event = data(&frame)?;
                if event == b"[DONE]" {
                    if state.finish.is_none() {
                        return Err(rejected_turn(self.provider_id(), "incomplete"));
                    }
                    done = true;
                } else {
                    if state.finish.is_some() {
                        return Err(invalid());
                    }
                    state.chunk(event, self.provider_id(), &self.0.model)?;
                }
                frame.clear();
            }
        }
        if !done || !frame.is_empty() {
            return Err(rejected_turn(self.provider_id(), "incomplete"));
        }
        // Reuse full-turn ID, exposure, finish consistency and argument checks.
        self.0.parse_turn(base, &state.response())
    }
}

impl ProviderAdapter for ChatStreamAdapter {
    fn turn_profile(&self) -> Option<TurnProfile> {
        Some(TurnProfile::Chat)
    }

    fn provider_id(&self) -> &str {
        self.0.provider_id()
    }

    fn render_request(&self, base: &CanonicalPayload) -> AdapterResult<Value> {
        let mut request = self.0.render_request(base)?;
        request["stream"] = true.into();
        Ok(request)
    }

    fn parse_turn(&self, base: &CanonicalPayload, raw: &Value) -> AdapterResult<TurnEnvelope> {
        let frames = raw.as_array().ok_or_else(invalid)?;
        self.parse_frames(
            base,
            frames.iter().map(|frame| {
                fields(frame, &["seq", "sse"])?;
                Ok((
                    frame["seq"].as_u64().ok_or_else(invalid)?,
                    frame["sse"].as_str().ok_or_else(invalid)?,
                ))
            }),
        )
    }
}
