use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use skill_issue_application::ApplicationError;
use skill_issue_domain::{
    governor::{TouchFocus, TouchSet, touch_set::observe_touch},
    session::{SessionRef, SessionState},
};

use super::{encode, sql_error};

#[derive(Deserialize, Serialize)]
enum FocusEvent {
    Touch { strong: u64, weak: u64, at: u64 },
}

pub(super) fn restore(
    db: &Connection,
    id: &str,
    target: &SessionRef,
) -> Result<SessionState, ApplicationError> {
    let mut state = SessionState::new(target.clone())?;
    state.restore_touch_focus(touch_projection(db, id)?);
    Ok(state)
}

pub(in crate::sqlite_store::session) fn touch_projection(
    db: &Connection,
    id: &str,
) -> Result<TouchFocus, ApplicationError> {
    db.query_row(
        "SELECT touch_strong_mask, touch_weak_mask, touch_covered_mask, touch_revision, touch_expires_ms
         FROM sessions WHERE session_pk = ?1",
        [id],
        |row| {
            Ok(TouchFocus {
                pending: TouchSet {
                    strong: row.get::<_, i64>(0)? as u64,
                    weak: row.get::<_, i64>(1)? as u64,
                },
                covered: row.get::<_, i64>(2)? as u64,
                revision: row.get(3)?,
                expires_ms: row.get(4)?,
            })
        },
    )
    .map_err(sql_error)
}

pub(in crate::sqlite_store::session) fn save_focus(
    db: &Connection,
    id: &str,
    focus: TouchFocus,
) -> Result<(), ApplicationError> {
    db.execute(
        "UPDATE sessions SET touch_strong_mask = ?2, touch_weak_mask = ?3, touch_covered_mask = ?4,
         touch_revision = ?5, touch_expires_ms = ?6 WHERE session_pk = ?1",
        params![
            id,
            focus.pending.strong as i64,
            focus.pending.weak as i64,
            focus.covered as i64,
            focus.revision,
            focus.expires_ms
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(in crate::sqlite_store::session) fn record_touch(
    db: &Connection,
    id: &str,
    touch: TouchSet,
    at: u64,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    let previous = touch_projection(db, id)?;
    let next = observe_touch(previous, touch, at);
    if next.expires_ms != previous.expires_ms {
        db.execute("DELETE FROM touch_history WHERE session_pk = ?1", [id])
            .map_err(sql_error)?;
    }
    if next != previous {
        db.execute(
            "INSERT INTO touch_history (session_pk, event_json) VALUES (?1, ?2)",
            params![
                id,
                encode(&FocusEvent::Touch {
                    strong: touch.strong,
                    weak: touch.weak,
                    at,
                })?
            ],
        )
        .map_err(sql_error)?;
        save_focus(db, id, next)?;
    }
    db.execute(
        "UPDATE sessions SET updated_at_ms = MAX(updated_at_ms, ?2) WHERE session_pk = ?1",
        params![id, now_ms],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(in crate::sqlite_store::session) fn prune_expired(
    db: &Connection,
    now: i64,
) -> Result<(), ApplicationError> {
    db.execute(
        "DELETE FROM touch_history WHERE session_pk IN (
            SELECT session_pk FROM sessions WHERE touch_expires_ms > 0 AND touch_expires_ms <= ?1
        )",
        [now],
    )
    .map_err(sql_error)?;
    db.execute(
        "UPDATE sessions SET touch_revision = touch_revision + (touch_strong_mask != 0 OR touch_weak_mask != 0),
         touch_strong_mask = 0, touch_weak_mask = 0, touch_expires_ms = 0
         WHERE touch_expires_ms > 0 AND touch_expires_ms <= ?1",
        [now],
    )
    .map_err(sql_error)?;
    Ok(())
}
