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

use anyhow::{Context, Result};
use fct_adapter::{AdapterError, AnthropicMessagesAdapter, OpenAiCompatAdapter, ProviderAdapter};
use fct_ast::{FacetNode, OrderedMap, ScalarValue, ValueNode};
use fct_engine::{
    EngineError, ExecutionGuardDecision, ExecutionMode, ToolDefinition, ToolExecutor,
    ToolInvocation,
};
use fct_render::{CanonicalMessage, CanonicalPayload, Content, GuardDecision};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tracing::info;

use crate::commands::artifact::build_execution_artifact;
use crate::commands::canonical::canonicalize_json;
use crate::commands::mode_profile::resolve_execution_mode;
use crate::commands::run::compile_contract;

/// One tool call the model asked for.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolCallRequest {
    /// Canonical `Interface.fn` name (§16.2.6).
    pub name: String,
    #[serde(default)]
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
    #[error("recording exhausted")]
    RecordingExhausted,
    #[error(transparent)]
    Adapter(#[from] AdapterError),
}

/// A model, from the runtime's point of view.
pub trait ModelClient {
    fn complete(
        &mut self,
        turn: usize,
        request: &CanonicalPayload,
    ) -> Result<ModelTurn, ClientError>;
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
    /// Tool results by canonical `Interface.fn` name.
    #[serde(default)]
    pub tool_results: HashMap<String, serde_json::Value>,
}

/// Replays recorded provider responses through an adapter.
pub struct RecordedProviderClient {
    adapter: Box<dyn ProviderAdapter>,
    responses: Vec<serde_json::Value>,
}

impl RecordedProviderClient {
    pub fn new(adapter: Box<dyn ProviderAdapter>, responses: Vec<serde_json::Value>) -> Self {
        Self { adapter, responses }
    }
}

impl ModelClient for RecordedProviderClient {
    fn complete(
        &mut self,
        turn: usize,
        request: &CanonicalPayload,
    ) -> Result<ModelTurn, ClientError> {
        // Rendering is exercised even though the response is recorded: a request
        // the adapter cannot render is a failure worth surfacing here.
        self.adapter.render_request(request)?;

        let raw = self
            .responses
            .get(turn)
            .ok_or(ClientError::RecordingExhausted)?;

        let parsed = self.adapter.parse_response(request, raw)?;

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
    fn complete(
        &mut self,
        turn: usize,
        _request: &CanonicalPayload,
    ) -> Result<ModelTurn, ClientError> {
        self.turns
            .get(turn)
            .cloned()
            .ok_or(ClientError::RecordingExhausted)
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
    HandlerFailed,
    /// The turn limit was reached first.
    MaxTurns,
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
    pub final_text: Option<String>,
    pub guard_decisions: Vec<GuardDecision>,
    pub payload: CanonicalPayload,
    pub stop: AgentStop,
}

fn preflight_turn(
    calls: Vec<ToolCallRequest>,
    executor: &ToolExecutor,
) -> Result<Vec<ToolInvocation>, AgentStop> {
    let mut ids = HashSet::new();
    let mut prepared = Vec::with_capacity(calls.len());
    for call in calls {
        if !call
            .id
            .as_ref()
            .is_some_and(|id| !id.trim().is_empty() && ids.insert(id.clone()))
        {
            return Err(AgentStop::ProviderRejected {
                reason: "invalid_call_id".into(),
            });
        }
        if executor.get_tool(&call.name).is_none() {
            return Err(AgentStop::ProviderRejected {
                reason: "unknown_tool_call".into(),
            });
        }
        let invocation = ToolInvocation {
            tool_name: call.name,
            arguments: call
                .arguments
                .into_iter()
                .map(|(key, value)| (key, json_to_value_node(&value)))
                .collect(),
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

fn json_to_value_node(value: &serde_json::Value) -> ValueNode {
    match value {
        serde_json::Value::Null => ValueNode::Scalar(ScalarValue::Null),
        serde_json::Value::Bool(b) => ValueNode::Scalar(ScalarValue::Bool(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ValueNode::Scalar(ScalarValue::Int(i))
            } else {
                ValueNode::Scalar(ScalarValue::Float(n.as_f64().unwrap_or_default()))
            }
        }
        serde_json::Value::String(s) => ValueNode::String(s.clone()),
        serde_json::Value::Array(items) => {
            ValueNode::List(items.iter().map(json_to_value_node).collect())
        }
        serde_json::Value::Object(map) => {
            let mut out = OrderedMap::new();
            for (key, item) in map {
                out.insert(key.clone(), json_to_value_node(item));
            }
            ValueNode::Map(out)
        }
    }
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
    max_turns: usize,
    target_provider_id: &str,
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
    )?;

    let mut payload = compiled.payload;
    let mut decisions = compiled.guard_decisions;
    let document = compiled.resolved;
    let policy = compiled.effective_policy;
    let computed_vars = compiled.computed_vars;

    let mut executor = ToolExecutor::new();

    // A GuardDecision records permission, not whether a handler actually ran.
    let dispatch_count = Arc::new(AtomicUsize::new(0));
    let mut signatures = HashMap::new();
    for node in &document.blocks {
        if let FacetNode::Interface(interface) = node {
            for function in &interface.functions {
                signatures.insert(format!("{}.{}", interface.name, function.name), function);
            }
        }
    }
    // A mock result or a declaration alone must never widen canonical.tools.
    for tool in &payload.tools {
        let name = &tool.name;
        let signature = signatures
            .get(name)
            .context("exposed tool lacks a declaration")?;
        executor.register_interface_tool(
            ToolDefinition {
                name: name.clone(),
                description: tool.description.clone(),
                input_schema: serde_json::to_value(&tool.parameters)?,
                output_schema: Some(fct_render::type_node_to_json_schema(
                    &signature.return_type,
                )?),
            },
            signature,
        )?;
        let Some(result) = tool_results.get(name) else {
            continue;
        };
        let value = json_to_value_node(result);
        let counter = Arc::clone(&dispatch_count);
        executor
            .register_handler(name.clone(), move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
                Ok(value.clone())
            })
            .map_err(|e| anyhow::anyhow!("failed to register tool result for {}: {}", name, e))?;
    }

    let mut final_text = None;
    let mut turn = 0;
    let mut stop = AgentStop::MaxTurns;

    while turn < max_turns {
        let next = client.complete(turn, &payload);
        turn += 1;
        let answer = match next {
            Ok(answer) => answer,
            Err(ClientError::Adapter(error)) => {
                stop = AgentStop::ProviderRejected {
                    reason: error.public_reason().to_owned(),
                };
                break;
            }
            Err(ClientError::RecordingExhausted) => {
                stop = AgentStop::RecordingExhausted;
                break;
            }
        };

        if answer.tool_calls.is_empty() {
            final_text = answer.text;
            stop = AgentStop::Completed;
            break;
        }

        let prepared = match preflight_turn(answer.tool_calls, &executor) {
            Ok(prepared) => prepared,
            Err(reason) => {
                stop = reason;
                break;
            }
        };
        for invocation in prepared {
            let name = invocation.tool_name.clone();
            let effect = signatures[&name].effect.as_deref();

            let result = match executor.execute_recorded(
                invocation,
                policy.as_ref(),
                Some(&computed_vars),
                mode,
                &payload.metadata.host_profile_id,
                effect,
                |decision| {
                    decisions.push(engine_decision_to_render(decision.clone()));
                    Ok(())
                },
            ) {
                Ok((result, _)) if result.error.is_none() => result,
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
                    stop = AgentStop::HandlerFailed;
                    break;
                }
            };

            info!("turn {}: {} -> ok", turn, name);

            // Tool output enters the next turn as context. Canonical roles are
            // system/user/assistant (§12.3), so a result is carried as a user
            // message; the loop shape is host-defined, the roles are not.
            payload.messages.push(CanonicalMessage {
                role: "assistant".to_string(),
                content: Content::Text(format!("[tool_call] {name}")),
            });
            payload.messages.push(CanonicalMessage {
                role: "user".to_string(),
                content: Content::Text(format!(
                    "[tool_result] {} {}",
                    name,
                    value_preview(&result.result)
                )),
            });
        }

        if stop != AgentStop::MaxTurns {
            break;
        }
    }

    Ok(AgentOutcome {
        turns: turn,
        dispatch_count: dispatch_count.load(Ordering::Relaxed),
        final_text,
        guard_decisions: decisions,
        payload,
        stop,
    })
}

fn value_preview(value: &ValueNode) -> String {
    match value {
        ValueNode::String(s) => s.clone(),
        other => format!("{:?}", other),
    }
}

/// `facet-fct agent` — run a contract through the loop against a recorded script.
#[allow(clippy::too_many_arguments)]
pub fn execute_agent(
    input: std::path::PathBuf,
    runtime_input: Option<std::path::PathBuf>,
    script: std::path::PathBuf,
    artifact: Option<std::path::PathBuf>,
    budget: usize,
    context_budget: usize,
    max_turns: usize,
    provider: Option<String>,
    model: Option<String>,
    pure: bool,
    exec: bool,
) -> Result<()> {
    let (execution_mode, _) = resolve_execution_mode(pure, exec)?;

    let script_source = fs::read_to_string(&script)
        .with_context(|| format!("Failed to read script: {:?}", script))?;
    let script: Script =
        serde_json::from_str(&script_source).context("Failed to parse turn script")?;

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
                )),
                provider_id,
            )
        }
        Some(other) => {
            return Err(anyhow::anyhow!(
                "unknown provider '{}'; available: openai-compat, anthropic-messages",
                other
            ))
        }
    };

    let outcome = drive(
        &input,
        runtime_input.as_deref(),
        budget,
        context_budget,
        execution_mode,
        client.as_mut(),
        &script.tool_results,
        max_turns,
        &target_provider_id,
    )?;

    let execution_artifact = build_execution_artifact(&outcome.payload, &outcome.guard_decisions)?;
    let artifact_path = artifact.unwrap_or_else(|| {
        input
            .parent()
            .map(|p| p.join("execution.json"))
            .unwrap_or_else(|| std::path::PathBuf::from("execution.json"))
    });
    fs::write(&artifact_path, canonicalize_json(&execution_artifact)?)
        .with_context(|| format!("Failed to write execution artifact: {:?}", artifact_path))?;

    let head = execution_artifact
        .pointer("/provenance/hash_chain/head")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let stop = match &outcome.stop {
        AgentStop::Completed => "completed".to_string(),
        AgentStop::MaxTurns => "max_turns".to_string(),
        AgentStop::ProviderRejected { .. } => "provider_rejected".to_string(),
        AgentStop::RecordingExhausted => "recording_exhausted".to_string(),
        AgentStop::MissingHandler => "missing_handler".to_string(),
        AgentStop::InvalidArguments { .. } => "invalid_arguments".to_string(),
        AgentStop::InvalidResult { .. } => "invalid_result".to_string(),
        AgentStop::HandlerFailed => "handler_failed".to_string(),
        AgentStop::IoProhibited => "io_prohibited".to_string(),
        AgentStop::PolicyDenied { name } => format!("policy_denied:{name}"),
        AgentStop::GuardUndecidable { name } => format!("guard_undecidable:{name}"),
    };

    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "turns": outcome.turns,
            "dispatch_count": outcome.dispatch_count,
            "stop": stop,
            "contract_error": match &outcome.stop {
                AgentStop::InvalidArguments { name, violation } | AgentStop::InvalidResult { name, violation } =>
                    Some(serde_json::json!({
                        "tool": name, "path": violation.path, "expected": violation.expected, "actual": violation.actual
                    })),
                _ => None,
            },
            "provider_error": match &outcome.stop {
                AgentStop::ProviderRejected { reason } => Some(reason),
                _ => None,
            },
            "final_text": outcome.final_text,
            "target_provider_id": outcome.payload.metadata.target_provider_id,
            "guard_events": outcome.guard_decisions.len(),
            "hash_chain_head": head,
        }))?
    );

    // The artifact is written first: a denied run is exactly the case where the
    // provenance record matters most.
    match outcome.stop {
        AgentStop::InvalidArguments { name, violation }
        | AgentStop::InvalidResult { name, violation } => {
            Err(anyhow::anyhow!("{stop} for {name}: {violation}"))
        }
        AgentStop::HandlerFailed => Err(anyhow::anyhow!("recorded tool handler failed")),
        AgentStop::IoProhibited => Err(anyhow::anyhow!("F801: tool_call prohibited in pure mode")),
        AgentStop::MissingHandler => Err(anyhow::anyhow!("missing recorded tool handler")),
        AgentStop::RecordingExhausted => Err(anyhow::anyhow!(
            "recording exhausted at turn {}",
            outcome.turns
        )),
        AgentStop::ProviderRejected { reason } => {
            Err(anyhow::anyhow!("provider turn rejected: {}", reason))
        }
        AgentStop::PolicyDenied { name } => Err(anyhow::anyhow!("F454: policy denied {}", name)),
        AgentStop::GuardUndecidable { name } => {
            Err(anyhow::anyhow!("F455: guard could not decide on {}", name))
        }
        _ => Ok(()),
    }
}
