use rusqlite::{Connection, params};
use skill_issue_application::{
    ApplicationError,
    ports::{FenceResult, ReservePromptRequest, SkippedTurnCommit},
};
use skill_issue_domain::governor::SkipReason;

use super::{apply_skip, pk, rows, sql_error, state, topic, verdict};

pub(super) fn insert_reservation(
    db: &Connection,
    id: &str,
    req: &ReservePromptRequest,
    seq: u64,
    revision: u64,
    turn_key: &str,
) -> Result<(), ApplicationError> {
    db.execute(
        "INSERT INTO turn_reservations (session_pk, context_generation, turn_key, turn_seq,
        prompt_event_id, event_ts_ms, request_sha256, scorer_owner, owner_expires_ms,
        substantive, reset_pending, catalog_revision) VALUES
        (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8, ?9, ?10)",
        params![
            id,
            req.session.generation,
            turn_key,
            seq,
            req.prompt_id,
            req.event_ts_ms,
            req.request_digest,
            req.substantive,
            req.reset_pending,
            revision
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(super) fn reservation_conflicts(
    db: &Connection,
    id: &str,
    req: &ReservePromptRequest,
    host_key: Option<&str>,
) -> Result<bool, ApplicationError> {
    let prompt_exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM turn_reservations WHERE session_pk = ?1 AND prompt_event_id = ?2)",
            params![id, req.prompt_id],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if prompt_exists {
        return Ok(true);
    }
    let Some(turn_key) = host_key else {
        return Ok(false);
    };
    db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM turn_reservations
            WHERE session_pk = ?1 AND context_generation = ?2 AND turn_key = ?3
        )",
        params![id, req.session.generation, turn_key],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

struct ExpiredOwnerRow {
    session_pk: String,
    generation: u64,
    turn_seq: u64,
    prompt_id: String,
    event_ts_ms: i64,
    finalized: bool,
    substantive: bool,
    reset_pending: bool,
}

fn expired_owner_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExpiredOwnerRow> {
    let (session_pk, generation, turn_seq, prompt_id) =
        (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
    let (event_ts_ms, finalized, substantive, reset_pending) =
        (row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?);
    Ok(ExpiredOwnerRow {
        session_pk,
        generation,
        turn_seq,
        prompt_id,
        event_ts_ms,
        finalized,
        substantive,
        reset_pending,
    })
}

pub(in crate::sqlite_store::session) fn reap_expired_owners(
    db: &Connection,
    session_pk: Option<&str>,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    let expired = rows(
        db,
        "SELECT session_pk, context_generation, turn_seq, prompt_event_id, event_ts_ms,
                finalized, substantive, reset_pending
         FROM turn_reservations
         WHERE scorer_owner IS NOT NULL
           AND (owner_expires_ms IS NULL OR owner_expires_ms < ?1)
           AND (?2 IS NULL OR session_pk = ?2)",
        params![now_ms, session_pk],
        expired_owner_row,
    )?;
    for row in expired {
        reap_one(db, row, now_ms)?;
    }
    Ok(())
}

pub(in crate::sqlite_store) fn fence_legacy_owners_v4(
    db: &Connection,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    let legacy = rows(
        db,
        "SELECT session_pk, context_generation, turn_seq, prompt_event_id, event_ts_ms,
                finalized, substantive, reset_pending
         FROM turn_reservations
         WHERE scorer_owner IS NOT NULL AND owner_expires_ms IS NULL",
        [],
        expired_owner_row,
    )?;
    for row in legacy {
        reap_one(db, row, now_ms)?;
    }
    Ok(())
}

fn find_live_session(
    reg: &skill_issue_domain::session::SessionRegistry,
    session_pk: &str,
    generation: u64,
) -> Option<skill_issue_domain::session::SessionRef> {
    reg.sessions
        .values()
        .find(|s| {
            pk(&s.session_ref().key) == session_pk && s.session_ref().generation == generation
        })
        .map(|s| s.session_ref().clone())
}

fn clear_owner(db: &Connection, row: &ExpiredOwnerRow) -> Result<(), ApplicationError> {
    db.execute(
        "UPDATE turn_reservations
         SET scorer_owner = NULL, owner_expires_ms = NULL
         WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3",
        params![row.session_pk, row.generation, row.turn_seq],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn fallback_skip(
    db: &Connection,
    row: &ExpiredOwnerRow,
    commit: &SkippedTurnCommit,
) -> Result<(), ApplicationError> {
    mark_finalized(db, row)?;
    topic::update(
        db,
        &row.session_pk,
        topic::Change {
            invalidate: commit.invalidate_anchor,
            reset: commit.reset_pending,
            ..Default::default()
        },
    )?;
    verdict::skipped(db, commit)
}

fn reap_one(db: &Connection, row: ExpiredOwnerRow, now_ms: i64) -> Result<(), ApplicationError> {
    clear_owner(db, &row)?;
    if row.finalized {
        return Ok(());
    }
    let mut reg = state::selected_registry(db, Some(&row.session_pk))?;
    let Some(session_ref) = find_live_session(&reg, &row.session_pk, row.generation) else {
        return mark_finalized(db, &row);
    };
    let commit = SkippedTurnCommit {
        session: session_ref,
        prompt_id: row.prompt_id.clone(),
        turn_seq: row.turn_seq,
        owner_token: None,
        event_ts_ms: row.event_ts_ms,
        reason: SkipReason::DeadlineExpired,
        invalidate_anchor: row.substantive,
        reset_pending: row.substantive && row.reset_pending,
    };
    if apply_skip(db, &mut reg, &commit, now_ms)? == FenceResult::StaleFence {
        fallback_skip(db, &row, &commit)?;
    }
    Ok(())
}

fn mark_finalized(db: &Connection, row: &ExpiredOwnerRow) -> Result<(), ApplicationError> {
    db.execute(
        "UPDATE turn_reservations
         SET finalized = 1
         WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3",
        params![row.session_pk, row.generation, row.turn_seq],
    )
    .map_err(sql_error)?;
    Ok(())
}
