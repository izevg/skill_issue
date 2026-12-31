mod wire;

use rusqlite::{Connection, OptionalExtension, params};
use skill_issue_application::{
    ApplicationError,
    ports::{DebounceMark, PostDebitRequest, SemanticAnchor},
};
use skill_issue_domain::{
    governor::{InvocationProfile, SkipReason, TouchSet},
    session::{PRUNE_HORIZON_MS, SessionRef, valid_event_time},
};

use super::{decode, encode, event, pk, sql_error, state};
use wire::Anchor;

pub(super) fn read(
    db: &Connection,
    id: &str,
) -> Result<(Option<SemanticAnchor>, bool), ApplicationError> {
    let (anchor, reset) = db
        .query_row(
            "SELECT semantic_anchor_json, topic_reset_pending FROM sessions WHERE session_pk = ?1",
            [id],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get(1)?)),
        )
        .map_err(sql_error)?;
    Ok((
        anchor
            .as_deref()
            .map(decode::<Anchor>)
            .transpose()?
            .map(|a| a.0),
        reset,
    ))
}

pub(super) fn update(
    db: &Connection,
    id: &str,
    effect: Change<'_>,
) -> Result<(), ApplicationError> {
    let (old, reset) = read(db, id)?;
    let next = effect.anchor.cloned().or_else(|| {
        old.map(|mut anchor| {
            anchor.unresolved_substantive |= effect.invalidate;
            anchor
        })
    });
    let anchor = next.map(|a| encode(&Anchor(a))).transpose()?;
    let reset = (reset || effect.reset) && !effect.consumed;
    db.execute(
        "UPDATE sessions SET semantic_anchor_json = ?2, topic_reset_pending = ?3 WHERE session_pk = ?1",
        params![id, anchor, reset],
    )
    .map_err(sql_error)?;
    Ok(())
}

#[derive(Default)]
pub(super) struct Change<'a> {
    pub anchor: Option<&'a SemanticAnchor>,
    pub invalidate: bool,
    pub reset: bool,
    pub consumed: bool,
}

pub(super) fn reset(db: &Connection, id: &str) -> Result<(), ApplicationError> {
    db.execute(
        "UPDATE sessions SET semantic_anchor_json = NULL, topic_reset_pending = 1,
        last_admitted_batch_key = NULL, last_admitted_ms = -1, touch_strong_mask = 0,
        touch_weak_mask = 0, touch_covered_mask = 0, touch_revision = 0, touch_expires_ms = 0
        WHERE session_pk = ?1",
        [id],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn verify_scope(db: &Connection, target: &SessionRef) -> Result<Option<i64>, ApplicationError> {
    db.query_row(
        "SELECT watermark_ms FROM sessions WHERE session_pk = ?1
        AND project_key = ?2 AND worktree_path = ?3 AND context_generation = ?4",
        params![
            pk(&target.key),
            target.scope.project_root,
            target.scope.worktree_id,
            target.generation
        ],
        |row| row.get(0),
    )
    .optional()
    .map_err(sql_error)
}

pub(in crate::sqlite_store) fn mark_debounce(
    db: &Connection,
    req: &PostDebitRequest,
    now_ms: u64,
) -> Result<Option<SkipReason>, ApplicationError> {
    let Some((target, mark)) = &req.debounce else {
        return Ok(None);
    };
    if target.generation != mark.generation
        || mark.batch_digest.is_empty()
        || verify_scope(db, target)?.is_none()
    {
        return Ok(Some(SkipReason::Duplicate));
    }
    if within_debounce(db, req, &pk(&target.key), &mark.batch_digest, now_ms)? {
        return Ok(Some(SkipReason::Debounced));
    }
    Ok(None)
}

pub(in crate::sqlite_store) fn save_debounce(
    db: &Connection,
    req: &PostDebitRequest,
    now_ms: u64,
) -> Result<(), ApplicationError> {
    let Some((target, mark)) = &req.debounce else {
        return Ok(());
    };
    db.execute(
        "UPDATE sessions SET last_admitted_batch_key = ?2, last_admitted_ms = ?3
         WHERE session_pk = ?1",
        params![pk(&target.key), mark.batch_digest, now_ms],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(in crate::sqlite_store) fn load_debounce(
    db: &Connection,
    target: &SessionRef,
) -> Result<Option<DebounceMark>, ApplicationError> {
    let stored = db
        .query_row(
            "SELECT last_admitted_batch_key, last_admitted_ms FROM sessions WHERE session_pk = ?1
        AND project_key = ?2 AND worktree_path = ?3 AND context_generation = ?4
        AND last_admitted_batch_key IS NOT NULL AND last_admitted_ms >= 0",
            params![
                pk(&target.key),
                target.scope.project_root,
                target.scope.worktree_id,
                target.generation
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)),
        )
        .optional()
        .map_err(sql_error)?;
    Ok(stored.map(|(batch_digest, admitted_ms)| DebounceMark {
        generation: target.generation,
        batch_digest,
        admitted_ms,
    }))
}

fn within_debounce(
    db: &Connection,
    req: &PostDebitRequest,
    id: &str,
    key: &str,
    now_ms: u64,
) -> Result<bool, ApplicationError> {
    let config = req.grant.config;
    if config.profile != InvocationProfile::Adaptive || config.debounce_ms == 0 {
        return Ok(false);
    }
    let cutoff = i128::from(now_ms) - i128::from(config.debounce_ms);
    let cutoff = i64::try_from(cutoff).unwrap_or(i64::MIN);
    db.query_row(
        "SELECT COALESCE(last_admitted_batch_key = ?2 AND last_admitted_ms > ?3, 0)
         FROM sessions WHERE session_pk = ?1",
        params![id, key, cutoff],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn touch_admissible(
    db: &Connection,
    target: &SessionRef,
    tool_id: &str,
    touch: TouchSet,
    times: (i64, i64),
) -> Result<bool, ApplicationError> {
    let (event_ts_ms, now_ms) = times;
    if tool_id.is_empty() || touch.is_empty() || !valid_event_time(event_ts_ms, now_ms) {
        return Ok(false);
    }
    let floor = now_ms.saturating_sub(PRUNE_HORIZON_MS);
    Ok(verify_scope(db, target)?.is_some_and(|watermark| event_ts_ms > watermark.max(floor)))
}

pub(in crate::sqlite_store) fn touch(
    db: &Connection,
    target: &SessionRef,
    tool_id: &str,
    touch: TouchSet,
    at: u64,
    now_ms: i64,
) -> Result<bool, ApplicationError> {
    let event_ts_ms = i64::try_from(at)
        .map_err(|_| ApplicationError::InvalidArgs("Touch timestamp out of range".into()))?;
    if !touch_admissible(db, target, tool_id, touch, (event_ts_ms, now_ms))? {
        return Ok(false);
    }
    let id = pk(&target.key);
    let receipt = encode(&("workspace_touch", target.generation, tool_id))?;
    let inserted = db
        .execute(
            "INSERT OR IGNORE INTO processed_events VALUES (?1, ?2, 'workspace_touch', ?3)",
            params![id, receipt, event_ts_ms],
        )
        .map_err(sql_error)?;
    if inserted == 0 {
        return Ok(false);
    }
    state::record_touch(db, &id, touch, at, now_ms)?;
    event(db, target, "workspace_touched", now_ms).map(|()| true)
}
