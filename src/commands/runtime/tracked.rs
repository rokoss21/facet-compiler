//! Single-operation host binding for keyed downstream writes.
use super::*;
use fct_engine::{
    AttemptRecording, ConfirmedOutcome, Downstream, Idempotency, OperationLedger, RetryPolicy,
};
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

/// Trusted host envelope, never a tool argument. The canonical request is derived locally.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Recording {
    run_id: String,
    turn: u64,
    call_id: String,
    provider_id: String,
    provider_version: String,
    provider_request: Value,
    provider_response: Value,
    verified_snapshot: Value,
}

impl Recording {
    fn decode(raw: &[u8]) -> Result<Self, RuntimeError> {
        let value = fct_adapter::decode_json(raw).map_err(|_| RuntimeError::Context)?;
        let input: Self = serde_json::from_value(value).map_err(|_| RuntimeError::Context)?;
        // Labels are retained, unlike the request, response and snapshot commitments.
        if [
            &input.run_id,
            &input.call_id,
            &input.provider_id,
            &input.provider_version,
        ]
        .iter()
        .any(|label| label.len() > 256)
        {
            return Err(RuntimeError::Context);
        }
        Ok(input)
    }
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
        self.invoke(name, arguments, None, record, confirm)
    }

    /// Opt in to §13.10 after the host verifies the snapshot and complete turn.
    pub fn guarded_invoke_recorded(
        &mut self,
        name: &str,
        arguments: &[u8],
        recording: &[u8],
        record: impl FnOnce(&GuardDecision) -> bool,
        confirm: impl FnOnce(&str, i64) -> Option<ConfirmedOutcome>,
    ) -> Result<Value, RuntimeError> {
        self.invoke(name, arguments, Some(recording), record, confirm)
    }

    fn invoke(
        &mut self,
        name: &str,
        arguments: &[u8],
        recording: Option<&[u8]>,
        record: impl FnOnce(&GuardDecision) -> bool,
        confirm: impl FnOnce(&str, i64) -> Option<ConfirmedOutcome>,
    ) -> Result<Value, RuntimeError> {
        let executor = self.executor.take().ok_or(RuntimeError::Context)?;
        let capture = recording
            .map(|raw| {
                let input = Recording::decode(raw)?;
                let canonical = serde_json::to_value(&self.runtime.compiled.payload)
                    .map_err(|_| RuntimeError::Internal)?;
                Ok::<_, RuntimeError>((input, canonical))
            })
            .transpose()?;
        let call = single_call(
            &self.name,
            name,
            arguments,
            &self.limits,
            capture.as_ref().map(|(input, _)| input.call_id.as_str()),
        )?;
        let options = &self.options;
        let (context, events) = guard_inputs(&mut self.runtime, &self.scope);
        let mut ledger = OperationLedger::open(&options.path, context.scope_hash, options.budget)?;
        let log =
            |decision: &fct_engine::ExecutionGuardDecision| acknowledge(events, decision, record);
        let reserved = match (&capture, options.retry_of) {
            (Some((input, canonical)), retry) => executor.reserve_recorded(
                call,
                &context,
                &mut ledger,
                options.charge,
                retry,
                &AttemptRecording {
                    run_id: &input.run_id,
                    turn: input.turn,
                    provider_id: &input.provider_id,
                    provider_version: &input.provider_version,
                    canonical_request: canonical,
                    provider_request: &input.provider_request,
                    provider_response: &input.provider_response,
                    verified_snapshot: &input.verified_snapshot,
                },
                log,
            )?,
            (None, Some(previous)) => executor.retry_operation(
                call,
                &context,
                &mut ledger,
                options.charge,
                previous,
                log,
            )?,
            (None, None) => {
                executor.reserve_operation(call, &context, &mut ledger, options.charge, log)?
            }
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
