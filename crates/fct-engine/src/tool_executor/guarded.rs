//! Native §13.13. Only the trusted host creates bindings and owns revocation.
mod approval;
mod predicate;

pub use approval::{ApprovalDecision, ApprovalPolicy, HumanApproval};

use super::{bounds, ActionLimits, ReservedOperation, ToolExecutor, ToolInvocation};
use crate::{
    evidence::digest, r_dag::compute_policy_hash, value_node_map_to_json, EngineError,
    EngineResult, ExecutionGuardDecision, ExecutionMode, OperationContext, OperationLedger,
    OperationProposal,
};
use fct_ast::{Edition, ValueNode};
use fct_validator::ToolContract;
use predicate::{Guard, PROFILE};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// Private host state. Not deserializable and never obtained from a turn.
/// Revoke before changing any authoritative fact, including registry, scope,
/// time validity or base policy inputs. A replacement requires a fresh binding.
///
/// ```compile_fail,E0616
/// fn substitute(binding: &mut fct_engine::GuardBinding) {
///     binding.snapshot = serde_json::Value::Null;
/// }
/// ```
pub struct GuardBinding {
    registration: Arc<()>,
    vars: Option<HashMap<String, ValueNode>>,
    proposal: String,
    policy_version: &'static str,
    binding: String,
    snapshot: Value,
    approval: Option<HumanApproval>,
    live: Mutex<bool>,
}

impl GuardBinding {
    pub fn binding_hash(&self) -> &str {
        &self.binding
    }

    pub fn revoke(&self) {
        *self.live.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }
}

/// Trusted host inputs for one step, obtained only after its predecessors finish.
/// Keep a clone of the binding to revoke authority during a live turn.
pub struct GuardedAttempt<'a> {
    pub context: OperationContext<'a>,
    pub binding: Option<Arc<GuardBinding>>,
    pub recording: Option<crate::AttemptRecording<'a>>,
}

/// Validate the entire provider turn, then dispatch in order. Stop at the first
/// failure. Earlier commits remain in the ledger; there is no batch rollback.
/// The host selects exposed registrations and checks cross-turn correlation.
pub fn execute_guarded_turn<'a>(
    calls: Vec<(&GuardedTool, ToolInvocation)>,
    ledger: &mut OperationLedger,
    mut prepare: impl FnMut(usize, &OperationLedger) -> EngineResult<GuardedAttempt<'a>>,
    mut record: impl FnMut(usize, &ExecutionGuardDecision) -> EngineResult<()>,
    mut confirm: impl FnMut(
        usize,
        &OperationProposal,
        &crate::ToolResult,
    ) -> Option<crate::ConfirmedOutcome>,
) -> EngineResult<Vec<crate::ToolResult>> {
    let mut bytes = usize::MAX;
    for (tool, _) in &calls {
        tool.limits.check_count(calls.len())?;
        tool.check_ready()?;
        bytes = bytes.min(tool.limits.max_payload_bytes);
    }
    bounds::check_calls(calls.iter().map(|(_, call)| call), bytes)?;
    let mut seen = std::collections::HashSet::new();
    for (tool, call) in &calls {
        if call.tool_name != tool.name
            || !call
                .invocation_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty() && seen.insert(id))
        {
            return Err(EngineError::InvalidOperationContext);
        }
        tool.executor.validate_invocation(call)?;
    }
    let mut results = Vec::with_capacity(calls.len());
    for (index, (tool, call)) in calls.into_iter().enumerate() {
        tool.check_ready()?;
        let attempt = prepare(index, ledger)?;
        let reserved = tool.reserve_inner(
            call,
            &attempt.context,
            attempt.binding.as_deref(),
            ledger,
            attempt.recording.as_ref(),
            |decision| record(index, decision),
        )?;
        results.push(reserved.dispatch(|proposal, result| confirm(index, proposal, result))?);
    }
    Ok(results)
}

/// A single isolated handler. No public access to its plain dispatch routes.
/// Payment contracts require one pinned currency; other mutations cost zero.
///
/// ```compile_fail,E0616
/// fn bypass(tool: &fct_engine::GuardedTool) -> &fct_engine::ToolExecutor {
///     &tool.executor
/// }
/// ```
pub struct GuardedTool {
    registration: Arc<()>,
    executor: ToolExecutor,
    limits: ActionLimits,
    name: String,
    types: Value,
    predicate: Value,
    currency: Option<String>,
    approval: Option<Arc<ApprovalPolicy>>,
}

impl GuardedTool {
    /// Inputs are bounded, duplicate-free host data, not a provider projection.
    pub fn new(
        contract: ToolContract,
        types: Value,
        predicate: Value,
        currency: Option<String>,
        handler: impl Fn(&ToolInvocation) -> EngineResult<ValueNode> + Send + Sync + 'static,
    ) -> EngineResult<Self> {
        Self::new_with_limits(
            contract,
            types,
            predicate,
            currency,
            ActionLimits::default(),
            handler,
        )
    }

    pub fn new_with_limits(
        contract: ToolContract,
        types: Value,
        predicate: Value,
        currency: Option<String>,
        limits: ActionLimits,
        handler: impl Fn(&ToolInvocation) -> EngineResult<ValueNode> + Send + Sync + 'static,
    ) -> EngineResult<Self> {
        let schema = contract.input_schema();
        let payment = contract.effect() == "payment";
        let edition = Edition::from_version(contract.facet_version())
            .ok_or(EngineError::InvalidOperationContext)?;
        if !matches!(
            edition,
            Edition::Alpha9 | Edition::Alpha10 | Edition::Alpha11 | Edition::Preview
        ) || Guard::compile(&predicate, schema, &types).is_none()
            || payment != currency.is_some()
            || payment
                && (currency.as_ref().is_some_and(|s| s.trim().is_empty())
                    || schema["properties"]["amount_minor"]["type"] != "integer"
                    || schema["properties"]["currency"]["type"] != "string")
        {
            return Err(EngineError::InvalidOperationContext);
        }
        let name = contract.name().to_owned();
        let mut executor = ToolExecutor::for_edition(edition);
        executor.register_contract(contract, String::new())?;
        executor.register_bounded_handler(name.clone(), limits.clone(), handler)?;
        Ok(Self {
            registration: Arc::new(()),
            limits,
            executor,
            name,
            types,
            predicate,
            currency,
            approval: None,
        })
    }

    fn check_ready(&self) -> EngineResult<()> {
        self.limits.check_start()?;
        if matches!(self.executor.handlers.get(&self.name), Some(super::Handler::Bounded(handler)) if handler.is_busy())
        {
            return Err(crate::ActionLimit::HandlerBusy.into());
        }
        Ok(())
    }

    fn undecidable(&self) -> EngineError {
        EngineError::GuardUndecidable {
            name: self.name.clone(),
        }
    }

    /// Pin a separately verified intent, not an authorization or an ALLOW.
    /// The host authenticates and scopes the snapshot and maintains its validity.
    pub fn bind(
        &self,
        intended: &ToolInvocation,
        context: &OperationContext<'_>,
        snapshot: Value,
    ) -> EngineResult<GuardBinding> {
        if context.mode != ExecutionMode::Exec || !predicate::valid_snapshot(&snapshot) {
            return Err(self.undecidable());
        }
        let proposal = self.executor.propose_operation(intended, context)?;
        let binding = self.fingerprint(intended, context, &proposal, &snapshot)?;
        Ok(GuardBinding {
            registration: self.registration.clone(),
            vars: context.computed_vars.cloned(),
            proposal: proposal.proposal_hash().into(),
            policy_version: self.executor.edition.policy_version(),
            binding,
            snapshot,
            approval: None,
            live: Mutex::new(true),
        })
    }

    fn fingerprint(
        &self,
        call: &ToolInvocation,
        context: &OperationContext<'_>,
        proposal: &OperationProposal,
        snapshot: &Value,
    ) -> EngineResult<String> {
        let contract = self.executor.operation_contract(call)?;
        let schema_hash = contract.schema_hash()?;
        let policy_hash = compute_policy_hash(contract.policy_version(), context.policy)?;
        let guard_policy_hash = digest(&json!({
            "guard_profile": PROFILE,"schema_hash":schema_hash,"policy_hash":policy_hash,
            "state_types": self.types, "predicate": self.predicate
        }))?;
        digest(&json!({
            "guard_profile":PROFILE,"op":"tool_call","profile":"hypervisor","mode":"exec",
            "facet_version":contract.facet_version(),"host_profile_id":context.host_profile_id,
            "registry_id":snapshot["registry_id"],"operation_id":proposal.operation_id(),
            "name":contract.name(),"effect_class":contract.effect(),"schema_hash":schema_hash,
            "document_hash":context.document_hash,"policy_version":contract.policy_version(),
            "policy_hash":policy_hash,"guard_policy_hash":guard_policy_hash,
            "args_hash":digest(&value_node_map_to_json(&call.arguments)?)?,
            "state_hash":digest(&snapshot["state"])?,"snapshot_hash":digest(snapshot)?
        }))
    }

    fn matches(
        &self,
        call: &ToolInvocation,
        context: &OperationContext<'_>,
        proposal: &OperationProposal,
        pin: &GuardBinding,
    ) -> bool {
        Arc::ptr_eq(&self.registration, &pin.registration)
            && context.computed_vars == pin.vars.as_ref()
            && proposal.proposal_hash() == pin.proposal
            && self
                .fingerprint(call, context, proposal, &pin.snapshot)
                .is_ok_and(|hash| hash == pin.binding)
    }

    fn check(
        &self,
        call: &ToolInvocation,
        context: &OperationContext<'_>,
        proposal: &OperationProposal,
        pin: Option<&GuardBinding>,
    ) -> Option<bool> {
        let pin = pin?;
        if !*pin.live.lock().ok()? || !self.matches(call, context, proposal, pin) {
            return None;
        }
        let args = value_node_map_to_json(&call.arguments).ok()?;
        if let Some(currency) = &self.currency {
            if args["currency"].as_str()? != currency || args["amount_minor"].as_i64()? <= 0 {
                return Some(false);
            }
        }
        let contract = self.executor.contract(&self.name)?;
        if !Guard::compile(&self.predicate, contract.input_schema(), &self.types)?
            .evaluate(&args, &pin.snapshot)?
        {
            return Some(false);
        }
        match &self.approval {
            Some(authority) => authority.verify(pin),
            None => Some(true),
        }
    }

    /// After complete-turn validation. Records the combined decision once.
    /// The charge is derived from the same validated arguments the handler sees.
    pub fn reserve<'a>(
        &'a self,
        call: ToolInvocation,
        context: &'a OperationContext<'a>,
        pin: Option<&'a GuardBinding>,
        ledger: &'a mut OperationLedger,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<GuardedReservation<'a>> {
        self.reserve_inner(call, context, pin, ledger, None, record)
    }

    fn reserve_inner<'a>(
        &'a self,
        call: ToolInvocation,
        context: &'a OperationContext<'a>,
        pin: Option<&'a GuardBinding>,
        ledger: &'a mut OperationLedger,
        recording: Option<&crate::AttemptRecording<'_>>,
        record: impl FnOnce(&ExecutionGuardDecision) -> EngineResult<()>,
    ) -> EngineResult<GuardedReservation<'a>> {
        self.limits.check_count(1)?;
        self.check_ready()?;
        bounds::check_calls(std::iter::once(&call), self.limits.max_payload_bytes)?;
        if call.tool_name != self.name {
            return Err(self.undecidable());
        }
        let proposal = self.executor.propose_operation(&call, context)?;
        let contract = self.executor.operation_contract(&call)?;
        let mode = if context.mode == ExecutionMode::Exec {
            "exec"
        } else {
            "pure"
        };
        let mut decision = self.executor.evaluate_tool_call_guard(
            &call,
            context.policy,
            context.computed_vars,
            mode,
            context.host_profile_id,
            Some(contract.effect()),
        )?;
        if decision.decision == "allowed" {
            let verdict = self.check(&call, context, &proposal, pin);
            if verdict != Some(true) {
                decision.decision = "denied".into();
                decision.policy_rule_id = None;
                decision.error_code = Some(
                    if verdict == Some(false) {
                        "F454"
                    } else {
                        "F455"
                    }
                    .into(),
                );
            }
        }
        // A snapshot supplied only for logging must never stand in for the
        // one used in the decision. Do not export a misleading receipt.
        let mut capture = match recording {
            Some(r) if context.mode == ExecutionMode::Exec => {
                if !pin.is_some_and(|pin| &pin.snapshot == r.verified_snapshot) {
                    if decision.decision == "allowed" {
                        decision.decision = "denied".into();
                        decision.policy_rule_id = None;
                        decision.error_code = Some("F455".into());
                    }
                    None
                } else {
                    Some(r.prepare(context, contract, call.invocation_id.as_deref())?)
                }
            }
            _ => None,
        };
        let mut recorded = false;
        let result = self.executor.record_decision(call, decision, |decision| {
            record(decision)?;
            if let Some(c) = &mut capture {
                c.bind(&proposal, decision)?;
            }
            recorded = true;
            Ok(())
        });
        if context.mode == ExecutionMode::Pure {
            result?;
            return Err(self.undecidable());
        }
        ledger.check_scope(context.scope_hash, 0)?;
        let permit = match result {
            Ok((permit, _)) => permit,
            Err(error) => {
                let code = if matches!(error, EngineError::PolicyDenied { .. }) {
                    "F454"
                } else {
                    "F455"
                };
                ledger.denied(&proposal, 0, code, capture.as_ref().filter(|_| recorded))?;
                return Err(error);
            }
        };
        let pin = pin.ok_or_else(|| self.undecidable())?;
        let charge = if self.currency.is_some() {
            match permit.invocation.arguments.get("amount_minor") {
                Some(ValueNode::Scalar(fct_ast::ScalarValue::Int(n))) if *n > 0 => *n,
                _ => return Err(self.undecidable()),
            }
        } else {
            0
        };
        let nonce = match &self.approval {
            Some(_) => Some(
                &pin.approval
                    .as_ref()
                    .ok_or_else(|| self.undecidable())?
                    .nonce,
            ),
            None => None,
        };
        let id = ledger.reserve(&proposal, charge, None, None, capture.as_ref(), nonce)?;
        let inner = ReservedOperation {
            permit,
            ledger,
            id,
            proposal,
            recording: capture.is_some(),
        };
        Ok(GuardedReservation {
            tool: self,
            context,
            pin,
            inner,
        })
    }
}

/// Single-use, tied to one registration and one revocable host binding.
///
/// ```compile_fail,E0616
/// fn detach<'a>(ticket: fct_engine::GuardedReservation<'a>) -> fct_engine::ReservedOperation<'a> {
///     ticket.inner
/// }
/// ```
///
/// ```compile_fail,E0382
/// fn reuse(ticket: fct_engine::GuardedReservation<'_>) {
///     let _ = ticket.cancel();
///     let _ = ticket.dispatch(|_, _| None);
/// }
/// ```
#[must_use = "dispatch or cancel this reservation"]
pub struct GuardedReservation<'a> {
    tool: &'a GuardedTool,
    context: &'a OperationContext<'a>,
    pin: &'a GuardBinding,
    inner: ReservedOperation<'a>,
}

impl GuardedReservation<'_> {
    pub fn proposal(&self) -> &OperationProposal {
        self.inner.proposal()
    }
    pub fn cancel(self) -> EngineResult<()> {
        self.inner.cancel()
    }

    pub fn dispatch(
        self,
        confirm: impl FnOnce(&OperationProposal, &crate::ToolResult) -> Option<crate::ConfirmedOutcome>,
    ) -> EngineResult<crate::ToolResult> {
        // Revocation and the committed dispatch transition share a linearization point.
        {
            let live = self.pin.live.lock();
            if let Err(error) = self.tool.check_ready() {
                self.inner.cancel()?;
                return Err(error);
            }
            if !live.as_ref().is_ok_and(|v| **v)
                || !self.tool.matches(
                    &self.inner.permit.invocation,
                    self.context,
                    &self.inner.proposal,
                    self.pin,
                )
            {
                self.inner.cancel()?;
                return Err(self.tool.undecidable());
            }
            if let Some(authority) = &self.tool.approval {
                let trusted = authority.trusted.lock();
                if !self.inner.ledger.enter_approved(self.inner.id, || {
                    trusted.as_ref().is_ok_and(|v| **v) && authority.current(self.pin)
                })? {
                    return Err(self.tool.undecidable());
                }
            } else {
                self.inner
                    .ledger
                    .transition(self.inner.id, "reserved", "dispatching")?;
            }
        }
        self.inner.dispatch_after_entry(confirm)
    }
}
