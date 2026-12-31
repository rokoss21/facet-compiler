// ============================================================================
// TOOL EXECUTION ENGINE
// ============================================================================
// Runtime tool calling system for FACET interfaces
// Supports multiple LLM providers: OpenAI, Anthropic, Llama

#[cfg(not(target_family = "wasm"))]
mod bounds;
#[cfg(not(target_family = "wasm"))]
pub use bounds::{ActionLimits, Cancellation};
#[cfg(not(target_family = "wasm"))]
mod guarded;
#[cfg(not(target_family = "wasm"))]
pub use guarded::{
    execute_guarded_turn, ApprovalDecision, ApprovalPolicy, GuardBinding, GuardedAttempt,
    GuardedReservation, GuardedTool, HumanApproval,
};

use crate::call_guard::{evaluate_call, CallDecision, OpDesc};
use crate::errors::{EngineError, EngineResult};
use crate::operation::{OperationClaims, OperationContext, OperationProposal};
use crate::r_dag::ExecutionGuardDecision;
#[cfg(not(target_family = "wasm"))]
use crate::{
    ledger::{ConfirmedOutcome, Downstream, Idempotency, OperationLedger},
    AttemptRecording,
};
#[cfg(test)]
use fct_ast::FACET_VERSION;
use fct_ast::{FunctionSignature, OrderedMap, ValueNode};
use fct_validator::{ToolContract, ValidationError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

// ============================================================================
// CORE TYPES
// ============================================================================

/// Tool definition in FACET
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Tool name (unique identifier)
    pub name: String,
    /// Tool description for LLM
    pub description: String,
    /// Input schema (JSON Schema format)
    pub input_schema: serde_json::Value,
    /// Optional output schema
    pub output_schema: Option<serde_json::Value>,
}

/// Tool invocation request
#[derive(Debug, Clone)]
pub struct ToolInvocation {
    /// Tool name to invoke
    pub tool_name: String,
    /// Arguments passed to the tool
    pub arguments: HashMap<String, ValueNode>,
    /// Optional invocation ID for tracking
    pub invocation_id: Option<String>,
}

/// A successful return. Handler failures travel only through EngineResult::Err.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResult {
    /// Tool name that was invoked
    pub tool_name: String,
    /// Result value
    pub result: ValueNode,
    /// Invocation ID if provided
    pub invocation_id: Option<String>,
}

/// Tool execution handler function type
pub type ToolHandler = Box<dyn Fn(&ToolInvocation) -> EngineResult<ValueNode> + Send + Sync>;

// ============================================================================
// TOOL EXECUTOR
// ============================================================================

#[cfg(not(target_family = "wasm"))]
type DurableHandler =
    Box<dyn Fn(&ToolInvocation, Option<&str>) -> EngineResult<ValueNode> + Send + Sync>;

enum Handler {
    Plain(ToolHandler),
    #[cfg(not(target_family = "wasm"))]
    Bounded(std::sync::Arc<bounds::BoundedHandler>),
    #[cfg(not(target_family = "wasm"))]
    Durable(Downstream, DurableHandler),
}

// Only record_decision issues this permit. The registered handler and
// validated arguments cannot be swapped between authorization and entry.
struct AuthorizedCall<'a> {
    executor: &'a ToolExecutor,
    invocation: ToolInvocation,
}

/// Tool execution engine
/// Manages tool registration, validation, and execution.
///
/// The raw handler registry is not part of the host API.
///
/// ```compile_fail,E0616
/// fn raw(executor: &fct_engine::ToolExecutor) {
///     let _ = &executor.handlers;
/// }
/// ```
pub struct ToolExecutor {
    edition: fct_ast::Edition,
    /// Registered tools
    tools: HashMap<String, ToolDefinition>,
    contracts: HashMap<String, ToolContract>,
    /// Tool handlers (runtime implementations)
    handlers: HashMap<String, Handler>,
}

/// Single-use capability tied to the authorized invocation, executor and store.
/// Dropping it leaves a reservation for explicit quiescent recovery.
///
/// ```compile_fail,E0382
/// fn reuse(ticket: fct_engine::ReservedOperation<'_>) {
///     let _ = ticket.dispatch(|_, _| None);
///     let _ = ticket.dispatch(|_, _| None);
/// }
/// ```
#[cfg(not(target_family = "wasm"))]
#[must_use = "dispatch or cancel this reservation"]
pub struct ReservedOperation<'a> {
    permit: AuthorizedCall<'a>,
    ledger: &'a OperationLedger,
    id: i64,
    proposal: OperationProposal,
    recording: bool,
}

#[cfg(not(target_family = "wasm"))]
impl ReservedOperation<'_> {
    pub fn attempt_id(&self) -> i64 {
        self.id
    }

    pub fn proposal(&self) -> &OperationProposal {
        &self.proposal
    }

    pub fn cancel(self) -> EngineResult<()> {
        self.ledger.transition(self.id, "reserved", "cancelled")
    }

    /// Confirm only from authoritative host evidence, not merely a typed reply.
    /// The callback never sees invalid returns or untrusted handler errors.
    pub fn dispatch(
        self,
        confirm: impl FnOnce(&OperationProposal, &ToolResult) -> Option<ConfirmedOutcome>,
    ) -> EngineResult<ToolResult> {
        self.ledger.transition(self.id, "reserved", "dispatching")?;
        self.dispatch_after_entry(confirm)
    }

    fn dispatch_after_entry(
        self,
        confirm: impl FnOnce(&OperationProposal, &ToolResult) -> Option<ConfirmedOutcome>,
    ) -> EngineResult<ToolResult> {
        let result = self.permit.dispatch(Some(self.proposal.operation_id()));
        let outcome = match &result {
            Ok(value) => confirm(&self.proposal, value),
            Err(_) => None,
        };
        let result_hash = match (&result, outcome) {
            (Ok(tool), Some(ConfirmedOutcome::Succeeded)) if self.recording => Some(
                value_node_to_json(&tool.result)
                    .and_then(|v| crate::evidence::digest(&v))
                    .map_err(|_| EngineError::LedgerOutcomeUnknown)?,
            ),
            _ => None,
        };
        self.ledger
            .commit_state(
                self.id,
                "dispatching",
                outcome.map_or("unknown", ConfirmedOutcome::state),
                result_hash.as_deref(),
            )
            .map_err(|_| EngineError::LedgerOutcomeUnknown)?;
        let result = result?;
        match outcome {
            Some(ConfirmedOutcome::Succeeded) => Ok(result),
            Some(ConfirmedOutcome::FailedConfirmed) => Err(EngineError::OperationFailedConfirmed),
            None => Err(EngineError::LedgerOutcomeUnknown),
        }
    }
}

impl ToolExecutor {
    /// Create a new tool executor
    pub fn new() -> Self {
        Self::for_edition(fct_ast::Edition::Legacy)
    }

    pub fn for_edition(edition: fct_ast::Edition) -> Self {
        Self {
            edition,
            tools: HashMap::new(),
            contracts: HashMap::new(),
            handlers: HashMap::new(),
        }
    }

    /// Legacy registration without a checked interface signature.
    pub fn register_tool(&mut self, tool: ToolDefinition) -> EngineResult<()> {
        if self.edition != fct_ast::Edition::Legacy {
            return Err(EngineError::ConstraintViolation {
                message: "This edition requires a typed tool contract".into(),
            });
        }
        self.insert_tool(tool)
    }

    fn insert_tool(&mut self, tool: ToolDefinition) -> EngineResult<()> {
        if self.tools.contains_key(&tool.name) {
            return Err(EngineError::ExecutionError {
                message: format!("Tool '{}' is already registered", tool.name),
            });
        }

        self.tools.insert(tool.name.clone(), tool);
        Ok(())
    }

    /// Hosts supplying a definition must match both directions of the contract.
    pub fn register_interface_tool(
        &mut self,
        tool: ToolDefinition,
        signature: &FunctionSignature,
    ) -> EngineResult<()> {
        let (interface, _) =
            tool.name
                .split_once('.')
                .ok_or_else(|| EngineError::ConstraintViolation {
                    message: "Expected a qualified tool name".into(),
                })?;
        let contract = ToolContract::for_edition(interface, signature, self.edition)
            .map_err(contract_error)?;
        if tool.name != contract.name()
            || &tool.input_schema != contract.input_schema()
            || tool.output_schema.as_ref() != Some(contract.output_schema())
        {
            return Err(EngineError::ConstraintViolation {
                message: "Tool definition does not match the resolved signature".into(),
            });
        }
        self.register_contract(contract, tool.description)
    }

    /// Register a descriptor from the renderer's allowed exposure set.
    pub fn register_contract(
        &mut self,
        contract: ToolContract,
        description: String,
    ) -> EngineResult<()> {
        if contract.facet_version() != self.edition.version() {
            return Err(EngineError::ConstraintViolation {
                message: "Tool contract belongs to a different FACET edition".into(),
            });
        }
        contract.validate_dispatch().map_err(contract_error)?;
        let name = contract.name().to_owned();
        self.insert_tool(ToolDefinition {
            name: name.clone(),
            description,
            input_schema: contract.input_schema().clone(),
            output_schema: Some(contract.output_schema().clone()),
        })?;
        self.contracts.insert(name, contract);
        Ok(())
    }

    pub fn contract(&self, name: &str) -> Option<&ToolContract> {
        self.contracts.get(name)
    }

    /// Bound the wait and result size of a host handler. The caller checks
    /// turn count and payload before submitting any calls for authorization.
    #[cfg(not(target_family = "wasm"))]
    pub fn register_bounded_handler(
        &mut self,
        tool_name: String,
        limits: ActionLimits,
        handler: impl Fn(&ToolInvocation) -> EngineResult<ValueNode> + Send + Sync + 'static,
    ) -> EngineResult<()> {
        self.insert_handler(
            tool_name,
            Handler::Bounded(std::sync::Arc::new(bounds::BoundedHandler::new(
                limits,
                Box::new(move |call, _| handler(call)),
            ))),
        )
    }

    /// Register a tool handler (runtime implementation)
    pub fn register_handler<F>(&mut self, tool_name: String, handler: F) -> EngineResult<()>
    where
        F: Fn(&ToolInvocation) -> EngineResult<ValueNode> + Send + Sync + 'static,
    {
        self.insert_handler(tool_name, Handler::Plain(Box::new(handler)))
    }

    fn insert_handler(&mut self, tool_name: String, handler: Handler) -> EngineResult<()> {
        if !self.tools.contains_key(&tool_name) {
            return Err(EngineError::ExecutionError {
                message: format!("Tool '{}' is not registered", tool_name),
            });
        }

        self.handlers.insert(tool_name, handler);
        Ok(())
    }

    /// Use the same worker limits for tracked calls, keeping the operation
    /// key separate from the invocation and any provider correlation ID.
    #[cfg(not(target_family = "wasm"))]
    pub fn register_bounded_downstream(
        &mut self,
        name: String,
        downstream: Downstream,
        limits: ActionLimits,
        handler: impl Fn(&ToolInvocation, Option<&str>) -> EngineResult<ValueNode>
            + Send
            + Sync
            + 'static,
    ) -> EngineResult<()> {
        let worker = std::sync::Arc::new(bounds::BoundedHandler::new(limits, Box::new(handler)));
        self.register_downstream(name, downstream, move |call, key| worker.invoke(call, key))
    }

    /// Durable-only registration. The optional key is separate from provider correlation.
    #[cfg(not(target_family = "wasm"))]
    pub fn register_downstream<F>(
        &mut self,
        name: String,
        downstream: Downstream,
        handler: F,
    ) -> EngineResult<()>
    where
        F: Fn(&ToolInvocation, Option<&str>) -> EngineResult<ValueNode> + Send + Sync + 'static,
    {
        if !matches!(
            self.edition,
            fct_ast::Edition::Alpha5
                | fct_ast::Edition::Alpha6
                | fct_ast::Edition::Alpha7
                | fct_ast::Edition::Alpha8
                | fct_ast::Edition::Alpha9
                | fct_ast::Edition::Alpha10
                | fct_ast::Edition::Alpha11
                | fct_ast::Edition::Preview
        ) || self.contract(&name).is_none()
            || downstream.service.trim().is_empty()
            || downstream.limit() == 0
        {
            return Err(EngineError::InvalidOperationContext);
        }
        self.handlers
            .insert(name, Handler::Durable(downstream, Box::new(handler)));
        Ok(())
    }

    /// Get tool definition by name
    pub fn get_tool(&self, name: &str) -> Option<&ToolDefinition> {
        self.tools.get(name)
    }

    /// List all registered tools
    pub fn list_tools(&self) -> Vec<&ToolDefinition> {
        self.tools.values().collect()
    }

    /// Check registration and, for interface tools, the declared FTS parameters.
    pub fn validate_invocation(&self, invocation: &ToolInvocation) -> EngineResult<()> {
        if !self.tools.contains_key(&invocation.tool_name) {
            return Err(EngineError::ExecutionError {
                message: format!("Tool '{}' not found", invocation.tool_name),
            });
        }

        if let Some(contract) = self.contract(&invocation.tool_name) {
            contract
                .validate_arguments(&invocation.arguments)
                .map_err(|violation| EngineError::InvalidArguments {
                    name: invocation.tool_name.clone(),
                    violation,
                })?;
        }
        if !self.handlers.contains_key(&invocation.tool_name) {
            return Err(EngineError::ExecutionError {
                message: format!("No handler registered for tool '{}'", invocation.tool_name),
            });
        }

        Ok(())
    }

    /// Evaluate policy guard for a tool call and produce a guard decision event.
    pub fn evaluate_tool_call_guard(
        &self,
        invocation: &ToolInvocation,
        policy: Option<&OrderedMap<String, ValueNode>>,
        computed_vars: Option<&HashMap<String, ValueNode>>,
        mode: &str,
        host_profile_id: &str,
        effect_class: Option<&str>,
    ) -> EngineResult<ExecutionGuardDecision> {
        let registered_effect = self
            .contract(&invocation.tool_name)
            .map(ToolContract::effect);
        let conflicting_effect = registered_effect.is_some() && registered_effect != effect_class;
        let effect_class = registered_effect.or(effect_class);
        let desc = OpDesc {
            edition: self.edition,
            op: "tool_call",
            name: &invocation.tool_name,
            effect_class,
            mode,
            profile: "hypervisor",
        };
        let mut decision = evaluate_call(policy, desc, computed_vars);
        // Preserve a known policy deny in exec; missing evidence cannot grant a call.
        let invalid_effect = !effect_class.is_some_and(crate::r_dag::is_valid_effect_class);
        if decision.allowed && (conflicting_effect || invalid_effect) {
            decision = CallDecision::denied("F455", None);
        }
        let input_hash = tool_call_input_hash(
            &invocation.tool_name,
            &invocation.arguments,
            host_profile_id,
            self.edition.version(),
        )?;

        Ok(desc.event(&decision, input_hash))
    }

    /// Return the decision on success. Use execute_recorded to retain denials too.
    pub fn execute_with_guard(
        &self,
        invocation: ToolInvocation,
        policy: Option<&OrderedMap<String, ValueNode>>,
        computed_vars: Option<&HashMap<String, ValueNode>>,
        mode: &str,
        host_profile_id: &str,
        effect_class: Option<&str>,
    ) -> EngineResult<(ToolResult, ExecutionGuardDecision)> {
        self.execute_recorded(
            invocation,
            policy,
            computed_vars,
            mode,
            host_profile_id,
            effect_class,
            |_| Ok(()),
        )
    }

    /// Pass the exact decision to the host before dispatch, including on denial.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_recorded(
        &self,
        invocation: ToolInvocation,
        policy: Option<&OrderedMap<String, ValueNode>>,
        computed_vars: Option<&HashMap<String, ValueNode>>,
        mode: &str,
        host_profile_id: &str,
        effect_class: Option<&str>,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<(ToolResult, ExecutionGuardDecision)> {
        self.require_inline_route(&invocation)?;
        let (permit, decision) = self.authorize_recorded(
            invocation,
            policy,
            computed_vars,
            mode,
            host_profile_id,
            effect_class,
            record,
        )?;
        let result = permit.dispatch(None)?;
        Ok((result, decision))
    }

    /// Compute a proposed binding without recording, claiming or dispatching.
    /// execute_operation always rebinds the actual invocation itself.
    pub fn propose_operation(
        &self,
        invocation: &ToolInvocation,
        context: &OperationContext<'_>,
    ) -> EngineResult<OperationProposal> {
        let contract = self.operation_contract(invocation)?;
        self.validate_invocation(invocation)?;
        OperationProposal::for_validated_call(context, contract, invocation)
    }

    /// One §13.7 tracked call. The host validates the complete turn first.
    /// Use the same claims store across attempts; a guard ALLOW does not mean
    /// a duplicate entered the handler. Failed handlers never free a claim.
    pub fn execute_operation(
        &self,
        invocation: ToolInvocation,
        context: &OperationContext<'_>,
        claims: &mut OperationClaims,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<(ToolResult, ExecutionGuardDecision)> {
        self.require_inline_route(&invocation)?;
        let contract = self.operation_contract(&invocation)?;
        let proposal = self.propose_operation(&invocation, context)?;
        let (permit, decision) = self.authorize_operation(invocation, context, contract, record)?;
        claims.claim(proposal)?;
        let result = permit.dispatch(None)?;
        Ok((result, decision))
    }

    fn require_inline_route(&self, _invocation: &ToolInvocation) -> EngineResult<()> {
        #[cfg(not(target_family = "wasm"))]
        if matches!(
            self.handlers.get(&_invocation.tool_name),
            Some(Handler::Durable(..))
        ) {
            return Err(EngineError::InvalidOperationContext);
        }
        Ok(())
    }

    fn authorize_operation(
        &self,
        invocation: ToolInvocation,
        context: &OperationContext<'_>,
        contract: &ToolContract,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<(AuthorizedCall<'_>, ExecutionGuardDecision)> {
        let mode = match context.mode {
            crate::ExecutionMode::Pure => "pure",
            crate::ExecutionMode::Exec => "exec",
        };
        self.authorize_recorded(
            invocation,
            context.policy,
            context.computed_vars,
            mode,
            context.host_profile_id,
            Some(contract.effect()),
            record,
        )
    }

    /// The host must ensure a registered read really is observational.
    #[cfg(not(target_family = "wasm"))]
    pub fn execute_read(
        &self,
        invocation: ToolInvocation,
        context: &OperationContext<'_>,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<ToolResult> {
        let contract = self.operation_contract(&invocation)?;
        if !matches!(
            self.edition,
            fct_ast::Edition::Alpha5
                | fct_ast::Edition::Alpha6
                | fct_ast::Edition::Alpha7
                | fct_ast::Edition::Alpha8
                | fct_ast::Edition::Alpha9
                | fct_ast::Edition::Alpha10
                | fct_ast::Edition::Alpha11
                | fct_ast::Edition::Preview
        ) || contract.effect() != "read"
        {
            return Err(EngineError::InvalidOperationContext);
        }
        self.require_inline_route(&invocation)?;
        context.validated_id()?;
        let (permit, _) = self.authorize_operation(invocation, context, contract, record)?;
        permit.dispatch(None)
    }

    /// Reserve one call after host preflight of the complete turn. Charge is
    /// chosen by the trusted host, never read from unvalidated provider data.
    #[cfg(not(target_family = "wasm"))]
    pub fn reserve_operation<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: &OperationContext<'_>,
        ledger: &'a mut OperationLedger,
        charge: i64,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<ReservedOperation<'a>> {
        self.reserve_attempt(invocation, context, ledger, charge, None, None, record)
    }

    /// Only after authoritative confirmation of no effect. No automatic redelivery.
    #[cfg(not(target_family = "wasm"))]
    pub fn retry_operation<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: &OperationContext<'_>,
        ledger: &'a mut OperationLedger,
        charge: i64,
        failed_attempt: i64,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<ReservedOperation<'a>> {
        if !matches!(
            self.edition,
            fct_ast::Edition::Alpha5
                | fct_ast::Edition::Alpha6
                | fct_ast::Edition::Alpha7
                | fct_ast::Edition::Alpha8
                | fct_ast::Edition::Alpha9
                | fct_ast::Edition::Alpha10
                | fct_ast::Edition::Alpha11
                | fct_ast::Edition::Preview
        ) {
            return Err(EngineError::InvalidOperationContext);
        }
        self.reserve_attempt(
            invocation,
            context,
            ledger,
            charge,
            Some(failed_attempt),
            None,
            record,
        )
    }

    /// Opt in to §13.10 for a correlated call (including an explicit retry).
    /// The host verifies turn completeness and snapshot authority first.
    #[cfg(not(target_family = "wasm"))]
    #[allow(clippy::too_many_arguments)]
    pub fn reserve_recorded<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: &OperationContext<'_>,
        ledger: &'a mut OperationLedger,
        charge: i64,
        retry_of: Option<i64>,
        recording: &AttemptRecording<'_>,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<ReservedOperation<'a>> {
        if !matches!(
            self.edition,
            fct_ast::Edition::Alpha6
                | fct_ast::Edition::Alpha7
                | fct_ast::Edition::Alpha8
                | fct_ast::Edition::Alpha9
                | fct_ast::Edition::Alpha10
                | fct_ast::Edition::Alpha11
                | fct_ast::Edition::Preview
        ) || context.mode != crate::ExecutionMode::Exec
        {
            return Err(EngineError::InvalidOperationContext);
        }
        self.reserve_attempt(
            invocation,
            context,
            ledger,
            charge,
            retry_of,
            Some(recording),
            record,
        )
    }

    #[cfg(not(target_family = "wasm"))]
    #[allow(clippy::too_many_arguments)]
    fn reserve_attempt<'a>(
        &'a self,
        invocation: ToolInvocation,
        context: &OperationContext<'_>,
        ledger: &'a mut OperationLedger,
        charge: i64,
        retry_of: Option<i64>,
        recording: Option<&AttemptRecording<'_>>,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<ReservedOperation<'a>> {
        if !matches!(
            self.edition,
            fct_ast::Edition::Alpha4
                | fct_ast::Edition::Alpha5
                | fct_ast::Edition::Alpha6
                | fct_ast::Edition::Alpha7
                | fct_ast::Edition::Alpha8
                | fct_ast::Edition::Alpha9
                | fct_ast::Edition::Alpha10
                | fct_ast::Edition::Alpha11
                | fct_ast::Edition::Preview
        ) {
            return Err(EngineError::InvalidOperationContext);
        }
        ledger.check_scope(context.scope_hash, charge)?;
        let contract = self.operation_contract(&invocation)?;
        // Pure mode may record a denial in the caller's guard log, never in SQLite.
        if context.mode == crate::ExecutionMode::Pure {
            self.authorize_operation(invocation, context, contract, record)?;
            return Err(EngineError::ToolIoProhibited {
                name: contract.name().to_owned(),
            });
        }
        let mut capture = recording
            .map(|r| r.prepare(context, contract, invocation.invocation_id.as_deref()))
            .transpose()?;
        let proposal = match self.propose_operation(&invocation, context) {
            Err(e @ EngineError::InvalidArguments { .. }) => {
                if let Some(c) = &capture {
                    ledger.rejected(c)?;
                }
                return Err(e);
            }
            other => other?,
        };
        let mut recorded = false;
        let decision = self.authorize_operation(invocation, context, contract, |decision| {
            record(decision)?;
            if let Some(c) = &mut capture {
                c.bind(&proposal, decision)?;
            }
            recorded = true;
            Ok(())
        });
        let permit = match decision {
            Ok((permit, _)) => permit,
            Err(e @ EngineError::PolicyDenied { .. }) => {
                ledger.denied(&proposal, charge, "F454", capture.as_ref())?;
                return Err(e);
            }
            Err(e @ EngineError::GuardUndecidable { .. }) => {
                ledger.denied(
                    &proposal,
                    charge,
                    "F455",
                    capture.as_ref().filter(|_| recorded),
                )?;
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        let downstream = match self.handlers.get(&permit.invocation.tool_name) {
            Some(Handler::Durable(downstream, _)) => Some(downstream),
            _ => None,
        };
        let id = ledger.reserve(
            &proposal,
            charge,
            downstream,
            retry_of,
            capture.as_ref(),
            None,
        )?;
        Ok(ReservedOperation {
            permit,
            ledger,
            id,
            proposal,
            recording: capture.is_some(),
        })
    }

    fn operation_contract(&self, invocation: &ToolInvocation) -> EngineResult<&ToolContract> {
        if !matches!(
            self.edition,
            fct_ast::Edition::Alpha3
                | fct_ast::Edition::Alpha4
                | fct_ast::Edition::Alpha5
                | fct_ast::Edition::Alpha6
                | fct_ast::Edition::Alpha7
                | fct_ast::Edition::Alpha8
                | fct_ast::Edition::Alpha9
                | fct_ast::Edition::Alpha10
                | fct_ast::Edition::Alpha11
                | fct_ast::Edition::Preview
        ) {
            return Err(EngineError::InvalidOperationContext);
        }
        self.contract(&invocation.tool_name)
            .ok_or(EngineError::InvalidOperationContext)
    }

    #[allow(clippy::too_many_arguments)]
    fn authorize_recorded(
        &self,
        invocation: ToolInvocation,
        policy: Option<&OrderedMap<String, ValueNode>>,
        computed_vars: Option<&HashMap<String, ValueNode>>,
        mode: &str,
        host_profile_id: &str,
        effect_class: Option<&str>,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<(AuthorizedCall<'_>, ExecutionGuardDecision)> {
        self.validate_invocation(&invocation)?;
        let decision = self.evaluate_tool_call_guard(
            &invocation,
            policy,
            computed_vars,
            mode,
            host_profile_id,
            effect_class,
        )?;

        self.record_decision(invocation, decision, record)
    }

    fn record_decision(
        &self,
        invocation: ToolInvocation,
        decision: ExecutionGuardDecision,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<(AuthorizedCall<'_>, ExecutionGuardDecision)> {
        record(&decision).map_err(|_| EngineError::GuardUndecidable {
            name: decision.name.clone(),
        })?;
        if decision.error_code.as_deref() == Some("F801") {
            return Err(EngineError::ToolIoProhibited {
                name: decision.name.clone(),
            });
        }
        if decision.error_code.as_deref() == Some("F455") {
            return Err(EngineError::GuardUndecidable {
                name: decision.name.clone(),
            });
        }
        if decision.decision != "allowed" {
            return Err(EngineError::PolicyDenied {
                name: decision.name.clone(),
            });
        }

        Ok((
            AuthorizedCall {
                executor: self,
                invocation,
            },
            decision,
        ))
    }

    /// Legacy callers lack a guard context. Fail closed instead of dispatching.
    pub fn execute(&self, invocation: ToolInvocation) -> EngineResult<ToolResult> {
        Err(EngineError::GuardUndecidable {
            name: invocation.tool_name,
        })
    }

    /// Like execute, return F455 for each legacy invocation without a guard.
    pub fn execute_batch(&self, invocations: Vec<ToolInvocation>) -> Vec<EngineResult<ToolResult>> {
        invocations
            .into_iter()
            .map(|inv| self.execute(inv))
            .collect()
    }
}

impl AuthorizedCall<'_> {
    fn dispatch(self, _key: Option<&str>) -> EngineResult<ToolResult> {
        let Self {
            executor,
            invocation,
        } = self;
        let handler = executor
            .handlers
            .get(&invocation.tool_name)
            .ok_or_else(|| EngineError::ExecutionError {
                message: format!("No handler for tool '{}'", invocation.tool_name),
            })?;

        // Handler errors may contain secrets or impersonate a pre-dispatch denial.
        let result = match handler {
            Handler::Plain(call) => call(&invocation),
            #[cfg(not(target_family = "wasm"))]
            Handler::Bounded(call) => Ok(call.invoke(&invocation, None)?),
            #[cfg(not(target_family = "wasm"))]
            Handler::Durable(config, call) => {
                let key = _key.ok_or(EngineError::InvalidOperationContext)?;
                call(
                    &invocation,
                    (config.idempotency == Idempotency::OperationKey).then_some(key),
                )
            }
        }
        .map_err(|_| EngineError::HandlerFailed {
            name: invocation.tool_name.clone(),
        })?;
        if let Some(contract) = executor.contract(&invocation.tool_name) {
            contract
                .validate_result(&result)
                .map_err(|violation| EngineError::InvalidResult {
                    name: invocation.tool_name.clone(),
                    violation,
                })?;
        }
        Ok(ToolResult {
            tool_name: invocation.tool_name,
            result,
            invocation_id: invocation.invocation_id,
        })
    }
}

pub(crate) fn contract_error(error: ValidationError) -> EngineError {
    match error {
        ValidationError::InvalidEffectDeclaration { message } => {
            EngineError::InvalidEffectDeclaration { message }
        }
        ValidationError::ConstraintViolation { constraint, value } => {
            EngineError::ConstraintViolation {
                message: format!("{constraint}: {value}"),
            }
        }
        other => EngineError::ConstraintViolation {
            message: other.to_string(),
        },
    }
}

impl Default for ToolExecutor {
    fn default() -> Self {
        Self::new()
    }
}

fn canonicalize_json(value: &serde_json::Value) -> EngineResult<String> {
    Ok(serde_json_canonicalizer::to_string(value)?)
}

fn tool_call_input_hash(
    tool_name: &str,
    args: &HashMap<String, ValueNode>,
    host_profile_id: &str,
    facet_version: &str,
) -> EngineResult<String> {
    let (interface_name, fn_name) = match tool_name.split_once('.') {
        Some((iface, func)) => (iface, func),
        None => (tool_name, ""),
    };

    let input_obj = serde_json::json!({
        "interface": interface_name,
        "fn": fn_name,
        "args": value_node_map_to_json(args)?,
        "host_profile_id": host_profile_id,
        "facet_version": facet_version,
    });
    let canonical = canonicalize_json(&input_obj)?;
    Ok(format!("sha256:{:x}", Sha256::digest(canonical.as_bytes())))
}

// ============================================================================
// HELPER FUNCTIONS
// ============================================================================

/// Convert ValueNode HashMap to JSON Value for tool arguments
pub fn value_node_map_to_json(
    args: &HashMap<String, ValueNode>,
) -> EngineResult<serde_json::Value> {
    let mut json_map = serde_json::Map::new();

    for (key, value) in args {
        let json_value = value_node_to_json(value)?;
        json_map.insert(key.clone(), json_value);
    }

    Ok(serde_json::Value::Object(json_map))
}

/// Convert ValueNode to JSON Value
pub fn value_node_to_json(node: &ValueNode) -> EngineResult<serde_json::Value> {
    use fct_ast::ScalarValue;

    match node {
        ValueNode::Scalar(scalar) => match scalar {
            ScalarValue::Null => Ok(serde_json::Value::Null),
            ScalarValue::Bool(b) => Ok(serde_json::Value::Bool(*b)),
            ScalarValue::Int(i) => Ok(serde_json::Value::Number((*i).into())),
            ScalarValue::Float(f) => serde_json::Number::from_f64(*f)
                .map(serde_json::Value::Number)
                .ok_or_else(|| EngineError::ExecutionError {
                    message: format!("Invalid float value: {}", f),
                }),
        },
        ValueNode::String(s) => Ok(serde_json::Value::String(s.clone())),
        ValueNode::List(items) => {
            let json_items: Result<Vec<_>, _> = items.iter().map(value_node_to_json).collect();
            Ok(serde_json::Value::Array(json_items?))
        }
        ValueNode::Map(map) => {
            let mut json_map = serde_json::Map::new();
            for (k, v) in map {
                json_map.insert(k.clone(), value_node_to_json(v)?);
            }
            Ok(serde_json::Value::Object(json_map))
        }
        _ => Err(EngineError::ExecutionError {
            message: format!("Unsupported ValueNode type for JSON conversion: {:?}", node),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fct_ast::{OrderedMap, ScalarValue};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[test]
    fn test_tool_registration() {
        let mut executor = ToolExecutor::new();

        let tool = ToolDefinition {
            name: "test_tool".to_string(),
            description: "A test tool".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "input": { "type": "string" }
                }
            }),
            output_schema: None,
        };

        executor.register_tool(tool).unwrap();
        assert!(executor.get_tool("test_tool").is_some());
        assert_eq!(executor.list_tools().len(), 1);
    }

    fn read_grant(name: &str) -> OrderedMap<String, ValueNode> {
        OrderedMap::from([(
            "allow".into(),
            ValueNode::List(vec![ValueNode::Map(OrderedMap::from([
                ("op".into(), ValueNode::String("tool_call".into())),
                ("name".into(), ValueNode::String(name.into())),
                ("effect".into(), ValueNode::String("read".into())),
            ]))]),
        )])
    }

    #[test]
    fn handler_failure_is_not_a_guard_error_or_a_successful_null() {
        let name = "Stock.note";
        let mut executor = ToolExecutor::new();
        executor
            .register_tool(ToolDefinition {
                name: name.into(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                output_schema: None,
            })
            .unwrap();
        executor
            .register_handler(name.into(), |_| {
                Err(EngineError::PolicyDenied {
                    name: "SENSITIVE".into(),
                })
            })
            .unwrap();
        let invocation = ToolInvocation {
            tool_name: name.into(),
            arguments: HashMap::new(),
            invocation_id: Some("SENSITIVE".into()),
        };
        let mut decisions = vec![];
        let error = executor
            .execute_recorded(
                invocation,
                Some(&read_grant(name)),
                None,
                "exec",
                "fixture",
                Some("read"),
                |d| {
                    decisions.push(d.decision.clone());
                    Ok(())
                },
            )
            .unwrap_err();
        assert_eq!(decisions, ["allowed"]);
        assert!(matches!(&error, EngineError::HandlerFailed { name: n } if n == name));
        assert!(!error.to_string().contains("SENSITIVE"));
        let conflicting = serde_json::json!({
            "tool_name":name, "result":ValueNode::Scalar(ScalarValue::Null), "error":"SENSITIVE"
        });
        assert!(serde_json::from_value::<ToolResult>(conflicting).is_err());
    }

    #[test]
    fn test_tool_handler_registration() {
        let mut executor = ToolExecutor::new();

        let tool = ToolDefinition {
            name: "echo".to_string(),
            description: "Echo tool".to_string(),
            input_schema: serde_json::json!({}),
            output_schema: None,
        };

        executor.register_tool(tool).unwrap();

        // Register handler
        executor
            .register_handler("echo".to_string(), |inv| {
                Ok(ValueNode::String(format!("Echo: {:?}", inv.tool_name)))
            })
            .unwrap();

        // Execute
        let invocation = ToolInvocation {
            tool_name: "echo".to_string(),
            arguments: HashMap::new(),
            invocation_id: Some("test-1".to_string()),
        };

        let (result, _) = executor
            .execute_with_guard(
                invocation,
                Some(&read_grant("echo")),
                None,
                "exec",
                "test",
                Some("read"),
            )
            .unwrap();
        assert_eq!(result.tool_name, "echo");
        assert!(matches!(result.result, ValueNode::String(_)));
    }

    #[test]
    fn test_value_node_to_json() {
        // Test scalar conversions
        assert_eq!(
            value_node_to_json(&ValueNode::Scalar(ScalarValue::Null)).unwrap(),
            serde_json::Value::Null
        );

        assert_eq!(
            value_node_to_json(&ValueNode::Scalar(ScalarValue::Bool(true))).unwrap(),
            serde_json::Value::Bool(true)
        );

        assert_eq!(
            value_node_to_json(&ValueNode::Scalar(ScalarValue::Int(42))).unwrap(),
            serde_json::Value::Number(42.into())
        );

        // Test string
        assert_eq!(
            value_node_to_json(&ValueNode::String("test".to_string())).unwrap(),
            serde_json::Value::String("test".to_string())
        );

        // Test list
        let list = ValueNode::List(vec![
            ValueNode::Scalar(ScalarValue::Int(1)),
            ValueNode::Scalar(ScalarValue::Int(2)),
        ]);
        assert_eq!(
            value_node_to_json(&list).unwrap(),
            serde_json::json!([1, 2])
        );
    }

    #[test]
    fn test_guarded_invocations_preserve_order() {
        let mut executor = ToolExecutor::new();

        // Register tools
        let tool1 = ToolDefinition {
            name: "add".to_string(),
            description: "Add two numbers".to_string(),
            input_schema: serde_json::json!({}),
            output_schema: None,
        };

        executor.register_tool(tool1).unwrap();
        executor
            .register_handler("add".to_string(), |_| {
                Ok(ValueNode::Scalar(ScalarValue::Int(10)))
            })
            .unwrap();

        // Execute batch
        let invocations = vec![
            ToolInvocation {
                tool_name: "add".to_string(),
                arguments: HashMap::new(),
                invocation_id: Some("1".to_string()),
            },
            ToolInvocation {
                tool_name: "add".to_string(),
                arguments: HashMap::new(),
                invocation_id: Some("2".to_string()),
            },
        ];

        let policy = read_grant("add");
        let results: Vec<_> = invocations
            .into_iter()
            .map(|invocation| {
                executor
                    .execute_with_guard(
                        invocation,
                        Some(&policy),
                        None,
                        "exec",
                        "test",
                        Some("read"),
                    )
                    .unwrap()
                    .0
            })
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].invocation_id.as_deref(), Some("1"));
        assert_eq!(results[1].invocation_id.as_deref(), Some("2"));
        assert!(results
            .iter()
            .all(|r| r.result == ValueNode::Scalar(ScalarValue::Int(10))));
    }

    #[test]
    fn test_tool_call_guard_default_denies_without_policy() {
        let mut executor = ToolExecutor::new();
        executor
            .register_tool(ToolDefinition {
                name: "WeatherAPI.get_current".to_string(),
                description: "weather".to_string(),
                input_schema: serde_json::json!({}),
                output_schema: None,
            })
            .unwrap();
        executor
            .register_handler("WeatherAPI.get_current".to_string(), |_| {
                Ok(ValueNode::String("ok".to_string()))
            })
            .unwrap();

        let invocation = ToolInvocation {
            tool_name: "WeatherAPI.get_current".to_string(),
            arguments: HashMap::new(),
            invocation_id: Some("t1".to_string()),
        };

        let err = executor
            .execute_with_guard(
                invocation,
                None,
                None,
                "exec",
                "local.default.v1",
                Some("read"),
            )
            .unwrap_err();

        assert!(matches!(err, EngineError::PolicyDenied { .. }));
        assert!(err.to_string().contains("F454"));
    }

    #[test]
    fn test_tool_call_guard_allows_with_matching_rule() {
        let mut executor = ToolExecutor::new();
        executor
            .register_tool(ToolDefinition {
                name: "WeatherAPI.get_current".to_string(),
                description: "weather".to_string(),
                input_schema: serde_json::json!({}),
                output_schema: None,
            })
            .unwrap();
        executor
            .register_handler("WeatherAPI.get_current".to_string(), |_| {
                Ok(ValueNode::String("ok".to_string()))
            })
            .unwrap();

        let allow_rule = ValueNode::Map(OrderedMap::from([
            (
                "id".to_string(),
                ValueNode::String("allow-weather".to_string()),
            ),
            ("op".to_string(), ValueNode::String("tool_call".to_string())),
            (
                "name".to_string(),
                ValueNode::String("WeatherAPI.get_current".to_string()),
            ),
            ("effect".to_string(), ValueNode::String("read".to_string())),
        ]));
        let policy = OrderedMap::from([("allow".to_string(), ValueNode::List(vec![allow_rule]))]);

        let invocation = ToolInvocation {
            tool_name: "WeatherAPI.get_current".to_string(),
            arguments: HashMap::new(),
            invocation_id: Some("t2".to_string()),
        };

        let (result, decision) = executor
            .execute_with_guard(
                invocation,
                Some(&policy),
                None,
                "exec",
                "local.default.v1",
                Some("read"),
            )
            .unwrap();

        assert_eq!(result.result, ValueNode::String("ok".into()));
        assert_eq!(decision.decision, "allowed");
        assert_eq!(decision.policy_rule_id.as_deref(), Some("allow-weather"));
        assert!(decision.error_code.is_none());

        let expected_input_obj = serde_json::json!({
            "interface": "WeatherAPI",
            "fn": "get_current",
            "args": serde_json::json!({}),
            "host_profile_id": "local.default.v1",
            "facet_version": FACET_VERSION,
        });
        let expected_hash = format!(
            "sha256:{:x}",
            Sha256::digest(canonicalize_json(&expected_input_obj).unwrap().as_bytes())
        );
        assert_eq!(decision.input_hash, expected_hash);
    }

    #[test]
    fn test_tool_call_guard_effect_is_conjunctive_filter() {
        let mut executor = ToolExecutor::new();
        executor
            .register_tool(ToolDefinition {
                name: "WeatherAPI.get_current".to_string(),
                description: "weather".to_string(),
                input_schema: serde_json::json!({}),
                output_schema: None,
            })
            .unwrap();
        executor
            .register_handler("WeatherAPI.get_current".to_string(), |_| {
                Ok(ValueNode::String("ok".to_string()))
            })
            .unwrap();

        let allow_rule = ValueNode::Map(OrderedMap::from([
            ("op".to_string(), ValueNode::String("tool_call".to_string())),
            (
                "name".to_string(),
                ValueNode::String("WeatherAPI.get_current".to_string()),
            ),
            ("effect".to_string(), ValueNode::String("read".to_string())),
        ]));
        let policy = OrderedMap::from([("allow".to_string(), ValueNode::List(vec![allow_rule]))]);

        let invocation = ToolInvocation {
            tool_name: "WeatherAPI.get_current".to_string(),
            arguments: HashMap::new(),
            invocation_id: None,
        };

        let err = executor
            .execute_with_guard(
                invocation,
                Some(&policy),
                None,
                "exec",
                "local.default.v1",
                None,
            )
            .unwrap_err();
        assert!(matches!(err, EngineError::PolicyDenied { .. }));
    }

    #[test]
    fn test_tool_call_guard_short_circuit_any_avoids_undecidable_tail() {
        let mut executor = ToolExecutor::new();
        executor
            .register_tool(ToolDefinition {
                name: "WeatherAPI.get_current".to_string(),
                description: "weather".to_string(),
                input_schema: serde_json::json!({}),
                output_schema: None,
            })
            .unwrap();
        executor
            .register_handler("WeatherAPI.get_current".to_string(), |_| {
                Ok(ValueNode::String("ok".to_string()))
            })
            .unwrap();

        let allow_rule = ValueNode::Map(OrderedMap::from([
            ("id".to_string(), ValueNode::String("allow-any".to_string())),
            ("op".to_string(), ValueNode::String("tool_call".to_string())),
            (
                "name".to_string(),
                ValueNode::String("WeatherAPI.get_current".to_string()),
            ),
            (
                "when".to_string(),
                ValueNode::Map(OrderedMap::from([(
                    "any".to_string(),
                    ValueNode::List(vec![
                        ValueNode::Scalar(ScalarValue::Bool(true)),
                        ValueNode::Variable("missing.flag".to_string()),
                    ]),
                )])),
            ),
        ]));
        let policy = OrderedMap::from([("allow".to_string(), ValueNode::List(vec![allow_rule]))]);

        let invocation = ToolInvocation {
            tool_name: "WeatherAPI.get_current".to_string(),
            arguments: HashMap::new(),
            invocation_id: None,
        };

        let (_result, decision) = executor
            .execute_with_guard(
                invocation,
                Some(&policy),
                Some(&HashMap::new()),
                "exec",
                "local.default.v1",
                Some("read"),
            )
            .unwrap();
        assert_eq!(decision.decision, "allowed");
        assert_eq!(decision.policy_rule_id.as_deref(), Some("allow-any"));
    }

    #[test]
    fn test_tool_call_guard_undecidable_returns_f455() {
        let mut executor = ToolExecutor::new();
        executor
            .register_tool(ToolDefinition {
                name: "WeatherAPI.get_current".to_string(),
                description: "weather".to_string(),
                input_schema: serde_json::json!({}),
                output_schema: None,
            })
            .unwrap();
        executor
            .register_handler("WeatherAPI.get_current".to_string(), |_| {
                Ok(ValueNode::String("ok".to_string()))
            })
            .unwrap();

        let allow_rule = ValueNode::Map(OrderedMap::from([
            ("op".to_string(), ValueNode::String("tool_call".to_string())),
            (
                "name".to_string(),
                ValueNode::String("WeatherAPI.get_current".to_string()),
            ),
            (
                "when".to_string(),
                ValueNode::Variable("missing.flag".to_string()),
            ),
        ]));
        let policy = OrderedMap::from([("allow".to_string(), ValueNode::List(vec![allow_rule]))]);

        let invocation = ToolInvocation {
            tool_name: "WeatherAPI.get_current".to_string(),
            arguments: HashMap::new(),
            invocation_id: None,
        };

        let err = executor
            .execute_with_guard(
                invocation,
                Some(&policy),
                Some(&HashMap::new()),
                "exec",
                "local.default.v1",
                Some("read"),
            )
            .unwrap_err();
        assert!(matches!(err, EngineError::GuardUndecidable { .. }));
        assert!(err.to_string().contains("F455"));
    }

    #[test]
    fn test_tool_call_guard_denied_does_not_invoke_handler() {
        let mut executor = ToolExecutor::new();
        executor
            .register_tool(ToolDefinition {
                name: "WeatherAPI.get_current".to_string(),
                description: "weather".to_string(),
                input_schema: serde_json::json!({}),
                output_schema: None,
            })
            .unwrap();

        let handler_calls = Arc::new(AtomicUsize::new(0));
        let handler_calls_clone = Arc::clone(&handler_calls);
        executor
            .register_handler("WeatherAPI.get_current".to_string(), move |_| {
                handler_calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(ValueNode::String("ok".to_string()))
            })
            .unwrap();

        let invocation = ToolInvocation {
            tool_name: "WeatherAPI.get_current".to_string(),
            arguments: HashMap::new(),
            invocation_id: Some("deny-before-call".to_string()),
        };

        let err = executor
            .execute_with_guard(
                invocation,
                None,
                None,
                "exec",
                "local.default.v1",
                Some("read"),
            )
            .unwrap_err();

        assert!(matches!(err, EngineError::PolicyDenied { .. }));
        assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn test_tool_call_guard_undecidable_does_not_invoke_handler() {
        let mut executor = ToolExecutor::new();
        executor
            .register_tool(ToolDefinition {
                name: "WeatherAPI.get_current".to_string(),
                description: "weather".to_string(),
                input_schema: serde_json::json!({}),
                output_schema: None,
            })
            .unwrap();

        let handler_calls = Arc::new(AtomicUsize::new(0));
        let handler_calls_clone = Arc::clone(&handler_calls);
        executor
            .register_handler("WeatherAPI.get_current".to_string(), move |_| {
                handler_calls_clone.fetch_add(1, Ordering::SeqCst);
                Ok(ValueNode::String("ok".to_string()))
            })
            .unwrap();

        let allow_rule = ValueNode::Map(OrderedMap::from([
            ("op".to_string(), ValueNode::String("tool_call".to_string())),
            (
                "name".to_string(),
                ValueNode::String("WeatherAPI.get_current".to_string()),
            ),
            (
                "when".to_string(),
                ValueNode::Variable("missing.flag".to_string()),
            ),
        ]));
        let policy = OrderedMap::from([("allow".to_string(), ValueNode::List(vec![allow_rule]))]);

        let invocation = ToolInvocation {
            tool_name: "WeatherAPI.get_current".to_string(),
            arguments: HashMap::new(),
            invocation_id: Some("undecidable-before-call".to_string()),
        };

        let err = executor
            .execute_with_guard(
                invocation,
                Some(&policy),
                Some(&HashMap::new()),
                "exec",
                "local.default.v1",
                Some("read"),
            )
            .unwrap_err();

        assert!(matches!(err, EngineError::GuardUndecidable { .. }));
        assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
    }
}
