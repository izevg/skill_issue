//! Versioned SQLite schema migrations (v1 -> v2 -> v3 -> v4) and verified WAL/VACUUM cleanup (`R03`, `R04`, `R05`).

use rusqlite::{Connection, ErrorCode};
use skill_issue_application::ApplicationError;

use super::{SqliteStore, session, sql_error};

pub(super) fn run(db: &Connection, now_ms: i64) -> Result<(), ApplicationError> {
    let version = db
        .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
        .map_err(sql_error)?;
    match version {
        0 => init_v4_schema(db),
        1 => {
            migrate_v2(db)?;
            migrate_v3(db)?;
            migrate_v4(db, now_ms)
        }
        2 => {
            migrate_v3(db)?;
            migrate_v4(db, now_ms)
        }
        3 => migrate_v4(db, now_ms),
        4 => Ok(()),
        _ => Err(ApplicationError::StoreUnavailable(format!(
            "Unsupported SQLite schema version {version}"
        ))),
    }
}

pub(super) fn pending_cleanup(db: &Connection) -> Result<bool, ApplicationError> {
    db.query_row(
        "SELECT pending_cleanup != 0 FROM catalog_meta WHERE singleton = 1",
        [],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn run_vacuum(db: &Connection) -> Result<bool, ApplicationError> {
    match db.execute_batch("VACUUM;") {
        Ok(()) => Ok(true),
        Err(err)
            if matches!(
                err.sqlite_error_code(),
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
            ) =>
        {
            eprintln!("skill-issue: sqlite_cleanup_incomplete stage=vacuum busy=1");
            Ok(false)
        }
        Err(err) => Err(sql_error(err)),
    }
}

fn run_wal_truncate(db: &Connection) -> Result<bool, ApplicationError> {
    let (busy, log, checkpointed): (i64, i64, i64) = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(sql_error)?;
    if busy != 0 || (log > 0 && checkpointed < log) {
        eprintln!(
            "skill-issue: sqlite_cleanup_incomplete stage=checkpoint busy={busy} log={log} checkpointed={checkpointed}"
        );
        return Ok(false);
    }
    Ok(true)
}

pub(super) fn try_finish_cleanup(store: &SqliteStore) -> Result<bool, ApplicationError> {
    if !store.read(pending_cleanup)? {
        return Ok(true);
    }
    let db = store.connect()?;
    if !run_vacuum(&db)? || !run_wal_truncate(&db)? {
        return Ok(false);
    }
    store.write(|tx| {
        tx.execute(
            "UPDATE catalog_meta SET pending_cleanup = 0 WHERE singleton = 1",
            [],
        )
        .map_err(sql_error)?;
        Ok(())
    })?;
    Ok(true)
}

fn init_v4_schema(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(include_str!("schema.sql"))
        .map_err(sql_error)?;
    db.execute_batch("PRAGMA user_version = 4;")
        .map_err(sql_error)
}

fn migrate_v2(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(
        "ALTER TABLE sessions ADD COLUMN last_admitted_batch_json TEXT;
         UPDATE skills SET file_sha256 = 'sha256:' || file_sha256 WHERE length(file_sha256) = 64;
         UPDATE session_skill_states SET pending_file_sha256 = 'sha256:' || pending_file_sha256
          WHERE length(pending_file_sha256) = 64;
         CREATE INDEX IF NOT EXISTS idx_touch_history_session ON touch_history(session_pk, touch_seq);
         PRAGMA user_version = 2;",
    )
    .map_err(sql_error)
}

fn migrate_v3(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(
        "UPDATE sessions SET last_admitted_batch_key = NULL, last_admitted_ms = -1,
            last_admitted_batch_json = NULL;
         ALTER TABLE sessions DROP COLUMN last_admitted_batch_json;
         ALTER TABLE turn_reservations ADD COLUMN owner_expires_ms INTEGER;
         ALTER TABLE turn_reservations ADD COLUMN substantive INTEGER NOT NULL DEFAULT 1
            CHECK (substantive IN (0, 1));
         ALTER TABLE turn_reservations ADD COLUMN reset_pending INTEGER NOT NULL DEFAULT 0
            CHECK (reset_pending IN (0, 1));",
    )
    .map_err(sql_error)?;
    session::migrate_session_pks_v3(db)?;
    db.execute_batch("PRAGMA user_version = 3;")
        .map_err(sql_error)
}

fn migrate_v4(db: &Connection, now_ms: i64) -> Result<(), ApplicationError> {
    db.execute_batch(
        "ALTER TABLE catalog_meta ADD COLUMN pending_cleanup INTEGER NOT NULL DEFAULT 0
            CHECK (pending_cleanup IN (0, 1));
         UPDATE catalog_meta SET pending_cleanup = 1 WHERE singleton = 1;
         UPDATE sessions SET semantic_anchor_json = NULL, last_topic_sig_json = NULL,
            topic_reset_pending = 1;
         DROP INDEX IF EXISTS idx_touch_history_session;
         DROP TABLE IF EXISTS touch_history;
         CREATE TABLE IF NOT EXISTS endpoint_clocks (
            endpoint_key TEXT PRIMARY KEY,
            last_clock_ms INTEGER NOT NULL CHECK (last_clock_ms >= 0)
         );
         INSERT OR IGNORE INTO endpoint_clocks (endpoint_key, last_clock_ms)
            SELECT endpoint_key, MAX(charged_ms) FROM endpoint_debits GROUP BY endpoint_key;
         INSERT INTO endpoint_clocks (endpoint_key, last_clock_ms)
            SELECT endpoint_key, MAX(updated_at_ms, 0) FROM circuit_breaker WHERE true
            ON CONFLICT(endpoint_key) DO UPDATE SET last_clock_ms = MAX(last_clock_ms, excluded.last_clock_ms);
         ALTER TABLE permit_clock DROP COLUMN last_clock_ms;",
    )
    .map_err(sql_error)?;
    session::rekey_lifecycle_receipts_v4(db)?;
    session::fence_legacy_owners_v4(db, now_ms)?;
    db.execute_batch("PRAGMA user_version = 4;")
        .map_err(sql_error)
}
