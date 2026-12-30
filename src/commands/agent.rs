//! The host execution loop.
//!
//! `run` compiles one request and stops. An agent is the loop around it: the
//! model answers, asks for tools, the guard decides, tools execute, and their
//! results enter the next turn. FACET does not standardize that loop — but it
//! does standardize what must hold while it runs (§16 guard, Appendix F
//! provenance), and none of that is observable until the loop exists.
//!
//! The model is behind a trait, so this stays a runtime rather than a vendor
//! wrapper. `ScriptedClient` replays recorded turns, which is what makes guard
//! behaviour testable without a network.

use super::checkpoint::{fresh, Journal};
use anyhow::{Context, Result};
use fct_adapter::{
    AdapterError, AnthropicMessagesAdapter, OpenAiCompatAdapter, ProviderAdapter, ToolOutcome,
    ToolReply, ToolSession,
};
use fct_engine::{
    ActionLimit, ActionLimits, EngineError, ExecutionGuardDecision, ExecutionMode, ToolExecutor,
    ToolInvocation,
};
use fct_render::{CanonicalPayload, GuardDecision};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tracing::info;

use crate::commands::artifact::build_execution_artifact;
use crate::commands::canonical::canonicalize_json;
use crate::commands::mode_profile::resolve_execution_mode;
use crate::commands::run::{compile_contract, json_to_value_node, read_bounded_json};

#[derive(Debug, clap::Args, Default)]
pub struct RunBounds {
    /// Maximum number of calls in one answer (default: 32)
    #[arg(long)]
    max_calls_per_turn: Option<usize>,
    /// Maximum compact JSON bytes per request, response or turn (default: 1048576)
    #[arg(long)]
    max_payload_bytes: Option<usize>,
    /// Maximum compact JSON bytes per tool result (default: 262144)
    #[arg(long)]
    max_result_bytes: Option<usize>,
    /// Maximum wait per handler in milliseconds (default: 30000)
    #[arg(long)]
    action_timeout_ms: Option<u64>,
    /// Simulate host cancellation after N handler entries, before the next step
    #[arg(long)]
    cancel_after_calls: Option<usize>,
}

impl RunBounds {
    fn limits(&self) -> ActionLimits {
        let defaults = ActionLimits::default();
        ActionLimits {
            max_calls_per_turn: self
                .max_calls_per_turn
                .unwrap_or(defaults.max_calls_per_turn),
            max_payload_bytes: self.max_payload_bytes.unwrap_or(defaults.max_payload_bytes),
            max_result_bytes: self.max_result_bytes.unwrap_or(defaults.max_result_bytes),
            action_timeout: self
                .action_timeout_ms
                .map(std::time::Duration::from_millis)
                .unwrap_or(defaults.action_timeout),
            ..defaults
        }
    }
}

/// One tool call the model asked for.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolCallRequest {
    /// Canonical `Interface.fn` name (§16.2.6).
    pub name: String,
    pub arguments: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub id: Option<String>,
}

/// What the model returned for one turn.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ModelTurn {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallRequest>,
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(transparent)]
    Limit(#[from] ActionLimit),
    #[error("recording exhausted")]
    RecordingExhausted,
    #[error("recorded transport failure")]
    TransportFailed,
    #[error("request rendering failed")]
    Render(AdapterError),
    #[error(transparent)]
    Adapter(#[from] AdapterError),
}

/// A model, from the runtime's point of view.
pub trait ModelClient {
    fn complete(
        &mut self,
        turn: usize,
        request: &CanonicalPayload,
        limits: &ActionLimits,
    ) -> Result<ModelTurn, ClientError>;

    fn finish(&mut self, replies: &[ToolReply]) -> Result<(), AdapterError>;
}

/// A recorded conversation.
///
/// `turns` are canonical answers, already in FACET's terms. `responses` are raw
/// provider payloads, replayed through an adapter — which is what makes the
/// translation itself part of the run rather than something asserted about in
/// isolation.
#[derive(Debug, Deserialize)]
pub struct Script {
    #[serde(default)]
    pub turns: Vec<ModelTurn>,
    #[serde(default)]
    pub responses: Vec<serde_json::Value>,
    /// Host-only fault injection, counted from turn one, before reading a response.
    #[serde(default)]
    pub transport_failure_at: Option<usize>,
    /// Tool results by canonical `Interface.fn` name.
    #[serde(default)]
    pub tool_results: HashMap<String, serde_json::Value>,
    /// Explicit synthetic handler failures, separate from the returned JSON data.
    #[serde(default)]
    pub tool_errors: Vec<String>,
}

/// Replays recorded provider responses through an adapter.
pub struct RecordedProviderClient {
    adapter: Option<Box<dyn ProviderAdapter>>,
    session: Option<ToolSession>,
    transport_failure_at: Option<usize>,
    responses: Vec<serde_json::Value>,
}

impl RecordedProviderClient {
    pub fn new(
        adapter: Box<dyn ProviderAdapter>,
        responses: Vec<serde_json::Value>,
        transport_failure_at: Option<usize>,
    ) -> Self {
        Self {
            adapter: Some(adapter),
            session: None,
            transport_failure_at,
            responses,
        }
    }
}

impl ModelClient for RecordedProviderClient {
    fn finish(&mut self, replies: &[ToolReply]) -> Result<(), AdapterError> {
        self.session
            .as_mut()
            .ok_or_else(|| AdapterError::UnsupportedRequest("session not started".into()))?
            .finish(replies)
    }

    fn complete(
        &mut self,
        turn: usize,
        request: &CanonicalPayload,
        limits: &ActionLimits,
    ) -> Result<ModelTurn, ClientError> {
        if let Some(adapter) = self.adapter.take() {
            self.session = Some(ToolSession::new(adapter, request).map_err(ClientError::Render)?);
        }
        let session = self.session.as_mut().ok_or_else(|| {
            ClientError::Render(AdapterError::UnsupportedRequest(
                "session not started".into(),
            ))
        })?;
        // An offline recording stands in for transport of this native request.
        limits.check_payload(session.request().map_err(ClientError::Render)?)?;
        if self.transport_failure_at == Some(turn + 1) {
            return Err(ClientError::TransportFailed);
        }
        let raw = self
            .responses
            .get(turn)
            .ok_or(ClientError::RecordingExhausted)?;

        limits.check_payload(raw)?;
        let parsed = session.accept(raw)?;

        Ok(ModelTurn {
            text: parsed.text,
            tool_calls: parsed
                .tool_calls
                .into_iter()
                .map(|call| ToolCallRequest {
                    name: call.name,
                    arguments: call.arguments,
                    id: call.id,
                })
                .collect(),
        })
    }
}

pub struct ScriptedClient {
    turns: Vec<ModelTurn>,
}

impl ScriptedClient {
    pub fn new(turns: Vec<ModelTurn>) -> Self {
        Self { turns }
    }
}

impl ModelClient for ScriptedClient {
    fn finish(&mut self, _replies: &[ToolReply]) -> Result<(), AdapterError> {
        // The next scripted answer is fixed; it has no provider wire format.
        Ok(())
    }

    fn complete(
        &mut self,
        turn: usize,
        request: &CanonicalPayload,
        limits: &ActionLimits,
    ) -> Result<ModelTurn, ClientError> {
        limits.check_payload(request)?;
        self.turns
            .get(turn)
            .cloned()
            .ok_or(ClientError::RecordingExhausted)
    }
}

/// Host diagnostics, not new §13.11 stop reasons or provider-supplied text.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStage {
    Request,
    Transport,
    Response,
    Preflight,
    Continuation,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProviderError {
    Refused,
    Incomplete,
    SchemaFailed,
    TransportFailed,
    ContextBudget,
    Cancelled,
    ProviderFailed,
    Malformed,
    Unsupported,
}

impl ProviderError {
    fn classify(reason: &str) -> Self {
        match reason {
            "refusal" | "content_filter" => Self::Refused,
            "incomplete"
            | "length"
            | "max_tokens"
            | "pause_turn"
            | "stop_sequence"
            | "model_context_window_exceeded" => Self::Incomplete,
            "schema_enforcement_failed" => Self::SchemaFailed,
            "transport_failed" => Self::TransportFailed,
            "context_budget_exceeded" => Self::ContextBudget,
            "cancelled" => Self::Cancelled,
            "failed" | "provider_error" => Self::ProviderFailed,
            "invalid_call_id" | "unknown_tool_call" | "malformed_response" => Self::Malformed,
            _ => Self::Unsupported,
        }
    }
}

/// Why the loop stopped.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentStop {
    /// The model answered without asking for more tools.
    Completed,
    /// The guard denied a call (§16.6.6, F454).
    PolicyDenied {
        name: String,
    },
    /// The guard could not reach a deterministic decision (F455).
    GuardUndecidable {
        name: String,
    },
    IoProhibited,
    /// An adapter rejected the whole provider turn before any call could execute.
    ProviderRejected {
        stage: ProviderStage,
        reason: String,
    },
    /// Neither a successful text completion nor a provider refusal.
    RecordingExhausted,
    /// The recording did not supply a handler for an exposed tool.
    MissingHandler,
    InvalidArguments {
        name: String,
        violation: fct_validator::ToolViolation,
    },
    InvalidResult {
        name: String,
        violation: fct_validator::ToolViolation,
    },
    HandlerFailed {
        name: String,
    },
    HostFailure,
    Limited {
        limit: ActionLimit,
        after_allow: bool,
    },
    /// The turn limit was reached first.
    MaxTurns,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum EntryStatus {
    ValidatedResult,
    Unknown,
}

#[derive(Debug, Serialize)]
struct HandlerEntry {
    tool: String,
    status: EntryStatus,
}

/// What one agent run produced.
///
/// A denial is an outcome, not an early return: the run stops, but the decision
/// that stopped it belongs in the provenance record (§18.1.3), so the caller
/// still receives every event and can write the artifact before reporting the
/// error.
pub struct AgentOutcome {
    pub turns: usize,
    pub dispatch_count: usize,
    handler_entries: Vec<HandlerEntry>,
    pub has_final_text: bool,
    pub guard_decisions: Vec<GuardDecision>,
    pub payload: CanonicalPayload,
    pub stop: AgentStop,
    journal: Option<Journal>,
    artifact: Option<fs::File>,
}

impl From<ActionLimit> for AgentStop {
    fn from(limit: ActionLimit) -> Self {
        Self::Limited {
            limit,
            after_allow: false,
        }
    }
}

impl From<ClientError> for AgentStop {
    fn from(error: ClientError) -> Self {
        let (stage, reason) = match &error {
            ClientError::Limit(limit) => return (*limit).into(),
            ClientError::RecordingExhausted => return Self::RecordingExhausted,
            ClientError::TransportFailed => (ProviderStage::Transport, "transport_failed"),
            ClientError::Render(e) => (ProviderStage::Request, e.public_reason()),
            ClientError::Adapter(e) => (ProviderStage::Response, e.public_reason()),
        };
        Self::ProviderRejected {
            stage,
            reason: reason.into(),
        }
    }
}

fn preflight_turn(
    calls: Vec<ToolCallRequest>,
    executor: &ToolExecutor,
    ids: &mut HashSet<String>,
) -> Result<Vec<ToolInvocation>, AgentStop> {
    let mut prepared = Vec::with_capacity(calls.len());
    for call in calls {
        if !call
            .id
            .as_ref()
            .is_some_and(|id| !id.trim().is_empty() && ids.insert(id.clone()))
        {
            return Err(AgentStop::ProviderRejected {
                stage: ProviderStage::Preflight,
                reason: "invalid_call_id".into(),
            });
        }
        if executor.get_tool(&call.name).is_none() {
            return Err(AgentStop::ProviderRejected {
                stage: ProviderStage::Preflight,
                reason: "unknown_tool_call".into(),
            });
        }
        let invocation = ToolInvocation {
            tool_name: call.name,
            arguments: call
                .arguments
                .into_iter()
                .map(|(key, value)| json_to_value_node(&value).map(|v| (key, v)))
                .collect::<Result<_>>()
                .map_err(|_| AgentStop::ProviderRejected {
                    stage: ProviderStage::Preflight,
                    reason: "malformed_response".into(),
                })?,
            invocation_id: call.id,
        };
        executor
            .validate_invocation(&invocation)
            .map_err(|err| match err {
                EngineError::InvalidArguments { name, violation } => {
                    AgentStop::InvalidArguments { name, violation }
                }
                _ => AgentStop::MissingHandler,
            })?;
        prepared.push(invocation);
    }
    Ok(prepared)
}

fn engine_decision_to_render(decision: ExecutionGuardDecision) -> GuardDecision {
    GuardDecision {
        seq: decision.seq,
        op: decision.op,
        name: decision.name,
        effect_class: decision.effect_class,
        mode: decision.mode,
        decision: decision.decision,
        policy_rule_id: decision.policy_rule_id,
        input_hash: decision.input_hash,
        error_code: decision.error_code,
    }
}

// Compiler messages may quote private values. Never pass through an arbitrary X.* token.
fn public_compile_error(error: anyhow::Error) -> anyhow::Error {
    let text = error.to_string();
    let category = ["Parse error: ", "Resolution error: ", "Validation error: "]
        .iter()
        .find_map(|p| text.strip_prefix(p))
        .unwrap_or(&text);
    let code = category.split([':', ' ']).next().unwrap_or_default();
    const PUBLIC_CODES: &[&str] = &[
        "F001",
        "F002",
        "F003",
        "F401",
        "F402",
        "F405",
        "F451",
        "F452",
        "F453",
        "F454",
        "F455",
        "F456",
        "F505",
        "F601",
        "F602",
        "F801",
        "F802",
        "F803",
        "F901",
        "F902",
        "X.resolver.IO",
        "X.resolver.FILE_TIMEOUT",
        "X.resolver.SENSITIVE_LOCATION",
        "X.resolver.SUSPICIOUS_ENCODING",
        "X.validator.TYPE_INFERENCE",
        "X.validator.FORWARD_REFERENCE",
        "X.engine.EXECUTION",
        "X.engine.JSON_ERROR",
        "X.render.INVALID_SECTION",
        "X.render.MISSING_FIELD",
        "X.render.SERIALIZATION",
        "X.render.CONVERSION",
    ];
    if PUBLIC_CODES.contains(&code) {
        anyhow::anyhow!("{code}: agent contract rejected")
    } else {
        anyhow::anyhow!("agent contract rejected")
    }
}

/// Drive a contract through as many turns as the model asks for.
///
/// Every guarded operation across every turn lands in one decision list, so the
/// artifact carries a single hash chain over the whole run (Appendix F.4).
#[allow(clippy::too_many_arguments)]
pub fn drive(
    input: &Path,
    runtime_input: Option<&Path>,
    budget: usize,
    context_budget: usize,
    execution_mode: ExecutionMode,
    client: &mut dyn ModelClient,
    tool_results: &HashMap<String, serde_json::Value>,
    tool_errors: &[String],
    max_turns: usize,
    bounds: &RunBounds,
    target_provider_id: &str,
    destinations: Option<(&Path, Option<&Path>)>,
) -> Result<AgentOutcome> {
    let mode = match execution_mode {
        ExecutionMode::Pure => "pure",
        ExecutionMode::Exec => "exec",
    };
    let compiled = compile_contract(
        input,
        runtime_input,
        budget,
        context_budget,
        execution_mode,
        mode,
        target_provider_id,
    )
    .map_err(public_compile_error)?;

    let limits = bounds.limits();
    let payload = compiled.payload;
    let mut decisions = compiled.guard_decisions;
    let policy = compiled.effective_policy;
    let computed_vars = compiled.computed_vars;

    let failed: HashSet<_> = tool_errors.iter().collect();
    anyhow::ensure!(
        failed.len() == tool_errors.len()
            && tool_errors
                .iter()
                .all(|name| !tool_results.contains_key(name)
                    && payload.tools.iter().any(|tool| &tool.name == name)),
        "tool_errors must name unique exposed tools without a recorded result"
    );
    let mut executor = ToolExecutor::for_edition(
        fct_ast::Edition::from_version(&payload.metadata.facet_version)
            .context("unsupported FACET edition in compiled request")?,
    );

    // A GuardDecision records permission, not whether a handler actually ran.
    let dispatch_count = Arc::new(AtomicUsize::new(0));
    let mut handler_entries = Vec::new();
    // The renderer filters descriptors and canonical schemas in the same pass.
    anyhow::ensure!(
        payload.tools.len() == compiled.tool_contracts.len(),
        "mismatched tool count"
    );
    for (tool, contract) in payload.tools.iter().zip(compiled.tool_contracts) {
        let name = &tool.name;
        anyhow::ensure!(name == contract.name(), "mismatched exposed tool");
        executor.register_contract(contract, tool.description.clone())?;
        let value = match tool_results.get(name) {
            Some(value) => Some(json_to_value_node(value)?),
            None if failed.contains(name) => None,
            None => continue,
        };
        let counter = Arc::clone(&dispatch_count);
        executor
            .register_bounded_handler(name.clone(), limits.clone(), move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
                value.clone().ok_or_else(|| EngineError::ExecutionError {
                    message: "recorded failure".into(),
                })
            })
            .map_err(|e| anyhow::anyhow!("failed to register tool result for {}: {}", name, e))?;
    }

    let (artifact, mut journal) = match destinations {
        Some((artifact, journal)) => {
            let journal = journal
                .map(|path| Journal::start(path, &payload, &decisions))
                .transpose()?;
            (Some(fresh(artifact)?), journal)
        }
        None => (None, None),
    };

    let mut has_final_text = false;
    let mut turn = 0;
    let mut stop = AgentStop::MaxTurns;
    let mut call_ids = HashSet::new();

    while turn < max_turns {
        if bounds.cancel_after_calls == Some(dispatch_count.load(Ordering::Acquire)) {
            stop = ActionLimit::Cancelled.into();
            break;
        }
        let next = client.complete(turn, &payload, &limits);
        turn += 1;
        let answer = match next {
            Ok(answer) => answer,
            Err(error) => {
                stop = error.into();
                break;
            }
        };

        if let Err(limit) = limits
            .check_count(answer.tool_calls.len())
            .and_then(|_| limits.check_payload(&answer))
        {
            stop = limit.into();
            break;
        }
        if answer.tool_calls.is_empty() {
            if answer.text.as_deref().is_none_or(str::is_empty) {
                stop = AgentStop::ProviderRejected {
                    stage: ProviderStage::Response,
                    reason: "malformed_response".into(),
                };
                break;
            }
            has_final_text = true;
            stop = AgentStop::Completed;
            break;
        }

        let prepared = match preflight_turn(answer.tool_calls, &executor, &mut call_ids) {
            Ok(prepared) => prepared,
            Err(reason) => {
                stop = reason;
                break;
            }
        };
        let mut replies = Vec::with_capacity(prepared.len());
        for invocation in prepared {
            if bounds.cancel_after_calls == Some(dispatch_count.load(Ordering::Acquire)) {
                limits.cancellation.cancel();
            }
            if let Err(limit) = limits.check_start() {
                stop = limit.into();
                break;
            }
            let name = invocation.tool_name.clone();
            let effect = executor.contract(&name).map(|contract| contract.effect());

            let before = dispatch_count.load(Ordering::Relaxed);
            let mut checkpoint_failure = None;
            let execution = executor.execute_recorded(
                invocation,
                policy.as_ref(),
                Some(&computed_vars),
                mode,
                &payload.metadata.host_profile_id,
                effect,
                |decision| {
                    let mut event = engine_decision_to_render(decision.clone());
                    event.seq = decisions.len() + 1;
                    if let Some(journal) = &mut journal {
                        if let Err(error) = journal.guard(&event) {
                            checkpoint_failure = Some(error);
                            return Err(EngineError::LedgerUnavailable);
                        }
                    }
                    decisions.push(event);
                    Ok(())
                },
            );
            if let Some(error) = checkpoint_failure {
                return Err(error.context("cannot persist tool guard"));
            }
            // An ALLOW with no observed return is uncertain even if the worker
            // failed to start. Never count permission as a handler entry.
            let entered = dispatch_count.load(Ordering::Acquire) > before;
            if entered
                || matches!(
                    execution,
                    Err(EngineError::ActionLimit(_) | EngineError::HandlerFailed { .. })
                )
            {
                let status = if execution.is_ok() {
                    EntryStatus::ValidatedResult
                } else {
                    EntryStatus::Unknown
                };
                if let Some(journal) = &mut journal {
                    journal.append(serde_json::json!({"kind":"return","status":status}))?;
                }
                if entered {
                    handler_entries.push(HandlerEntry {
                        tool: name.clone(),
                        status,
                    });
                }
            }
            let result = match execution {
                Ok((result, _)) => result,
                Err(EngineError::ActionLimit(limit)) => {
                    stop = AgentStop::Limited {
                        limit,
                        after_allow: true,
                    };
                    break;
                }
                Err(EngineError::HandlerFailed { name }) => {
                    stop = AgentStop::HandlerFailed { name };
                    break;
                }
                Err(EngineError::PolicyDenied { name }) => {
                    stop = AgentStop::PolicyDenied { name };
                    break;
                }
                Err(EngineError::GuardUndecidable { name }) => {
                    stop = AgentStop::GuardUndecidable { name };
                    break;
                }
                Err(EngineError::ToolIoProhibited { .. }) => {
                    stop = AgentStop::IoProhibited;
                    break;
                }
                Err(EngineError::InvalidResult { name, violation }) => {
                    stop = AgentStop::InvalidResult { name, violation };
                    break;
                }
                _ => {
                    stop = AgentStop::HostFailure;
                    break;
                }
            };

            let (Some(id), Ok(value)) = (
                result.invocation_id,
                fct_engine::value_node_to_json(&result.result),
            ) else {
                stop = AgentStop::HostFailure;
                break;
            };
            replies.push(ToolReply {
                id,
                outcome: ToolOutcome::ToolResult { value },
            });
            info!(
                turn,
                status = "validated_result",
                "recorded handler returned"
            );
        }

        if stop != AgentStop::MaxTurns {
            break;
        }
        if let Err(error) = client.finish(&replies) {
            stop = AgentStop::ProviderRejected {
                stage: ProviderStage::Continuation,
                reason: error.public_reason().to_owned(),
            };
            break;
        }
    }

    Ok(AgentOutcome {
        turns: turn,
        dispatch_count: handler_entries.len(),
        handler_entries,
        has_final_text,
        guard_decisions: decisions,
        payload,
        stop,
        journal,
        artifact,
    })
}

/// `facet-fct agent` — run a contract through the loop against a recorded script.
#[allow(clippy::too_many_arguments)]
pub fn execute_agent(
    input: std::path::PathBuf,
    runtime_input: Option<std::path::PathBuf>,
    script: std::path::PathBuf,
    artifact: Option<std::path::PathBuf>,
    journal: Option<std::path::PathBuf>,
    budget: usize,
    context_budget: usize,
    max_turns: usize,
    bounds: RunBounds,
    provider: Option<String>,
    model: Option<String>,
    pure: bool,
    exec: bool,
) -> Result<()> {
    let (execution_mode, _) = resolve_execution_mode(pure, exec)?;

    let raw = read_bounded_json(&script).context("Failed to decode turn script")?;
    let script: Script = serde_json::from_value(raw)
        .map_err(|_| anyhow::anyhow!("Invalid turn script structure"))?;

    if let Some(turn) = script.transport_failure_at {
        anyhow::ensure!(
            provider.is_some() && turn > 0 && turn <= max_turns,
            "transport_failure_at requires a recorded provider and a turn within the run limit"
        );
    }

    // With a provider, recorded responses are replayed through its adapter, so
    // the translation is part of the run. Without one, the script speaks
    // canonical terms directly.
    let (mut client, target_provider_id): (Box<dyn ModelClient>, String) = match provider.as_deref()
    {
        None => (
            Box::new(ScriptedClient::new(script.turns)),
            "unknown-provider".to_string(),
        ),
        Some("openai-compat") => {
            let adapter = OpenAiCompatAdapter::new(
                model.clone().unwrap_or_else(|| "gpt-4o-mini".to_string()),
            );
            let provider_id = adapter.provider_id().to_string();
            (
                Box::new(RecordedProviderClient::new(
                    Box::new(adapter),
                    script.responses,
                    script.transport_failure_at,
                )),
                provider_id,
            )
        }
        Some("openai-responses") => {
            let adapter = fct_adapter::OpenAiResponsesAdapter::new(
                model.context("openai-responses requires the recorded model name")?,
            );
            let provider_id = adapter.provider_id().to_owned();
            (
                Box::new(RecordedProviderClient::new(
                    Box::new(adapter),
                    script.responses,
                    script.transport_failure_at,
                )),
                provider_id,
            )
        }
        #[cfg(feature = "streaming")]
        Some("openai-chat-sse") => {
            let adapter = fct_adapter::openai::ChatStreamAdapter::new(
                model.context("openai-chat-sse requires the recorded model name")?,
            );
            let provider_id = adapter.provider_id().to_owned();
            (
                Box::new(RecordedProviderClient::new(
                    Box::new(adapter),
                    script.responses,
                    script.transport_failure_at,
                )),
                provider_id,
            )
        }
        Some("anthropic-messages") => {
            let adapter = AnthropicMessagesAdapter::new(
                model
                    .clone()
                    .context("--model is required for anthropic-messages")?,
                4096,
            );
            let provider_id = adapter.provider_id().to_string();
            (
                Box::new(RecordedProviderClient::new(
                    Box::new(adapter),
                    script.responses,
                    script.transport_failure_at,
                )),
                provider_id,
            )
        }
        #[cfg(not(feature = "streaming"))]
        Some("openai-chat-sse") => anyhow::bail!("openai-chat-sse requires the streaming feature"),
        Some(_) => anyhow::bail!("unknown provider; see agent --help for recorded profiles"),
    };

    anyhow::ensure!(
        journal.is_none() || artifact.is_some(),
        "--journal requires --artifact"
    );
    let mut outcome = drive(
        &input,
        runtime_input.as_deref(),
        budget,
        context_budget,
        execution_mode,
        client.as_mut(),
        &script.tool_results,
        &script.tool_errors,
        max_turns,
        &bounds,
        &target_provider_id,
        artifact.as_deref().map(|path| (path, journal.as_deref())),
    )?;

    if let Some(file) = &mut outcome.artifact {
        let artifact = build_execution_artifact(&outcome.payload, &outcome.guard_decisions)?;
        file.write_all(canonicalize_json(&artifact)?.as_bytes())?;
        file.sync_all()?;
    }

    let stop = match &outcome.stop {
        AgentStop::Completed => "completed".to_string(),
        AgentStop::MaxTurns => "max_turns".to_string(),
        AgentStop::ProviderRejected { .. } => "provider_rejected".to_string(),
        AgentStop::RecordingExhausted => "recording_exhausted".to_string(),
        AgentStop::MissingHandler => "missing_handler".to_string(),
        AgentStop::InvalidArguments { .. } => "invalid_arguments".to_string(),
        AgentStop::InvalidResult { .. } => "invalid_result".to_string(),
        AgentStop::HandlerFailed { .. } => "handler_failed".to_string(),
        AgentStop::HostFailure
        | AgentStop::Limited {
            after_allow: false, ..
        } => "host_failure".to_string(),
        AgentStop::Limited {
            after_allow: true, ..
        } => "handler_failed".to_string(),
        AgentStop::IoProhibited => "io_prohibited".to_string(),
        AgentStop::PolicyDenied { name } => format!("policy_denied:{name}"),
        AgentStop::GuardUndecidable { name } => format!("guard_undecidable:{name}"),
    };

    let reason = stop.split(':').next().unwrap_or(&stop);
    if let Some(journal) = &mut outcome.journal {
        journal.append(serde_json::json!({"kind":"stop","reason":reason,"turns":outcome.turns}))?;
    }
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "turns": outcome.turns,
            "dispatch_count": outcome.dispatch_count,
            "handler_entries": outcome.handler_entries,
            "stop": stop,
            "limit_error": match &outcome.stop {
                AgentStop::Limited { limit, .. } => Some(limit),
                _ => None,
            },
            "contract_error": match &outcome.stop {
                AgentStop::InvalidArguments { name, violation } | AgentStop::InvalidResult { name, violation } =>
                    Some(serde_json::json!({
                        "category": stop, "tool": name, "path": violation.path,
                        "expected": violation.expected, "actual": violation.actual,
                        "constraint": violation.constraint
                    })),
                AgentStop::HandlerFailed { name } => Some(serde_json::json!({
                    "category": "handler_failed", "tool": name
                })),
                _ => None,
            },
            "provider_error": match &outcome.stop {
                AgentStop::ProviderRejected { reason, .. } => Some(reason),
                _ => None,
            },
            "provider_failure": match &outcome.stop {
                AgentStop::ProviderRejected { reason, stage } => Some(serde_json::json!({
                    "kind": ProviderError::classify(reason), "stage": stage,
                })),
                _ => None,
            },
            "has_final_text": outcome.has_final_text,
            "target_provider_id": outcome.payload.metadata.target_provider_id,
            "guard_events": outcome.guard_decisions.len(),
            "outcome_hash": super::outcome_hash(reason)?,
        }))?
    );

    // Retained artifacts are written first: a denied run is exactly the case where the
    // provenance record matters most.
    match outcome.stop {
        AgentStop::InvalidArguments { name, violation }
        | AgentStop::InvalidResult { name, violation } => {
            Err(anyhow::anyhow!("{stop} for {name}: {violation}"))
        }
        AgentStop::HandlerFailed { name } => Err(EngineError::HandlerFailed { name }.into()),
        AgentStop::Limited { limit, .. } => Err(EngineError::ActionLimit(limit).into()),
        AgentStop::HostFailure => Err(anyhow::anyhow!("recorded host execution failed")),
        AgentStop::IoProhibited => Err(anyhow::anyhow!("F801: tool_call prohibited in pure mode")),
        AgentStop::MissingHandler => Err(anyhow::anyhow!("missing recorded tool handler")),
        AgentStop::RecordingExhausted => Err(anyhow::anyhow!(
            "recording exhausted at turn {}",
            outcome.turns
        )),
        AgentStop::ProviderRejected { reason, .. } => {
            Err(anyhow::anyhow!("provider turn rejected: {}", reason))
        }
        AgentStop::PolicyDenied { name } => Err(anyhow::anyhow!("F454: policy denied {}", name)),
        AgentStop::GuardUndecidable { name } => {
            Err(anyhow::anyhow!("F455: guard could not decide on {}", name))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redact_untrusted_or_embedded_diagnostic_ids() {
        for message in [
            "X.private.SECRET: F803",
            "F999: secret",
            "unknown: X.resolver.IO",
            "Resolution error: X.resolver.IO_SECRET: private",
        ] {
            let err = public_compile_error(anyhow::anyhow!(message));
            assert_eq!(err.to_string(), "agent contract rejected");
        }
    }

    #[test]
    fn continuation_failure_stops_after_the_validated_return() {
        struct Broken;
        impl ModelClient for Broken {
            fn complete(
                &mut self,
                turn: usize,
                _: &CanonicalPayload,
                _: &ActionLimits,
            ) -> Result<ModelTurn, ClientError> {
                assert_eq!(turn, 0, "no retry after a render error");
                Ok(serde_json::from_value(json!({"tool_calls":[{
                    "id":"c1","name":"WeatherAPI.get_current","arguments":{"city":"Minsk"}
                }]}))
                .unwrap())
            }
            fn finish(&mut self, replies: &[ToolReply]) -> Result<(), AdapterError> {
                assert_eq!(replies.len(), 1);
                Err(AdapterError::UnsupportedRequest("private-error".into()))
            }
        }
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/spec/06_interfaces_policy.facet");
        let results = HashMap::from([("WeatherAPI.get_current".into(), json!("Rain"))]);
        let outcome = drive(
            &path,
            None,
            100000,
            32000,
            ExecutionMode::Exec,
            &mut Broken,
            &results,
            &[],
            3,
            &RunBounds::default(),
            "unknown-provider",
            None,
        )
        .unwrap();
        assert_eq!(outcome.turns, 1);
        assert_eq!(outcome.dispatch_count, 1);
        assert_eq!(
            outcome.stop,
            AgentStop::ProviderRejected {
                stage: ProviderStage::Continuation,
                reason: "unsupported_request".into()
            }
        );
        assert!(matches!(
            outcome.handler_entries[0].status,
            EntryStatus::ValidatedResult
        ));
    }

    #[test]
    fn validated_output_enters_only_the_native_continuation() {
        let contract =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/spec/06_interfaces_policy.facet");
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/turn_envelope.json")).unwrap();
        let weather = "Rain, 11C";
        let results = HashMap::from([("WeatherAPI.get_current".into(), json!(weather))]);
        for client in fixture["clients"].as_array().unwrap() {
            let provider = client["provider_id"].as_str().unwrap();
            let chat = provider == "openai-compat.v1";
            let adapter: Box<dyn ProviderAdapter> = if chat {
                Box::new(OpenAiCompatAdapter::new("fixture"))
            } else {
                Box::new(AnthropicMessagesAdapter::new("fixture", 512))
            };
            let response = client["response"]
                .to_string()
                .replace("Inventory__lookup", "WeatherAPI__get_current")
                .replace("sku", "city");
            let mut replay = RecordedProviderClient::new(
                adapter,
                vec![serde_json::from_str(&response).unwrap()],
                None,
            );
            let run = drive(
                &contract,
                None,
                100000,
                32000,
                ExecutionMode::Exec,
                &mut replay,
                &results,
                &[],
                2,
                &RunBounds::default(),
                provider,
                None,
            )
            .unwrap();
            assert_eq!(run.stop, AgentStop::RecordingExhausted);
            assert_eq!(run.dispatch_count, 2);
            assert_eq!(run.payload.messages.len(), 2);
            let request = replay.session.as_ref().unwrap().request().unwrap();
            let messages = request["messages"].as_array().unwrap();
            let replies = if chat {
                assert_eq!(messages.len(), 5);
                &messages[3..]
            } else {
                assert_eq!(messages.len(), 3);
                messages[2]["content"].as_array().unwrap().as_slice()
            };
            assert_eq!(replies.len(), 2);
            for (reply, id) in replies.iter().zip(["c1", "c2"]) {
                assert_eq!(reply[if chat { "tool_call_id" } else { "tool_use_id" }], id);
                assert_eq!(
                    reply["content"],
                    r#"{"kind":"tool_result","value":"Rain, 11C"}"#
                );
            }
        }
    }
}
