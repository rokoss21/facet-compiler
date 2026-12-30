//! Native, opt-in §13.10. Keep provider data and tool results out of the store.
use crate::{
    evidence::digest, execution_provenance, operation::check_digest, operation_id,
    r_dag::compute_policy_hash, EngineError, EngineResult, ExecutionGuardDecision,
    OperationContext, OperationProposal,
};
use fct_validator::ToolContract;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

/// The host authenticates the snapshot and binds these inputs to the validated turn.
/// Only the identifiers and commitments are persisted.
pub struct AttemptRecording<'a> {
    pub run_id: &'a str,
    pub turn: u64,
    pub provider_id: &'a str,
    pub provider_version: &'a str,
    pub canonical_request: &'a Value,
    pub provider_request: &'a Value,
    pub provider_response: &'a Value,
    pub verified_snapshot: &'a Value,
}

pub(crate) struct Capture {
    metadata: Value,
    guard: Value,
}

impl AttemptRecording<'_> {
    pub(crate) fn prepare(
        &self,
        context: &OperationContext<'_>,
        contract: &ToolContract,
        call_id: Option<&str>,
    ) -> EngineResult<Capture> {
        let call_id = call_id.ok_or(EngineError::InvalidOperationContext)?;
        if !(1..=9_007_199_254_740_991).contains(&self.turn)
            || [
                self.run_id,
                self.provider_id,
                self.provider_version,
                call_id,
                context.host_profile_id,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            return Err(EngineError::InvalidOperationContext);
        }
        check_digest(context.actor_hash)?;
        let id = operation_id(
            context.scope_hash,
            context.document_hash,
            context.intent_hash,
        )?;
        let metadata = json!({
            "facet_version":contract.facet_version(), "policy_version":contract.policy_version(),
            "profile":"hypervisor","mode":"exec","host_profile_id":context.host_profile_id,
            "run_id":self.run_id,"turn":self.turn,"call_id":call_id,
            "provider_id":self.provider_id,"provider_version":self.provider_version,
            "document_hash":context.document_hash,"policy_hash":compute_policy_hash(contract.policy_version(), context.policy)?,
            "scope_hash":context.scope_hash,"intent_hash":context.intent_hash,"operation_id":id,
            "canonical_request_hash":digest(self.canonical_request)?,
            "provider_request_hash":digest(self.provider_request)?,
            "provider_response_hash":digest(self.provider_response)?,
            "snapshot_hash":digest(self.verified_snapshot)?,
            "schema_hash":contract.schema_hash()?,"proposal_hash":null,
        });
        Ok(Capture {
            metadata,
            guard: Value::Null,
        })
    }
}

impl Capture {
    pub(crate) fn bind(
        &mut self,
        proposal: &OperationProposal,
        decision: &ExecutionGuardDecision,
    ) -> EngineResult<()> {
        self.metadata["proposal_hash"] = proposal.proposal_hash().into();
        self.guard = serde_json::to_value(decision)?;
        self.guard["seq"] = 1.into();
        Ok(())
    }

    pub(crate) fn persist(&self, db: &Connection, id: Option<i64>) -> EngineResult<()> {
        let m = &self.metadata;
        if self.guard.is_null() != id.is_none() {
            return Err(EngineError::LedgerStateMismatch);
        }
        db.execute(
            "INSERT INTO captures(run,turn,call,attempt,metadata,guard) VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                m["run_id"].as_str(),
                m["turn"].as_i64(),
                m["call_id"].as_str(),
                id,
                serde_json::to_string(m)?,
                serde_json::to_string(&self.guard)?
            ],
        )?;
        Ok(())
    }
}

/// Read one consistent prefix, including after process loss. Never recover here.
pub(crate) fn export(db: &Connection, run: &str, turn: u64, call: &str) -> EngineResult<Value> {
    let mut stmt=db.prepare(
        "SELECT c.metadata,c.guard,c.attempt,e.state,a.denial,a.result_hash,a.outcome,a.receipt_hash,a.state,
                a.operation_id,a.proposal_hash
         FROM captures c LEFT JOIN attempts a ON a.id=c.attempt
         LEFT JOIN events e ON e.attempt_id=a.id
         WHERE c.run=?1 AND c.turn=?2 AND c.call=?3 ORDER BY e.seq")?;
    let turn = i64::try_from(turn).map_err(|_| EngineError::InvalidOperationContext)?;
    let mut rows = stmt.query(params![run, turn, call])?;
    let first = rows.next()?.ok_or(EngineError::LedgerStateMismatch)?;
    let metadata: Value = serde_json::from_str(&first.get::<_, String>(0)?)?;
    let guard: Value = serde_json::from_str(&first.get::<_, String>(1)?)?;
    let mut events = vec![];
    if first.get::<_, Option<i64>>(2)?.is_none() {
        events.push(json!({"seq":1,"state":"rejected","validation":"invalid"}));
    } else {
        let current = first.get::<_, String>(8)?;
        if metadata["operation_id"] != first.get::<_, String>(9)?
            || metadata["proposal_hash"] != first.get::<_, String>(10)?
        {
            return Err(EngineError::LedgerStateMismatch);
        }
        let mut row = Some(first);
        while let Some(r) = row {
            let state = r.get::<_, String>(3)?;
            let mut event = json!({"seq":events.len()+1,"state":state});
            match state.as_str() {
                "proposed" => event["validation"] = "valid".into(),
                "denied" => event["code"] = r.get::<_, String>(4)?.into(),
                "succeeded" => event["result_hash"] = r.get::<_, String>(5)?.into(),
                "unknown" | "failed_confirmed" => {
                    event["error_hash"] = digest(&json!({"state":state}))?.into()
                }
                "reconciled" => {
                    event["outcome"] = r.get::<_, String>(6)?.into();
                    event["receipt_hash"] = r.get::<_, String>(7)?.into();
                }
                "reserved" | "authorized" | "dispatching" | "cancelled" => (),
                _ => return Err(EngineError::LedgerStateMismatch),
            }
            events.push(event);
            row = rows.next()?;
        }
        if events.last().is_none_or(|e| e["state"] != current) {
            return Err(EngineError::LedgerStateMismatch);
        }
    }
    let version = "facet.evidence/3";
    let seed = json!({"domain":version,"metadata":metadata,"guard":guard});
    Ok(json!({"version":version,"metadata":metadata,"guard":guard,
        "provenance":execution_provenance(&seed,events)?}))
}
