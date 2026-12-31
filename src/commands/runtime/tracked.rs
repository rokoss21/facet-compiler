//! Single-operation host binding for keyed downstream writes.
use super::*;
use fct_engine::{ConfirmedOutcome, Downstream, Idempotency, OperationLedger, RetryPolicy};
use std::path::PathBuf;

/// All fields come from the trusted host. Opening a missing store never creates one.
pub struct WriteOptions {
    pub path: PathBuf,
    pub budget: i64,
    pub charge: i64,
    pub service: String,
    pub max_calls: u32,
    pub retry_of: Option<i64>,
}

/// No raw handler or transferable permission is exposed.
///
/// ```compile_fail,E0616
/// fn bypass(session: &facet_compiler::WriteSession) {
///     let _ = &session.executor;
/// }
/// ```
pub struct WriteSession {
    runtime: Runtime,
    name: String,
    scope: TrustedScope,
    options: WriteOptions,
    limits: ActionLimits,
    executor: Option<ToolExecutor>,
}

impl Runtime {
    /// Only for services that actually honor the operation key.
    pub fn bind_keyed_write(
        self,
        name: &str,
        scope: TrustedScope,
        options: WriteOptions,
        limits: ActionLimits,
        handler: impl Fn(Value, &str) -> Result<Value, RuntimeError> + Send + Sync + 'static,
    ) -> Result<WriteSession, RuntimeError> {
        if self.mode != ExecutionMode::Exec {
            return Err(RuntimeError::Pure);
        }
        let mut executor = self.compiled.executor().map_err(|_| RuntimeError::Tool)?;
        if self.compiled.payload.metadata.facet_version != fct_ast::PREVIEW_VERSION
            || !executor
                .contract(name)
                .is_some_and(|c| c.effect() == "write")
        {
            return Err(RuntimeError::Tool);
        }
        let downstream = Downstream {
            service: options.service.clone(),
            idempotency: Idempotency::OperationKey,
            retry: RetryPolicy::AfterConfirmedFailure {
                max_calls: options.max_calls,
            },
        };
        executor.register_bounded_downstream(
            name.into(),
            downstream,
            limits.clone(),
            move |call, key| {
                let args = fct_engine::value_node_map_to_json(&call.arguments)?;
                let failed = || EngineError::HandlerFailed {
                    name: call.tool_name.clone(),
                };
                let result = handler(args, key.ok_or_else(failed)?).map_err(|_| failed())?;
                run::json_to_value_node(&result).map_err(|_| failed())
            },
        )?;
        Ok(WriteSession {
            runtime: self,
            name: name.into(),
            scope,
            options,
            limits,
            executor: Some(executor),
        })
    }
}

impl WriteSession {
    pub fn execution_bytes(&self) -> Result<Vec<u8>, RuntimeError> {
        self.runtime.execution_bytes()
    }

    /// Confirm against independent evidence for this key and attempt. Never
    /// infer success or absence of effect from the return value alone.
    pub fn guarded_invoke(
        &mut self,
        name: &str,
        arguments: &[u8],
        record: impl FnOnce(&GuardDecision) -> bool,
        confirm: impl FnOnce(&str, i64) -> Option<ConfirmedOutcome>,
    ) -> Result<Value, RuntimeError> {
        let executor = self.executor.take().ok_or(RuntimeError::Context)?;
        let call = single_call(&self.name, name, arguments, &self.limits)?;
        let options = &self.options;
        let (context, events) = guard_inputs(&mut self.runtime, &self.scope);
        let mut ledger = OperationLedger::open(&options.path, context.scope_hash, options.budget)?;
        let log =
            |decision: &fct_engine::ExecutionGuardDecision| acknowledge(events, decision, record);
        let reserved = match options.retry_of {
            Some(previous) => executor.retry_operation(
                call,
                &context,
                &mut ledger,
                options.charge,
                previous,
                log,
            )?,
            None => executor.reserve_operation(call, &context, &mut ledger, options.charge, log)?,
        };
        if let Err(limit) = self.limits.check_start() {
            reserved.cancel()?;
            return Err(limit.into());
        }
        let attempt = reserved.attempt_id();
        let result = reserved
            .dispatch(|proposal, _| confirm(proposal.operation_id(), attempt))
            .map_err(|e| match e {
                EngineError::OperationFailedConfirmed => RuntimeError::FailedConfirmed,
                _ => RuntimeError::Unknown,
            })?;
        fct_engine::value_node_to_json(&result.result).map_err(|_| RuntimeError::Unknown)
    }
}
