use rusqlite::{Connection, params};
use skill_issue_application::{
    ApplicationError,
    ports::{FenceResult, ReservePromptRequest, SkippedTurnCommit},
};
use skill_issue_domain::governor::SkipReason;

use super::{apply_skip, pk, rows, sql_error, state, topic, verdict};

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
           AND owner_expires_ms IS NOT NULL
           AND owner_expires_ms < ?1
           AND (?2 IS NULL OR session_pk = ?2)",
        params![now_ms, session_pk],
        expired_owner_row,
    )?;
    for row in expired {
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

fn reap_one(db: &Connection, row: ExpiredOwnerRow, now_ms: i64) -> Result<(), ApplicationError> {
    db.execute(
        "UPDATE turn_reservations
         SET scorer_owner = NULL, owner_expires_ms = NULL, finalized = 1
         WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3",
        params![row.session_pk, row.generation, row.turn_seq],
    )
    .map_err(sql_error)?;
    if row.finalized {
        return Ok(());
    }
    let mut reg = state::selected_registry(db, Some(&row.session_pk))?;
    let Some(session_ref) = find_live_session(&reg, &row.session_pk, row.generation) else {
        return Ok(());
    };
    let commit = SkippedTurnCommit {
        session: session_ref,
        prompt_id: row.prompt_id,
        turn_seq: row.turn_seq,
        owner_token: None,
        event_ts_ms: row.event_ts_ms,
        reason: SkipReason::DeadlineExpired,
        invalidate_anchor: row.substantive,
        reset_pending: row.substantive && row.reset_pending,
    };
    if apply_skip(db, &mut reg, &commit, now_ms)? == FenceResult::StaleFence {
        topic::update(
            db,
            &row.session_pk,
            topic::Change {
                invalidate: commit.invalidate_anchor,
                reset: commit.reset_pending,
                ..Default::default()
            },
        )?;
        verdict::skipped(db, &commit)?;
    }
    Ok(())
}
