//! Native facade. Host identity, configuration and callbacks never come from tool arguments.
use super::{agent, artifact, guard, run, verify};
use fct_engine::{
    ActionLimit, ActionLimits, EngineError, ExecutionMode, OperationContext, ToolExecutor,
    ToolInvocation,
};
use fct_render::GuardDecision;
use serde_json::Value;
use std::path::Path;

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
    #[error("expected a bound, exposed read tool in the current preview")]
    Tool,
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

/// One attempt only, even on rejection. Recompile and rebind for another intent.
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
        if name != self.name {
            return Err(RuntimeError::Tool);
        }
        self.limits.check_start()?;
        self.limits.check_count(1)?;
        if arguments.len() > self.limits.max_payload_bytes {
            return Err(ActionLimit::PayloadBytes.into());
        }
        let Value::Object(args) =
            fct_adapter::decode_json(arguments).map_err(|_| RuntimeError::Arguments)?
        else {
            return Err(RuntimeError::Arguments);
        };
        self.limits
            .check_payload(&serde_json::json!({"name":name,"arguments":args,"id":null}))?;
        let invocation = invocation(self.name.clone(), args, None)?;
        let compiled = &mut self.runtime.compiled;
        let meta = &compiled.payload.metadata;
        let context = OperationContext {
            scope_hash: &self.scope.scope_hash,
            actor_hash: &self.scope.actor_hash,
            intent_hash: &self.scope.intent_hash,
            document_hash: &meta.document_hash,
            host_profile_id: &meta.host_profile_id,
            mode: self.runtime.mode,
            policy: compiled.effective_policy.as_ref(),
            computed_vars: Some(&compiled.computed_vars),
        };
        let events = &mut compiled.guard_decisions;
        let result = executor.execute_read(invocation, &context, |decision| {
            let event = guard::render_decision(decision, events.len() + 1);
            let acknowledged = record(&event);
            events.push(event);
            if !acknowledged {
                return Err(EngineError::LedgerUnavailable);
            }
            Ok(())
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
