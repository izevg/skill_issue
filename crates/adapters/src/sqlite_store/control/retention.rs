use rusqlite::{Connection, params};
use skill_issue_application::ApplicationError;
use skill_issue_domain::session::{PRUNE_HORIZON_MS, SESSION_RETIRE_TTL_MS};

use super::super::{feed, rows, session, sql_error};

pub(in crate::sqlite_store) fn prune(
    db: &Connection,
    now_ms: i64,
) -> Result<usize, ApplicationError> {
    prune_with_horizons(
        db,
        now_ms,
        SESSION_RETIRE_TTL_MS,
        PRUNE_HORIZON_MS,
        14 * 86_400_000,
    )
}

pub(in crate::sqlite_store) fn prune_explicit(
    db: &Connection,
    now_ms: i64,
    days: u32,
) -> Result<usize, ApplicationError> {
    let horizon = i64::from(days) * 86_400_000;
    prune_with_horizons(db, now_ms, horizon, horizon, horizon)
}

fn prune_with_horizons(
    db: &Connection,
    now_ms: i64,
    idle: i64,
    events: i64,
    verdicts: i64,
) -> Result<usize, ApplicationError> {
    session::recover(db, now_ms)?;
    let cut = now_ms.saturating_sub(events);
    db.execute(
        "UPDATE sessions SET watermark_ms = MAX(watermark_ms, ?1)",
        [cut],
    )
    .map_err(sql_error)?;
    db.execute(
        "DELETE FROM processed_events WHERE event_ts_ms <= ?1",
        [cut],
    )
    .map_err(sql_error)?;
    db.execute(
        "DELETE FROM turn_reservations WHERE event_ts_ms <= ?1 AND scorer_owner IS NULL",
        [cut],
    )
    .map_err(sql_error)?;
    db.execute(
        "DELETE FROM verdict_ledger WHERE created_at_ms <= ?1",
        [now_ms.saturating_sub(verdicts)],
    )
    .map_err(sql_error)?;
    session::state::prune_expired(db, now_ms)?;
    prune_idle(db, now_ms, idle)
}

fn prune_idle(db: &Connection, now_ms: i64, horizon: i64) -> Result<usize, ApplicationError> {
    let idle_cutoff = now_ms.saturating_sub(horizon);
    let retired = rows(
        db,
        "DELETE FROM sessions WHERE is_pinned = 0 AND updated_at_ms <= ?1
        AND NOT EXISTS (SELECT 1 FROM turn_reservations AS t
            WHERE t.session_pk = sessions.session_pk AND t.scorer_owner IS NOT NULL)
        RETURNING harness_id, host_session_id",
        [idle_cutoff],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    for (harness, host) in &retired {
        db.execute(
            "INSERT OR IGNORE INTO retired_sessions VALUES (?1, ?2)",
            params![harness, host],
        )
        .map_err(sql_error)?;
    }
    if !retired.is_empty() {
        feed::event(
            db,
            None,
            "sessions_pruned",
            &serde_json::json!({"count": retired.len()}),
            u64::try_from(now_ms).unwrap_or(0),
        )?;
    }
    Ok(retired.len())
}
