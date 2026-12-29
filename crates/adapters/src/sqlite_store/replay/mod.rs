use std::time::Duration;

use rusqlite::{Connection, ErrorCode, TransactionBehavior};
use skill_issue_application::{
    ApplicationError,
    ports::{LoadStageCommit, LoadStageOutcome, LoadTerminalCommit},
};
use skill_issue_domain::session::{BindingStatus, SessionRef, TransitionOutcome};

use super::{SqliteStore, session, sql_error};

/// Captured stage and terminal-load inputs for one isolated replay transaction.
pub struct ReplayLoadWriter {
    pub stage: LoadStageCommit,
    pub receipt: LoadTerminalCommit,
}

pub struct WalReplay<T> {
    pub journal_mode: String,
    pub read_while_held: T,
    pub writer_waiting_for_release: bool,
    pub snapshots: [Vec<(SessionRef, Vec<String>)>; 3],
}

impl SqliteStore {
    /// Exercises a real WAL reader and two independent writer connections in fixture order.
    pub fn replay_wal<T>(
        &self,
        first: &ReplayLoadWriter,
        second: &ReplayLoadWriter,
        observe_reader: impl FnOnce() -> Result<T, ApplicationError>,
    ) -> Result<WalReplay<T>, ApplicationError> {
        let mut connections = [self.connect()?, self.connect()?, self.connect()?];
        verify_wal(&connections)?;
        transact(
            &mut connections,
            first,
            second,
            self.now_i64(),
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

fn verify_wal(connections: &[Connection; 3]) -> Result<(), ApplicationError> {
    for db in connections {
        let mode: String = db
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(sql_error)?;
        if mode != "wal" {
            return Err(ApplicationError::StoreUnavailable(
                "Replay connection is not using WAL".into(),
            ));
        }
    }
    Ok(())
}

fn transact<T>(
    [writer_a, writer_b, reader]: &mut [Connection; 3],
    first: &ReplayLoadWriter,
    second: &ReplayLoadWriter,
    now: i64,
    observe_reader: impl FnOnce() -> Result<T, ApplicationError>,
) -> Result<WalReplay<T>, ApplicationError> {
    writer_b.busy_timeout(Duration::ZERO).map_err(sql_error)?;
    let first_tx = writer_a
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    write_load(&first_tx, first, now)?;
    let read_while_held = observe_reader()?;
    let before = read_delivered(reader)?;
    let writer_waiting_for_release = writer_is_busy(writer_b)?;
    first_tx.commit().map_err(sql_error)?;
    let between = read_delivered(reader)?;
    let after = finish(writer_b, reader, second, now)?;
    Ok(WalReplay {
        journal_mode: "wal".into(),
        read_while_held,
        writer_waiting_for_release,
        snapshots: [before, between, after],
    })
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
    reader: &Connection,
    plan: &ReplayLoadWriter,
    now: i64,
) -> Result<Vec<(SessionRef, Vec<String>)>, ApplicationError> {
    let transaction = writer
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    write_load(&transaction, plan, now)?;
    transaction.commit().map_err(sql_error)?;
    read_delivered(reader)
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
