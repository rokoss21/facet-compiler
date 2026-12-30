//! Native §§13.8-13.9 ledger. One trusted scope and fixed budget per store.
//! All writers use short transactions; no transaction spans a handler call.
use crate::attempt_evidence::Capture;
use crate::operation::check_digest;
use crate::{EngineError, EngineResult, OperationProposal};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::path::Path;

/// A host confirmation, not a value inferred from the provider response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmedOutcome {
    Succeeded,
    FailedConfirmed,
}

impl ConfirmedOutcome {
    pub(crate) fn state(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::FailedConfirmed => "failed_confirmed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Idempotency {
    Unsupported,
    OperationKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RetryPolicy {
    #[default]
    Never,
    /// Total permitted dispatches, including the first.
    AfterConfirmedFailure { max_calls: u32 },
}

/// Trusted registration, never deserialized from provider input.
pub struct Downstream {
    pub service: String,
    pub idempotency: Idempotency,
    pub retry: RetryPolicy,
}

impl Downstream {
    pub(crate) fn limit(&self) -> u32 {
        match self.retry {
            RetryPolicy::Never => 1,
            RetryPolicy::AfterConfirmedFailure { max_calls } => max_calls,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RecoveryPlan<'a> {
    QueryByKey(&'a str),
    ManualStop,
}

/// The ordered history is retained even after cancellation or reconciliation.
#[derive(Debug, PartialEq, Eq)]
pub struct Attempt {
    pub id: i64,
    pub proposal_hash: String,
    pub charge: i64,
    pub states: Vec<String>,
    pub denial: Option<String>,
    pub outcome: Option<String>,
    pub receipt_hash: Option<String>,
}

pub struct OperationLedger {
    db: Connection,
    scope: String,
}

// Database diagnostics may contain local paths or sensitive parameters.
impl From<rusqlite::Error> for EngineError {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
        match error.sqlite_error_code() {
            Some(DatabaseBusy | DatabaseLocked) => Self::LedgerBusy,
            _ => Self::LedgerUnavailable,
        }
    }
}

fn configure(db: &Connection) -> EngineResult<()> {
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;")?;
    Ok(())
}

impl OperationLedger {
    /// Creates a new private store. Never overwrites a previously used path.
    pub fn create(path: &Path, scope: &str, budget: i64) -> EngineResult<Self> {
        Self::check_config(scope, budget)?;
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        if path.as_os_str().is_empty() || path == Path::new(":memory:") {
            return Err(EngineError::LedgerUnavailable);
        }
        let path = std::path::absolute(path).map_err(|_| EngineError::LedgerUnavailable)?;
        options
            .open(&path)
            .map_err(|_| EngineError::LedgerUnavailable)?;
        Self::initialize(
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?,
            scope,
            budget,
        )
    }

    /// Fixture backend with identical transaction semantics, not durable.
    pub fn in_memory(scope: &str, budget: i64) -> EngineResult<Self> {
        Self::initialize(Connection::open_in_memory()?, scope, budget)
    }

    fn check_config(scope: &str, budget: i64) -> EngineResult<()> {
        check_digest(scope)?;
        if budget < 0 {
            return Err(EngineError::InvalidOperationContext);
        }
        Ok(())
    }

    fn initialize(mut db: Connection, scope: &str, budget: i64) -> EngineResult<Self> {
        Self::check_config(scope, budget)?;
        configure(&db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(include_str!("ledger.sql"))?;
        tx.execute_batch(include_str!("ledger_v2.sql"))?;
        tx.execute_batch(include_str!("ledger_v3.sql"))?;
        tx.execute(
            "INSERT INTO config VALUES(1, ?1, ?2)",
            params![scope, budget],
        )?;
        tx.commit()?;
        Ok(Self {
            db,
            scope: scope.to_owned(),
        })
    }

    /// Never create, replenish or automatically recover on reopen.
    pub fn open(path: &Path, scope: &str, budget: i64) -> EngineResult<Self> {
        Self::check_config(scope, budget)?;
        let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        configure(&db)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let valid: bool = db.query_row(
            "SELECT scope=?1 AND budget=?2 FROM config WHERE id=1",
            params![scope, budget],
            |r| r.get(0),
        )?;
        if !matches!(version, 1..=3) || !valid {
            return Err(EngineError::LedgerUnavailable);
        }
        if version < 3 {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
            if !(1..=3).contains(&current) {
                return Err(EngineError::LedgerUnavailable);
            }
            if current == 1 {
                tx.execute_batch(include_str!("ledger_v2.sql"))?;
            }
            if current <= 2 {
                tx.execute_batch(include_str!("ledger_v3.sql"))?;
            }
            tx.commit()?;
        }
        Ok(Self {
            db,
            scope: scope.to_owned(),
        })
    }

    pub fn available(&self) -> EngineResult<i64> {
        balance(&self.db)
    }

    pub fn attempts(&self, id: &str) -> EngineResult<Vec<Attempt>> {
        check_digest(id)?;
        let mut statement = self.db.prepare(
            "SELECT a.id,a.proposal_hash,a.charge,a.denial,a.outcome,a.receipt_hash,e.state
             FROM attempts a JOIN events e ON e.attempt_id=a.id
             WHERE a.operation_id=?1 ORDER BY a.id,e.seq",
        )?;
        let mut rows = statement.query([id])?;
        let mut attempts = Vec::<Attempt>::new();
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            if attempts.last().is_none_or(|last| last.id != id) {
                attempts.push(Attempt {
                    id,
                    proposal_hash: row.get(1)?,
                    charge: row.get(2)?,
                    states: vec![],
                    denial: row.get(3)?,
                    outcome: row.get(4)?,
                    receipt_hash: row.get(5)?,
                });
            }
            attempts
                .last_mut()
                .ok_or(EngineError::LedgerUnavailable)?
                .states
                .push(row.get(6)?);
        }
        Ok(attempts)
    }

    pub(crate) fn check_scope(&self, scope: &str, charge: i64) -> EngineResult<()> {
        if self.scope != scope || charge < 0 {
            return Err(EngineError::InvalidOperationContext);
        }
        Ok(())
    }

    /// Export the last committed prefix without dispatch, recovery or reconciliation.
    pub fn attempt_evidence(
        &self,
        run: &str,
        turn: u64,
        call: &str,
    ) -> EngineResult<serde_json::Value> {
        crate::attempt_evidence::export(&self.db, run, turn, call)
    }

    pub(crate) fn rejected(&self, capture: &Capture) -> EngineResult<()> {
        capture.persist(&self.db, None)
    }

    pub(crate) fn denied(
        &mut self,
        proposal: &OperationProposal,
        charge: i64,
        code: &str,
        capture: Option<&Capture>,
    ) -> EngineResult<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = insert(&tx, proposal, charge, "denied", Some(code))?;
        if let Some(c) = capture {
            c.persist(&tx, Some(id))?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn reserve(
        &mut self,
        proposal: &OperationProposal,
        charge: i64,
        downstream: Option<&Downstream>,
        retry_of: Option<i64>,
        capture: Option<&Capture>,
    ) -> EngineResult<i64> {
        let service = downstream.map(|d| d.service.as_str());
        let keyed = downstream.is_some_and(|d| d.idempotency == Idempotency::OperationKey);
        let limit = downstream.map_or(1, Downstream::limit);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Failed attempts retain the binding even when they no longer hold funds.
        let previous = tx
            .query_row(
                "SELECT id, call_no, coalesce(outcome,state)='failed_confirmed',
                    proposal_hash=?2 AND charge=?3 AND service IS ?4 AND keyed=?5 AND max_calls=?6
             FROM attempts WHERE operation_id=?1 AND state NOT IN ('cancelled','denied')
             ORDER BY id DESC LIMIT 1",
                params![
                    proposal.operation_id(),
                    proposal.proposal_hash(),
                    charge,
                    service,
                    keyed,
                    limit
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, u32>(1)?,
                        r.get::<_, bool>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()?;
        let call_no = match (previous, retry_of) {
            (None, None) => 1,
            (Some((_, _, _, false)), _) => return Err(EngineError::OperationConflict),
            (Some(_), None) => return Err(EngineError::DuplicateOperation),
            (Some((id, n, true, true)), Some(expected)) if id == expected && n < limit => n + 1,
            _ => return Err(EngineError::RetryRejected),
        };
        if charge > balance(&tx)? {
            let id = insert(&tx, proposal, charge, "cancelled", None)?;
            if let Some(c) = capture {
                c.persist(&tx, Some(id))?;
            }
            tx.commit()?;
            return Err(EngineError::InsufficientBudget);
        }
        tx.execute(
            "INSERT INTO attempts(operation_id,proposal_hash,charge,state,service,keyed,max_calls,call_no)
             VALUES(?1,?2,?3,'reserved',?4,?5,?6,?7)",
            params![proposal.operation_id(),proposal.proposal_hash(),charge,service,keyed,limit,call_no],
        )?;
        let id = tx.last_insert_rowid();
        if let Some(c) = capture {
            c.persist(&tx, Some(id))?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub(crate) fn transition(&self, id: i64, from: &str, to: &str) -> EngineResult<()> {
        self.commit_state(id, from, to, None)
    }

    pub(crate) fn commit_state(
        &self,
        id: i64,
        from: &str,
        to: &str,
        result_hash: Option<&str>,
    ) -> EngineResult<()> {
        let changed = self.db.execute(
            "UPDATE attempts SET state=?3,result_hash=?4 WHERE id=?1 AND state=?2",
            params![id, from, to, result_hash],
        )?;
        if changed != 1 {
            return Err(EngineError::LedgerStateMismatch);
        }
        Ok(())
    }

    /// Only after the host has stopped all workers sharing this store.
    /// Do not call merely because a timeout elapsed or another process opened it.
    pub fn recover_quiescent(&mut self) -> EngineResult<usize> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let count = tx.execute(
            "UPDATE attempts SET state=CASE state
            WHEN 'reserved' THEN 'cancelled' ELSE 'unknown' END
            WHERE state IN ('reserved','dispatching')",
            [],
        )?;
        tx.commit()?;
        Ok(count)
    }

    /// This plan authorizes no I/O. The host verifies the service and receipt.
    pub fn recovery_plan<'a>(
        &self,
        proposal: &'a OperationProposal,
        charge: i64,
        attempt: i64,
        service: &str,
    ) -> EngineResult<RecoveryPlan<'a>> {
        let supported: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts WHERE id=?1 AND operation_id=?2
             AND proposal_hash=?3 AND charge=?4 AND state='unknown' AND service=?5 AND keyed=1)",
            params![
                attempt,
                proposal.operation_id(),
                proposal.proposal_hash(),
                charge,
                service
            ],
            |r| r.get(0),
        )?;
        Ok(if supported {
            RecoveryPlan::QueryByKey(proposal.operation_id())
        } else {
            RecoveryPlan::ManualStop
        })
    }

    /// The host verifies the external receipt and its binding before calling.
    /// A stale, conflicting or second resolution cannot change the balance.
    pub fn reconcile(
        &self,
        proposal: &OperationProposal,
        charge: i64,
        outcome: ConfirmedOutcome,
        receipt_hash: &str,
    ) -> EngineResult<()> {
        // The original single-shot API can never settle a successor.
        self.settle(proposal, charge, None, outcome, receipt_hash)
    }

    /// Bind independent evidence to one particular dispatch, not just its intent.
    pub fn reconcile_attempt(
        &self,
        proposal: &OperationProposal,
        charge: i64,
        attempt: i64,
        outcome: ConfirmedOutcome,
        receipt_hash: &str,
    ) -> EngineResult<()> {
        self.settle(proposal, charge, Some(attempt), outcome, receipt_hash)
    }

    fn settle(
        &self,
        proposal: &OperationProposal,
        charge: i64,
        attempt: Option<i64>,
        outcome: ConfirmedOutcome,
        receipt_hash: &str,
    ) -> EngineResult<()> {
        check_digest(receipt_hash)?;
        let changed = self.db.execute(
            "UPDATE attempts SET state='reconciled',outcome=?4,receipt_hash=?5
             WHERE operation_id=?1 AND proposal_hash=?2 AND charge=?3 AND state='unknown'
               AND (id=?6 OR (?6 IS NULL AND call_no=1 AND service IS NULL))
               AND NOT EXISTS (SELECT 1 FROM attempts WHERE operation_id=?1 AND receipt_hash=?5)",
            params![
                proposal.operation_id(),
                proposal.proposal_hash(),
                charge,
                outcome.state(),
                receipt_hash,
                attempt
            ],
        )?;
        if changed != 1 {
            return Err(EngineError::LedgerStateMismatch);
        }
        Ok(())
    }
}

fn balance(db: &Connection) -> EngineResult<i64> {
    let available: i64 = db.query_row("SELECT available FROM balance", [], |r| r.get(0))?;
    if available < 0 {
        return Err(EngineError::LedgerUnavailable);
    }
    Ok(available)
}

fn insert(
    db: &Connection,
    proposal: &OperationProposal,
    charge: i64,
    state: &str,
    denial: Option<&str>,
) -> EngineResult<i64> {
    db.execute(
        "INSERT INTO attempts(operation_id, proposal_hash, charge, state, denial)
         VALUES(?1, ?2, ?3, ?4, ?5)",
        params![
            proposal.operation_id(),
            proposal.proposal_hash(),
            charge,
            state,
            denial
        ],
    )?;
    Ok(db.last_insert_rowid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExecutionMode, OperationContext, ToolExecutor, ToolInvocation};
    use fct_ast::{Edition, FacetNode, ValueNode};
    use fct_validator::ToolContract;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[test]
    fn v2_upgrade_never_backfills_evidence_or_reopens_an_existing_claim() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        let scope = format!("sha256:{}", "4".repeat(64));
        let old = Connection::open(&path).unwrap();
        old.execute_batch(include_str!("ledger.sql")).unwrap();
        old.execute_batch(include_str!("ledger_v2.sql")).unwrap();
        old.execute("INSERT INTO config VALUES(1,?1,10)", [&scope])
            .unwrap();
        old.execute("INSERT INTO attempts(operation_id,proposal_hash,charge,state,service,keyed,max_calls) VALUES(?1,?1,4,'unknown','inventory',1,2)",[&scope]).unwrap();
        drop(old);
        let mut db = OperationLedger::open(&path, &scope, 10).unwrap();
        assert_eq!(
            db.db
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
        assert!(db.attempt_evidence("run-1", 1, "call-1").is_err());
        assert_eq!(db.recover_quiescent().unwrap(), 0);
        assert_eq!(db.available().unwrap(), 6);
        assert_eq!(
            db.attempts(&scope).unwrap()[0].states.last().unwrap(),
            "unknown"
        );
    }

    #[test]
    fn migration_preserves_pending_v1_claims_and_contention_stops_before_dispatch() {
        let scope = format!("sha256:{}", "3".repeat(64));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.db");
        let mut original = Connection::open(&path).unwrap();
        original.execute_batch(include_str!("ledger.sql")).unwrap();
        original
            .execute("INSERT INTO config VALUES(1, ?1, 10)", [&scope])
            .unwrap();
        original.execute("INSERT INTO attempts(operation_id, proposal_hash, charge, state) VALUES(?1,?1,4,'dispatching')", [&scope]).unwrap();
        assert!(OperationLedger::open(&path, &scope, 11).is_err());
        assert_eq!(
            original
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        let mut db = OperationLedger::open(&path, &scope, 10).unwrap();
        assert_eq!(db.available().unwrap(), 6);
        let (service, keyed, limit): (Option<String>, bool, u32) = db
            .db
            .query_row("SELECT service,keyed,max_calls FROM attempts", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!((service, keyed, limit), (None, false, 1));
        assert_eq!(db.recover_quiescent().unwrap(), 1);
        assert_eq!(
            db.attempts(&scope).unwrap()[0].states,
            ["proposed", "authorized", "dispatching", "unknown"]
        );

        db.db.busy_timeout(std::time::Duration::ZERO).unwrap();
        let lock = original
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        assert!(matches!(
            db.transition(1, "unknown", "succeeded"),
            Err(EngineError::LedgerBusy)
        ));
        assert!(matches!(
            db.recover_quiescent(),
            Err(EngineError::LedgerBusy)
        ));
        lock.rollback().unwrap();
        assert_eq!(db.available().unwrap(), 6);
        assert_eq!(
            db.attempts(&scope).unwrap()[0].states.last().unwrap(),
            "unknown"
        );
    }

    #[test]
    fn writes_must_commit_before_entry_and_before_returning_success() {
        let hash = format!("sha256:{}", "1".repeat(64));
        let mut ledger = OperationLedger::in_memory(&hash, 8).unwrap();
        let doc = fct_parser::parse_document(
            "@interface Tasks\n  fn run() -> string (effect=\"write\")\n@policy\n  allow: [{op: \"tool_call\", name: \"Tasks.run\"}]\n"
        ).unwrap();
        let FacetNode::Interface(interface) = &doc.blocks[0] else {
            panic!()
        };
        let contract =
            ToolContract::for_edition("Tasks", &interface.functions[0], Edition::Preview).unwrap();
        let mut exec = ToolExecutor::for_edition(Edition::Preview);
        exec.register_contract(contract, String::new()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        exec.register_handler("Tasks.run".into(), move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(ValueNode::String("ok".into()))
        })
        .unwrap();
        let policy = crate::r_dag::collect_effective_policy(&doc);
        let ctx = OperationContext {
            scope_hash: &hash,
            document_hash: &hash,
            intent_hash: &hash,
            actor_hash: &hash,
            host_profile_id: "test",
            mode: ExecutionMode::Exec,
            policy: policy.as_ref(),
            computed_vars: None,
        };
        let request = || ToolInvocation {
            tool_name: "Tasks.run".into(),
            arguments: Default::default(),
            invocation_id: None,
        };
        ledger.db.execute_batch("PRAGMA query_only = ON").unwrap();
        assert!(matches!(
            exec.reserve_operation(request(), &ctx, &mut ledger, 4, |_| Ok(())),
            Err(EngineError::LedgerUnavailable)
        ));
        assert_eq!(ledger.available().unwrap(), 8);
        ledger.db.execute_batch("PRAGMA query_only = OFF").unwrap();
        for (state, expected_calls) in [("dispatching", 0), ("succeeded", 1)] {
            ledger.db.execute_batch(&format!(
                "CREATE TEMP TRIGGER interrupt BEFORE UPDATE OF state ON attempts
                 WHEN NEW.state='{state}' BEGIN SELECT RAISE(ABORT, 'synthetic write failure'); END;"
            )).unwrap();
            let ticket = exec
                .reserve_operation(request(), &ctx, &mut ledger, 4, |_| Ok(()))
                .unwrap();
            let err = ticket
                .dispatch(|_, _| Some(ConfirmedOutcome::Succeeded))
                .unwrap_err();
            if expected_calls == 0 {
                assert!(matches!(err, EngineError::LedgerUnavailable));
            } else {
                assert!(matches!(err, EngineError::LedgerOutcomeUnknown));
            }
            assert_eq!(calls.load(Ordering::SeqCst), expected_calls);
            ledger.db.execute_batch("DROP TRIGGER interrupt").unwrap();
            assert_eq!(ledger.recover_quiescent().unwrap(), 1);
            assert_eq!(
                ledger.available().unwrap(),
                if expected_calls == 0 { 8 } else { 4 }
            );
        }
        assert!(matches!(
            exec.reserve_operation(request(), &ctx, &mut ledger, 4, |_| Ok(())),
            Err(EngineError::DuplicateOperation)
        ));
    }
}
