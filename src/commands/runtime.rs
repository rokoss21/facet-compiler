//! Native facade. Host identity, configuration and callbacks never come from tool arguments.
use super::{agent, artifact, guard, run, verify};
use fct_engine::{
    ActionLimit, ActionLimits, EngineError, ExecutionMode, OperationContext, ToolExecutor,
    ToolInvocation,
};
use fct_render::GuardDecision;
use serde_json::Value;
use std::path::Path;
mod schema;
mod tracked;
pub use tracked::{WriteOptions, WriteSession};

pub struct CompileOptions<'a> {
    pub runtime_input: Option<&'a Path>,
    pub budget: usize,
    pub gas_limit: usize,
    pub mode: ExecutionMode,
    pub target_provider_id: &'a str,
}

impl Default for CompileOptions<'_> {
    fn default() -> Self {
        Self {
            runtime_input: None,
            budget: 4096,
            gas_limit: 10000,
            mode: ExecutionMode::Pure,
            target_provider_id: "unknown-provider",
        }
    }
}

/// Diagnostics never forward provider arguments, handler errors or source text.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RuntimeError {
    #[error("contract rejected ({code:?})")]
    Compile { code: Option<&'static str> },
    #[error("invalid operation context")]
    Context,
    #[error("expected a matching, exposed tool in the current preview")]
    Tool,
    #[error("unsupported or mismatched tool schema")]
    Schema,
    #[error("invalid arguments")]
    Arguments,
    #[error("invalid tool result")]
    Result,
    #[error("F454: denied")]
    Denied,
    #[error("F455: guard or decision recording failed")]
    Undecidable,
    #[error("F801: prohibited in pure mode")]
    Pure,
    #[error(transparent)]
    Limit(#[from] ActionLimit),
    #[error("handler failed")]
    Handler,
    #[error("operation already attempted")]
    Duplicate,
    #[error("operation binding changed")]
    Conflict,
    #[error("retry rejected")]
    Retry,
    #[error("operation budget exceeded")]
    Budget,
    #[error("ledger unavailable")]
    Ledger,
    #[error("operation outcome unknown")]
    Unknown,
    #[error("confirmed no effect")]
    FailedConfirmed,
    #[error("invalid evidence")]
    Evidence,
    #[error("runtime failed")]
    Internal,
}

impl From<EngineError> for RuntimeError {
    fn from(error: EngineError) -> Self {
        match error {
            EngineError::InvalidOperationContext => Self::Context,
            EngineError::InvalidArguments { .. } => Self::Arguments,
            EngineError::InvalidResult { .. } => Self::Result,
            EngineError::PolicyDenied { .. } => Self::Denied,
            EngineError::GuardUndecidable { .. } => Self::Undecidable,
            EngineError::ToolIoProhibited { .. } => Self::Pure,
            EngineError::ActionLimit(limit) => Self::Limit(limit),
            EngineError::HandlerFailed { .. } => Self::Handler,
            EngineError::DuplicateOperation => Self::Duplicate,
            EngineError::OperationConflict => Self::Conflict,
            EngineError::RetryRejected => Self::Retry,
            EngineError::InsufficientBudget => Self::Budget,
            EngineError::LedgerUnavailable
            | EngineError::LedgerBusy
            | EngineError::LedgerFull
            | EngineError::LedgerStateMismatch => Self::Ledger,
            EngineError::LedgerOutcomeUnknown => Self::Unknown,
            EngineError::OperationFailedConfirmed => Self::FailedConfirmed,
            _ => Self::Internal,
        }
    }
}

/// Precommitted by the trusted host, not authenticated by the compiler.
pub struct TrustedScope {
    pub scope_hash: String,
    pub actor_hash: String,
    pub intent_hash: String,
}

/// Immutable request, policy and computed variables for one contract.
pub struct Runtime {
    compiled: run::CompiledContract,
    mode: ExecutionMode,
}

/// Run the same Hypervisor pipeline as the CLI, without writing execution.json.
pub fn compile(input: &Path, options: CompileOptions<'_>) -> Result<Runtime, RuntimeError> {
    let mode = options.mode;
    let compiled = run::compile_contract(input, options).map_err(|e| RuntimeError::Compile {
        code: agent::public_compile_code(&e),
    })?;
    Ok(Runtime { compiled, mode })
}

impl Runtime {
    /// Canonical JSON, without the CLI's line terminator.
    pub fn request_bytes(&self) -> Result<Vec<u8>, RuntimeError> {
        fct_render::to_json_compact(&self.compiled.payload)
            .map(String::into_bytes)
            .map_err(|_| RuntimeError::Internal)
    }

    /// Appendix F records permission, not entry into a callback or its outcome.
    pub fn execution_bytes(&self) -> Result<Vec<u8>, RuntimeError> {
        let value = artifact::build_execution_artifact(
            &self.compiled.payload,
            &self.compiled.guard_decisions,
        )
        .map_err(|_| RuntimeError::Evidence)?;
        serde_json_canonicalizer::to_vec(&value).map_err(|_| RuntimeError::Evidence)
    }

    /// Bind one trusted observational handler. Mutations require the ledger route
    /// and are deliberately not exposed by this read-only facade.
    pub fn bind_read(
        self,
        name: &str,
        scope: TrustedScope,
        limits: ActionLimits,
        handler: impl Fn(Value) -> Result<Value, RuntimeError> + Send + Sync + 'static,
    ) -> Result<ReadSession, RuntimeError> {
        let mut executor = self.compiled.executor().map_err(|_| RuntimeError::Tool)?;
        if self.compiled.payload.metadata.facet_version != fct_ast::PREVIEW_VERSION
            || !executor
                .contract(name)
                .is_some_and(|c| c.effect() == "read")
        {
            return Err(RuntimeError::Tool);
        }
        executor.register_bounded_handler(name.to_owned(), limits.clone(), move |call| {
            let args = fct_engine::value_node_map_to_json(&call.arguments)?;
            let failed = || EngineError::HandlerFailed {
                name: call.tool_name.clone(),
            };
            let result = handler(args).map_err(|_| failed())?;
            run::json_to_value_node(&result).map_err(|_| failed())
        })?;
        Ok(ReadSession {
            runtime: self,
            name: name.into(),
            scope,
            limits,
            executor: Some(executor),
        })
    }
}

/// One turn only, even on rejection. Recompile and rebind for another intent.
///
/// ```compile_fail,E0616
/// fn bypass(session: &facet_compiler::ReadSession) {
///     let _ = &session.executor;
/// }
/// ```
pub struct ReadSession {
    runtime: Runtime,
    name: String,
    scope: TrustedScope,
    limits: ActionLimits,
    executor: Option<ToolExecutor>,
}

pub(super) fn invocation(
    tool_name: String,
    args: serde_json::Map<String, Value>,
    invocation_id: Option<String>,
) -> Result<ToolInvocation, RuntimeError> {
    Ok(ToolInvocation {
        tool_name,
        invocation_id,
        arguments: args
            .into_iter()
            .map(|(k, v)| run::json_to_value_node(&v).map(|v| (k, v)))
            .collect::<anyhow::Result<_>>()
            .map_err(|_| RuntimeError::Arguments)?,
    })
}

fn single_call(
    bound: &str,
    name: &str,
    arguments: &[u8],
    limits: &ActionLimits,
    id: Option<&str>,
) -> Result<ToolInvocation, RuntimeError> {
    if name != bound {
        return Err(RuntimeError::Tool);
    }
    limits.check_start()?;
    limits.check_count(1)?;
    if arguments.len() > limits.max_payload_bytes {
        return Err(ActionLimit::PayloadBytes.into());
    }
    let Value::Object(args) =
        fct_adapter::decode_json(arguments).map_err(|_| RuntimeError::Arguments)?
    else {
        return Err(RuntimeError::Arguments);
    };
    limits.check_payload(&serde_json::json!({"name":name,"arguments":args,"id":id}))?;
    invocation(name.to_owned(), args, id.map(str::to_owned))
}

fn guard_inputs<'a>(
    runtime: &'a mut Runtime,
    scope: &'a TrustedScope,
) -> (OperationContext<'a>, &'a mut Vec<GuardDecision>) {
    let compiled = &mut runtime.compiled;
    let meta = &compiled.payload.metadata;
    (
        OperationContext {
            scope_hash: &scope.scope_hash,
            actor_hash: &scope.actor_hash,
            intent_hash: &scope.intent_hash,
            document_hash: &meta.document_hash,
            host_profile_id: &meta.host_profile_id,
            mode: runtime.mode,
            policy: compiled.effective_policy.as_ref(),
            computed_vars: Some(&compiled.computed_vars),
        },
        &mut compiled.guard_decisions,
    )
}

fn acknowledge(
    events: &mut Vec<GuardDecision>,
    decision: &fct_engine::ExecutionGuardDecision,
    record: impl FnOnce(&GuardDecision) -> bool,
) -> fct_engine::EngineResult<()> {
    let event = guard::render_decision(decision, events.len() + 1);
    let acknowledged = record(&event);
    events.push(event);
    acknowledged
        .then_some(())
        .ok_or(EngineError::LedgerUnavailable)
}

impl ReadSession {
    pub fn execution_bytes(&self) -> Result<Vec<u8>, RuntimeError> {
        self.runtime.execution_bytes()
    }

    /// The host must acknowledge the decision before dispatch. A false return
    /// stops dispatch with F455, even when policy would have allowed the call.
    pub fn guarded_invoke(
        &mut self,
        name: &str,
        arguments: &[u8],
        record: impl FnOnce(&GuardDecision) -> bool,
    ) -> Result<Value, RuntimeError> {
        let executor = self.executor.take().ok_or(RuntimeError::Context)?;
        let call = single_call(&self.name, name, arguments, &self.limits, None)?;
        self.dispatch(&executor, call, record)
    }

    /// One nonempty turn of calls to this read binding. Preflight the entire
    /// turn before recording or entering any callback. No rollback on failure.
    pub fn guarded_batch(
        &mut self,
        raw: &[u8],
        mut record: impl FnMut(&GuardDecision) -> bool,
    ) -> Result<Vec<Value>, RuntimeError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Call {
            id: String,
            name: String,
            arguments: serde_json::Map<String, Value>,
        }

        let executor = self.executor.take().ok_or(RuntimeError::Context)?;
        self.limits.check_start()?;
        if raw.len() > self.limits.max_payload_bytes {
            return Err(ActionLimit::PayloadBytes.into());
        }
        let Value::Array(items) =
            fct_adapter::decode_json(raw).map_err(|_| RuntimeError::Arguments)?
        else {
            return Err(RuntimeError::Arguments);
        };
        if items.is_empty() {
            return Err(RuntimeError::Arguments);
        }
        self.limits.check_count(items.len())?;
        self.limits.check_payload(&items)?;
        let mut ids = std::collections::HashSet::new();
        let mut calls = Vec::with_capacity(items.len());
        for item in items {
            if !item.is_object() {
                return Err(RuntimeError::Arguments);
            }
            let call: Call = serde_json::from_value(item).map_err(|_| RuntimeError::Arguments)?;
            if call.name != self.name {
                return Err(RuntimeError::Tool);
            }
            if call.id.trim().is_empty() || !ids.insert(call.id.clone()) {
                return Err(RuntimeError::Arguments);
            }
            let call = invocation(call.name, call.arguments, Some(call.id))?;
            executor.validate_invocation(&call)?;
            calls.push(call);
        }
        calls
            .into_iter()
            .map(|call| self.dispatch(&executor, call, &mut record))
            .collect()
    }

    fn dispatch(
        &mut self,
        executor: &ToolExecutor,
        invocation: ToolInvocation,
        record: impl FnOnce(&GuardDecision) -> bool,
    ) -> Result<Value, RuntimeError> {
        self.limits.check_start()?;
        let (context, events) = guard_inputs(&mut self.runtime, &self.scope);
        let result = executor.execute_read(invocation, &context, |decision| {
            acknowledge(events, decision, record)
        })?;
        Ok(fct_engine::value_node_to_json(&result.result)?)
    }
}

/// Verify against a caller-supplied head. Appendix F also requires profile and mode.
pub fn verify(
    path: &Path,
    context: Option<(&str, &str)>,
    expected_head: &str,
    trust_policy: Option<&Path>,
) -> Result<Value, RuntimeError> {
    verify::verify_report(path, context, Some(expected_head), trust_policy)
        .map_err(|_| RuntimeError::Evidence)
}

/// Anchored, offline replay only. No executor or callback can be supplied.
pub fn replay(
    path: &Path,
    expected_head: &str,
    snapshot: &str,
    result: Option<&Path>,
) -> Result<Value, RuntimeError> {
    verify::replay_report(path, expected_head, snapshot, result, false)
        .map_err(|_| RuntimeError::Evidence)
}
