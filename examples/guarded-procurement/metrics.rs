//! Local, fixed-cardinality measurements. Not part of the execution artifact.
use fct_engine::{Attempt, ExecutionGuardDecision};
use serde::Serialize;
use std::time::Duration;

#[derive(Default, Serialize)]
pub(super) struct Metrics {
    pub attempted: usize,
    pub validated: usize,
    pub allowed: usize,
    pub denied: usize,
    pub undecidable: usize,
    pub dispatch_count: usize,
    pub unknown: usize,
    pub reconciled: usize,
    pub succeeded: usize,
    pub compile_us: Histogram,
    pub guard_us: Histogram,
}

impl Metrics {
    pub fn decision(&mut self, event: &ExecutionGuardDecision, elapsed: Duration) {
        self.guard_us.observe(elapsed);
        match (event.decision.as_str(), event.error_code.as_deref()) {
            ("allowed", None) => self.allowed += 1,
            ("denied", Some("F454")) => self.denied += 1,
            ("denied", Some("F455")) => self.undecidable += 1,
            _ => panic!("unexpected decision in exec fixture"),
        }
    }

    // Fold the final history once per attempt, not once per reopen.
    pub fn outcome(&mut self, attempt: &Attempt) {
        for state in &attempt.states {
            match state.as_str() {
                "unknown" => self.unknown += 1,
                "reconciled" => self.reconciled += 1,
                _ => {}
            }
        }
        if attempt.states.last().is_some_and(|s| s == "succeeded")
            || attempt.outcome.as_deref() == Some("succeeded")
        {
            self.succeeded += 1;
        }
    }
}

#[derive(Default, Serialize)]
pub(super) struct Histogram {
    le_100: usize,
    le_1000: usize,
    le_10000: usize,
    count: usize,
}

impl Histogram {
    pub fn observe(&mut self, elapsed: Duration) {
        self.count += 1;
        self.le_100 += usize::from(elapsed <= Duration::from_micros(100));
        self.le_1000 += usize::from(elapsed <= Duration::from_micros(1_000));
        self.le_10000 += usize::from(elapsed <= Duration::from_micros(10_000));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histograms_are_cumulative_at_exact_boundaries() {
        let mut h = Histogram::default();
        for us in [100, 101, 1_000, 1_001, 10_000, 10_001] {
            h.observe(Duration::from_micros(us));
        }
        assert_eq!((h.le_100, h.le_1000, h.le_10000, h.count), (1, 3, 5, 6));
    }

    #[test]
    fn reconciliation_counts_the_unknown_transition_without_another_dispatch() {
        use super::super::*;
        use fct_engine::{ConfirmedOutcome, ToolExecutor};
        let host = decode_json(include_bytes!("host.json")).unwrap();
        let (output, ctx) = compile(SOURCE, "fixture", "local").unwrap();
        let context = OperationContext {
            scope_hash: &hash("scope"),
            intent_hash: &hash("intent"),
            actor_hash: &hash("actor"),
            document_hash: &output.payload.metadata.document_hash,
            host_profile_id: "local",
            mode: ExecutionMode::Exec,
            policy: ctx.effective_policy.as_ref(),
            computed_vars: Some(&ctx.variables),
        };
        for status in [Succeeded, ConfirmedOutcome::FailedConfirmed] {
            let mut db = OperationLedger::in_memory(context.scope_hash, BUDGET).unwrap();
            let mut exec = ToolExecutor::for_edition(fct_ast::Edition::Alpha9);
            exec.register_contract(output.tool_contracts[0].clone(), String::new())
                .unwrap();
            let entries = Arc::new(AtomicUsize::new(0));
            let counter = entries.clone();
            exec.register_handler("Payments.submit".into(), move |_| {
                counter.fetch_add(1, SeqCst);
                Ok(ValueNode::String("mock".into()))
            })
            .unwrap();
            let call = invocation(&host["args"], "id");
            let proposal = exec.propose_operation(&call, &context).unwrap();
            let ticket = exec
                .reserve_operation(call, &context, &mut db, 50000, |_| Ok(()))
                .unwrap();
            assert!(matches!(
                ticket.dispatch(|_, _| None),
                Err(EngineError::LedgerOutcomeUnknown)
            ));
            db.reconcile(&proposal, 50000, status, &hash("fixture receipt"))
                .unwrap();
            let attempts = db.attempts(proposal.operation_id()).unwrap();
            assert_eq!(attempts.len(), 1);
            let mut metrics = Metrics::default();
            metrics.outcome(&attempts[0]);
            assert_eq!((metrics.unknown, metrics.reconciled), (1, 1));
            assert_eq!(metrics.succeeded, usize::from(status == Succeeded));
            assert_eq!(entries.load(SeqCst), 1);
        }
    }
}
