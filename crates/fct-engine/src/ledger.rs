//! Native §§13.8-13.11 ledger. One trusted scope and fixed budget per store.
//! All writers use short transactions; no transaction spans a handler call.
use crate::attempt_evidence::Capture;
use crate::operation::check_digest;
use crate::{EngineError, EngineResult, OperationProposal};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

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
    limit_bytes: u64,
}

// Database diagnostics may contain local paths or sensitive parameters.
impl From<rusqlite::Error> for EngineError {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
        match error.sqlite_error_code() {
            Some(DatabaseBusy | DatabaseLocked) => Self::LedgerBusy,
            Some(rusqlite::ErrorCode::DiskFull) => Self::LedgerFull,
            _ => Self::LedgerUnavailable,
        }
    }
}

fn configure(db: &Connection) -> EngineResult<()> {
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;")?;
    Ok(())
}

const LIMIT_RANGE: std::ops::RangeInclusive<u64> = 131_072..=1_099_511_627_776;

// SQLite's maximum is connection-local, and silently clamps below the current
// page count. Check its effective value before accepting any writes.
fn enforce_limit(db: &Connection, bytes: u64) -> EngineResult<()> {
    if !LIMIT_RANGE.contains(&bytes) {
        return Err(EngineError::InvalidOperationContext);
    }
    let page_size: i64 = db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    let pages = bytes as i64 / page_size;
    let applied: i64 = db.query_row(&format!("PRAGMA max_page_count={pages}"), [], |r| r.get(0))?;
    if applied != pages {
        return Err(EngineError::LedgerFull);
    }
    Ok(())
}

impl OperationLedger {
    pub const DEFAULT_LIMIT_BYTES: u64 = 64 * 1024 * 1024;

    /// Creates a new private store. Never overwrites a previously used path.
    pub fn create(path: &Path, scope: &str, budget: i64) -> EngineResult<Self> {
        Self::create_bounded(path, scope, budget, Self::DEFAULT_LIMIT_BYTES)
    }

    /// The main SQLite file is capped in whole pages. Reserve separate space
    /// for the rollback journal, temporary files and backups.
    pub fn create_bounded(
        path: &Path,
        scope: &str,
        budget: i64,
        limit_bytes: u64,
    ) -> EngineResult<Self> {
        Self::check_config(scope, budget)?;
        if !LIMIT_RANGE.contains(&limit_bytes) {
            return Err(EngineError::InvalidOperationContext);
        }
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
            limit_bytes,
        )
    }

    /// Fixture backend with identical transaction semantics, not durable.
    pub fn in_memory(scope: &str, budget: i64) -> EngineResult<Self> {
        Self::initialize(
            Connection::open_in_memory()?,
            scope,
            budget,
            Self::DEFAULT_LIMIT_BYTES,
        )
    }

    fn check_config(scope: &str, budget: i64) -> EngineResult<()> {
        check_digest(scope)?;
        if budget < 0 {
            return Err(EngineError::InvalidOperationContext);
        }
        Ok(())
    }

    fn initialize(
        mut db: Connection,
        scope: &str,
        budget: i64,
        limit_bytes: u64,
    ) -> EngineResult<Self> {
        Self::check_config(scope, budget)?;
        configure(&db)?;
        enforce_limit(&db, limit_bytes)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(include_str!("ledger.sql"))?;
        tx.execute_batch(include_str!("ledger_v2.sql"))?;
        tx.execute_batch(include_str!("ledger_v3.sql"))?;
        tx.execute(
            "INSERT INTO config VALUES(1, ?1, ?2)",
            params![scope, budget],
        )?;
        tx.execute_batch(include_str!("ledger_v4.sql"))?;
        tx.execute(
            "UPDATE config SET limit_bytes=?1 WHERE id=1",
            [limit_bytes as i64],
        )?;
        tx.commit()?;
        Ok(Self {
            db,
            scope: scope.to_owned(),
            limit_bytes,
        })
    }

    /// Never create, replenish or automatically recover on reopen.
    pub fn open(path: &Path, scope: &str, budget: i64) -> EngineResult<Self> {
        Self::open_with_migration_limit(path, scope, budget, Self::DEFAULT_LIMIT_BYTES)
    }

    /// Limit for upgrading v1-v3 only. Later stores use the persisted cap.
    pub fn open_with_migration_limit(
        path: &Path,
        scope: &str,
        budget: i64,
        migration_bytes: u64,
    ) -> EngineResult<Self> {
        Self::check_config(scope, budget)?;
        let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        configure(&db)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let valid: bool = db.query_row(
            "SELECT scope=?1 AND budget=?2 FROM config WHERE id=1",
            params![scope, budget],
            |r| r.get(0),
        )?;
        if !matches!(version, 1..=5) || !valid {
            return Err(EngineError::LedgerUnavailable);
        }
        if version < 4 {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
            if !(1..=5).contains(&current) {
                return Err(EngineError::LedgerUnavailable);
            }
            if current < 4 {
                enforce_limit(&tx, migration_bytes)?;
            }
            if current == 1 {
                tx.execute_batch(include_str!("ledger_v2.sql"))?;
            }
            if current <= 2 {
                tx.execute_batch(include_str!("ledger_v3.sql"))?;
            }
            if current < 4 {
                tx.execute_batch(include_str!("ledger_v4.sql"))?;
                tx.execute(
                    "UPDATE config SET limit_bytes=?1 WHERE id=1",
                    [migration_bytes as i64],
                )?;
            }
            tx.commit()?;
        }
        let limit_bytes: i64 =
            db.query_row("SELECT limit_bytes FROM config WHERE id=1", [], |r| {
                r.get(0)
            })?;
        let limit_bytes = u64::try_from(limit_bytes).map_err(|_| EngineError::LedgerUnavailable)?;
        enforce_limit(&db, limit_bytes)?;
        Ok(Self {
            db,
            scope: scope.to_owned(),
            limit_bytes,
        })
    }

    pub fn storage_limit_bytes(&self) -> u64 {
        self.limit_bytes
    }

    /// Configure SQLite lock waiting on this connection only (default: 5 seconds).
    /// Millisecond precision; zero disables waiting. Never retries a dispatch.
    pub fn set_busy_timeout(&mut self, timeout: Duration) -> EngineResult<()> {
        // rusqlite panics if the millisecond count cannot fit SQLite's signed int.
        if timeout.as_millis() > i32::MAX as u128 {
            return Err(EngineError::InvalidOperationContext);
        }
        self.db.busy_timeout(timeout)?;
        Ok(())
    }

    /// Maintenance only: stop all workers and reopen other connections afterwards.
    /// Consume this handle so a failed config commit cannot leave a looser writer.
    pub fn raise_limit_quiescent(mut self, bytes: u64) -> EngineResult<Self> {
        if bytes <= self.limit_bytes {
            return Err(EngineError::InvalidOperationContext);
        }
        enforce_limit(&self.db, bytes)?;
        let changed = self.db.execute(
            "UPDATE config SET limit_bytes=?1 WHERE id=1 AND limit_bytes=?2",
            params![bytes as i64, self.limit_bytes as i64],
        )?;
        if changed != 1 {
            return Err(EngineError::LedgerStateMismatch);
        }
        self.limit_bytes = bytes;
        Ok(self)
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

    /// Export the same consistent prefix as a portable §13.10 JCS receipt.
    pub fn attempt_evidence_bytes(
        &self,
        run: &str,
        turn: u64,
        call: &str,
    ) -> EngineResult<Vec<u8>> {
        Ok(serde_json_canonicalizer::to_vec(
            &self.attempt_evidence(run, turn, call)?,
        )?)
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
        approval_nonce: Option<&[u8; 16]>,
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
        if let Some(nonce) = approval_nonce {
            // Upgrade only inside the first approved reservation. A missing
            // nonce table on v5 is an error, never an empty replay history.
            match tx.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? {
                4 => tx.execute_batch(include_str!("ledger_v5.sql"))?,
                5 => {}
                _ => return Err(EngineError::LedgerUnavailable),
            }
            if tx.execute(
                "INSERT INTO approvals(nonce) VALUES(?1) ON CONFLICT(nonce) DO NOTHING",
                [nonce.as_slice()],
            )? != 1
            {
                return Err(EngineError::ApprovalConsumed);
            }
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

    /// Check expiry after waiting for the writer lock. A failed check and
    /// cancellation commit together; the consumed nonce remains spent.
    pub(crate) fn enter_approved(
        &self,
        id: i64,
        current: impl FnOnce() -> bool,
    ) -> EngineResult<bool> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let allowed = current();
        let state = if allowed { "dispatching" } else { "cancelled" };
        if tx.execute(
            "UPDATE attempts SET state=?1 WHERE id=?2 AND state='reserved'",
            params![state, id],
        )? != 1
        {
            return Err(EngineError::LedgerStateMismatch);
        }
        tx.commit()?;
        Ok(allowed)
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
    fn lock_wait_is_bounded_and_local_to_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger");
        let scope = format!("sha256:{}", "a".repeat(64));
        let mut db = OperationLedger::create(&path, &scope, 10).unwrap();
        let timeout = |ledger: &OperationLedger| {
            ledger
                .db
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(timeout(&db), 5000);
        db.set_busy_timeout(Duration::from_secs(60)).unwrap();
        assert!(matches!(
            db.set_busy_timeout(Duration::MAX),
            Err(EngineError::InvalidOperationContext)
        ));
        assert_eq!(timeout(&db), 60_000);
        let other = OperationLedger::open(&path, &scope, 10).unwrap();
        assert_eq!(timeout(&other), 5000);
        db.set_busy_timeout(Duration::ZERO).unwrap();
        assert_eq!(timeout(&db), 0);
    }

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
            4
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

        db.set_busy_timeout(Duration::ZERO).unwrap();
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

    fn tasks() -> (
        ToolExecutor,
        Arc<AtomicUsize>,
        Option<fct_ast::OrderedMap<String, ValueNode>>,
    ) {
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
        (exec, calls, policy)
    }

    #[test]
    fn oversized_v3_upgrade_requires_explicit_capacity_and_preserves_the_new_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        let scope = format!("sha256:{}", "7".repeat(64));
        let old = Connection::open(&path).unwrap();
        old.execute_batch(include_str!("ledger.sql")).unwrap();
        old.execute_batch(include_str!("ledger_v2.sql")).unwrap();
        old.execute_batch(include_str!("ledger_v3.sql")).unwrap();
        old.execute("INSERT INTO config VALUES(1,?1,10)", [&scope])
            .unwrap();
        old.execute_batch(
            "CREATE TABLE padding(data BLOB); INSERT INTO padding VALUES(zeroblob(150000));",
        )
        .unwrap();
        assert!(matches!(
            OperationLedger::open_with_migration_limit(&path, &scope, 10, 131072),
            Err(EngineError::LedgerFull)
        ));
        assert_eq!(
            old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
        drop(old);
        let db = OperationLedger::open_with_migration_limit(&path, &scope, 10, 524288).unwrap();
        assert_eq!(db.storage_limit_bytes(), 524288);
        drop(db);
        assert_eq!(
            OperationLedger::open(&path, &scope, 10)
                .unwrap()
                .storage_limit_bytes(),
            524288
        );
    }

    #[test]
    fn failed_approval_commit_rolls_back_migration_and_nonce_but_recovery_keeps_both() {
        let hash = format!("sha256:{}", "8".repeat(64));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scope.db");
        let mut ledger = OperationLedger::create(&path, &hash, 8).unwrap();
        let (exec, calls, policy) = tasks();
        let ctx = OperationContext {
            scope_hash: &hash,
            document_hash: &hash,
            intent_hash: &hash,
            actor_hash: &hash,
            host_profile_id: "fixture",
            mode: ExecutionMode::Exec,
            policy: policy.as_ref(),
            computed_vars: None,
        };
        let proposal = exec
            .propose_operation(
                &ToolInvocation {
                    tool_name: "Tasks.run".into(),
                    arguments: Default::default(),
                    invocation_id: None,
                },
                &ctx,
            )
            .unwrap();
        let reserve =
            |db: &mut OperationLedger| db.reserve(&proposal, 4, None, None, None, Some(&[1; 16]));
        let version = |db: &OperationLedger| {
            db.db
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        ledger.set_busy_timeout(Duration::ZERO).unwrap();
        let reader = Connection::open(&path).unwrap();
        reader
            .execute_batch("BEGIN; SELECT * FROM config;")
            .unwrap();
        assert!(matches!(reserve(&mut ledger), Err(EngineError::LedgerBusy)));
        reader.execute_batch("ROLLBACK;").unwrap();
        assert_eq!(version(&ledger), 4);
        assert_eq!(ledger.available().unwrap(), 8);
        reserve(&mut ledger).unwrap();
        assert_eq!(version(&ledger), 5);
        drop(ledger);

        let mut ledger = OperationLedger::open(&path, &hash, 8).unwrap();
        assert_eq!(ledger.available().unwrap(), 4);
        assert_eq!(ledger.recover_quiescent().unwrap(), 1);
        assert!(matches!(
            reserve(&mut ledger),
            Err(EngineError::ApprovalConsumed)
        ));
        assert_eq!(ledger.available().unwrap(), 8);
        ledger.db.execute_batch("DROP TABLE approvals").unwrap();
        assert!(matches!(
            reserve(&mut ledger),
            Err(EngineError::LedgerUnavailable)
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn failed_commits_never_dispatch_before_entry_or_refund_after_entry() {
        let hash = format!("sha256:{}", "8".repeat(64));
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("operations.db");
        let mut ledger = OperationLedger::create_bounded(&file, &hash, 8, 131072).unwrap();
        ledger.set_busy_timeout(Duration::ZERO).unwrap();
        let reader = Connection::open(&file).unwrap();
        // A rollback-journal reader permits BEGIN IMMEDIATE, but blocks COMMIT.
        let lock = || {
            reader
                .execute_batch("BEGIN; SELECT * FROM config;")
                .unwrap()
        };
        let release = || reader.execute_batch("ROLLBACK;").unwrap();
        let (exec, calls, policy) = tasks();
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
        lock();
        assert!(matches!(
            exec.reserve_operation(request(), &ctx, &mut ledger, 4, |_| Ok(())),
            Err(EngineError::LedgerBusy)
        ));
        release();
        assert_eq!(ledger.available().unwrap(), 8);
        let ticket = exec
            .reserve_operation(request(), &ctx, &mut ledger, 4, |_| Ok(()))
            .unwrap();
        lock();
        assert!(matches!(
            ticket.dispatch(|_, _| panic!()),
            Err(EngineError::LedgerBusy)
        ));
        release();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(ledger.recover_quiescent().unwrap(), 1);
        let proposal = exec.propose_operation(&request(), &ctx).unwrap();
        let ticket = exec
            .reserve_operation(request(), &ctx, &mut ledger, 4, |_| Ok(()))
            .unwrap();
        let result = ticket.dispatch(|_, _| {
            lock();
            Some(ConfirmedOutcome::Succeeded)
        });
        assert!(matches!(result, Err(EngineError::LedgerOutcomeUnknown)));
        release();
        drop(ledger);
        let mut ledger = OperationLedger::open(&file, &hash, 8).unwrap();
        assert_eq!(ledger.recover_quiescent().unwrap(), 1);
        assert_eq!(ledger.recover_quiescent().unwrap(), 0);
        assert_eq!(ledger.available().unwrap(), 4);
        assert_eq!(
            ledger.attempts(proposal.operation_id()).unwrap()[1]
                .states
                .last()
                .unwrap(),
            "unknown"
        );
        assert!(matches!(
            exec.reserve_operation(request(), &ctx, &mut ledger, 4, |_| Ok(())),
            Err(EngineError::DuplicateOperation)
        ));
        ledger
            .reconcile(&proposal, 4, ConfirmedOutcome::Succeeded, &hash)
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(ledger.available().unwrap(), 4);
    }

    #[test]
    fn writes_must_commit_before_entry_and_before_returning_success() {
        let hash = format!("sha256:{}", "1".repeat(64));
        let mut ledger = OperationLedger::in_memory(&hash, 8).unwrap();
        let (exec, calls, policy) = tasks();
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
        enforce_limit(&ledger.db, 131072).unwrap();
        ledger
            .db
            .execute_batch("CREATE TABLE padding(data BLOB);")
            .unwrap();
        for (state, expected_calls) in [("dispatching", 0), ("succeeded", 1)] {
            ledger
                .db
                .execute_batch(&format!(
                    "CREATE TEMP TRIGGER interrupt BEFORE UPDATE OF state ON attempts
                 WHEN NEW.state='{state}' BEGIN INSERT INTO padding VALUES(zeroblob(262144)); END;"
                ))
                .unwrap();
            let ticket = exec
                .reserve_operation(request(), &ctx, &mut ledger, 4, |_| Ok(()))
                .unwrap();
            let err = ticket
                .dispatch(|_, _| Some(ConfirmedOutcome::Succeeded))
                .unwrap_err();
            if expected_calls == 0 {
                assert!(matches!(err, EngineError::LedgerFull));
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
