mod fts;

use std::time::Duration;

use rusqlite::{Connection, ErrorCode, TransactionBehavior};
use skill_issue_application::{
    ApplicationError,
    ports::{IndexedSkillRecord, LoadStageCommit, LoadStageOutcome, LoadTerminalCommit},
};
use skill_issue_domain::session::{
    BindingStatus, SessionRef, SuppressionDecision, TransitionOutcome, should_suppress,
};

use super::{SqliteStore, catalog, session, sql_error};

/// Captured stage and terminal-load inputs for one isolated replay transaction.
pub struct ReplayLoadWriter {
    pub stage: LoadStageCommit,
    pub receipt: LoadTerminalCommit,
}

pub struct WalReplay<T> {
    pub journal_mode: String,
    pub read_while_held: Result<T, ApplicationError>,
    pub writer_waiting_for_release: bool,
    pub snapshots: [Vec<(SessionRef, Vec<String>)>; 3],
}

/// Catalog and delivery reads from the scheduler's existing reader transaction.
pub struct WalReader<'a>(&'a Connection);

impl WalReader<'_> {
    pub fn eligible_catalog(
        &self,
        session_ref: &SessionRef,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        let registry = session::registry(self.0)?;
        let state = registry
            .sessions
            .get(&session_ref.key)
            .filter(|state| state.session_ref() == session_ref)
            .ok_or_else(|| {
                ApplicationError::SessionBindingConflict("WAL reader session is unavailable".into())
            })?;
        let mut records = catalog::eligible(self.0, &session_ref.scope.project_root)?;
        records.retain(|record| should_suppress(state, &record.key) == SuppressionDecision::Allow);
        Ok(records)
    }
}

impl SqliteStore {
    /// Exercises a real WAL reader and two independent writer connections in fixture order.
    pub fn replay_wal<T>(
        &self,
        first: &ReplayLoadWriter,
        second: &ReplayLoadWriter,
        observe_reader: impl FnOnce(WalReader<'_>) -> Result<T, ApplicationError>,
    ) -> Result<WalReplay<T>, ApplicationError> {
        let mut connections = [self.connect()?, self.connect()?, self.connect()?];
        let journal_mode = verify_wal(&connections)?;
        transact(
            &mut connections,
            first,
            second,
            self.now_i64(),
            journal_mode,
            observe_reader,
        )
    }

    /// Reports SQLite's integrity verdict for a replayed storage checkpoint.
    pub fn replay_integrity_check(&self) -> Result<String, ApplicationError> {
        self.read(|db| {
            db.query_row("PRAGMA integrity_check", [], |row| row.get(0))
                .map_err(sql_error)
        })
    }
}

fn verify_wal(connections: &[Connection; 3]) -> Result<String, ApplicationError> {
    let [first, second, reader] = connections.each_ref().map(|db| {
        db.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
            .map_err(sql_error)
    });
    let first = first?;
    if first != "wal" || second? != first || reader? != first {
        return Err(ApplicationError::StoreUnavailable(
            "Replay connection is not using WAL".into(),
        ));
    }
    Ok(first)
}

fn transact<T>(
    [writer_a, writer_b, reader]: &mut [Connection; 3],
    first: &ReplayLoadWriter,
    second: &ReplayLoadWriter,
    now: i64,
    journal_mode: String,
    observe_reader: impl FnOnce(WalReader<'_>) -> Result<T, ApplicationError>,
) -> Result<WalReplay<T>, ApplicationError> {
    writer_b.busy_timeout(Duration::ZERO).map_err(sql_error)?;
    let first_tx = writer_a
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    write_load(&first_tx, first, now)?;
    let (read_while_held, before) = read_before_commit(reader, observe_reader)?;
    let writer_waiting_for_release = writer_is_busy(writer_b)?;
    first_tx.commit().map_err(sql_error)?;
    let between = snapshot(reader)?;
    let after = finish(writer_b, reader, second, now)?;
    Ok(WalReplay {
        journal_mode,
        read_while_held,
        writer_waiting_for_release,
        snapshots: [before, between, after],
    })
}

type DeliveryRows = Vec<(SessionRef, Vec<String>)>;
type ObservedRead<T> = (Result<T, ApplicationError>, DeliveryRows);

fn read_before_commit<T>(
    reader: &mut Connection,
    observe: impl FnOnce(WalReader<'_>) -> Result<T, ApplicationError>,
) -> Result<ObservedRead<T>, ApplicationError> {
    reader
        .execute_batch("PRAGMA query_only = ON")
        .map_err(sql_error)?;
    let tx = reader.transaction().map_err(sql_error)?;
    let observation = observe(WalReader(&tx));
    let before = read_delivered(&tx)?;
    tx.commit().map_err(sql_error)?;
    Ok((observation, before))
}

fn writer_is_busy(writer: &mut Connection) -> Result<bool, ApplicationError> {
    match writer.transaction_with_behavior(TransactionBehavior::Immediate) {
        Ok(transaction) => {
            transaction.rollback().map_err(sql_error)?;
            Ok(false)
        }
        Err(error) if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => Ok(true),
        Err(error) => Err(sql_error(error)),
    }
}

fn finish(
    writer: &mut Connection,
    reader: &mut Connection,
    plan: &ReplayLoadWriter,
    now: i64,
) -> Result<Vec<(SessionRef, Vec<String>)>, ApplicationError> {
    let transaction = writer
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    write_load(&transaction, plan, now)?;
    transaction.commit().map_err(sql_error)?;
    snapshot(reader)
}

fn snapshot(reader: &mut Connection) -> Result<Vec<(SessionRef, Vec<String>)>, ApplicationError> {
    let read = reader.transaction().map_err(sql_error)?;
    let delivered = read_delivered(&read)?;
    read.commit().map_err(sql_error)?;
    Ok(delivered)
}

fn write_load(db: &Connection, plan: &ReplayLoadWriter, now: i64) -> Result<(), ApplicationError> {
    if session::stage_load(db, &plan.stage, now)? != LoadStageOutcome::Staged
        || session::terminal(db, &plan.receipt, now)? != TransitionOutcome::Applied
    {
        return Err(ApplicationError::SessionBindingConflict(
            "Replay load transaction was refused".into(),
        ));
    }
    Ok(())
}

fn read_delivered(db: &Connection) -> Result<Vec<(SessionRef, Vec<String>)>, ApplicationError> {
    let registry = session::registry(db)?;
    Ok(registry
        .sessions
        .values()
        .map(|state| {
            let skills = state
                .bindings
                .values()
                .filter(|binding| binding.status == BindingStatus::Delivered)
                .map(|binding| binding.key.skill_id.clone())
                .collect();
            (state.session_ref().clone(), skills)
        })
        .collect())
}
