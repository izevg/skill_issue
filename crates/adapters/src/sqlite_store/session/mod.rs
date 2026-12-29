mod delivery;
mod state;
mod topic;
mod turn;

use rusqlite::{Connection, OptionalExtension, params};
use skill_issue_application::{
    ApplicationError,
    ports::{BindingSnapshot, LifecycleCommitOutcome, LifecycleTransition, SessionSnapshot},
};
use skill_issue_domain::session::{SessionKey, SessionRef, SessionRegistry, TransitionOutcome};

use super::{catalog, decode, encode, feed, rows, sql_error};
use crate::digest::sha256_hex;

pub(super) use delivery::{native_read, stage_load, terminal};
pub(super) use state::{registry, save_bindings};
pub(super) use topic::{load_debounce, mark_debounce, save_debounce, touch};
pub(super) use turn::{finish, reserve, score, skip};

pub(super) fn opaque_pk(scope_id: &str) -> String {
    sha256_hex(scope_id.as_bytes())
}

fn pk(key: &SessionKey) -> String {
    opaque_pk(&format!("{:?}:{:?}", key.harness, key.host))
}

fn live(reg: &SessionRegistry, target: &SessionRef) -> bool {
    reg.sessions
        .get(&target.key)
        .is_some_and(|state| state.session_ref() == target)
}

pub(super) fn snapshot(
    db: &Connection,
    target: &SessionRef,
    now_ms: u64,
) -> Result<Option<SessionSnapshot>, ApplicationError> {
    let reg = state::selected_registry(db, Some(&pk(&target.key)))?;
    let Some(state) = reg
        .sessions
        .get(&target.key)
        .filter(|state| state.session_ref() == target)
    else {
        return Ok(None);
    };
    let focus = state::touch_projection(db, &pk(&target.key))?;
    let (anchor, reset_pending) = topic::read(db, &pk(&target.key))?;
    let bindings = state
        .bindings
        .values()
        .map(|binding| BindingSnapshot {
            key: binding.key.clone(),
            status: binding.status.clone(),
            delivered_via: binding.delivered_via,
            score: binding.score,
            last_recommended_turn: binding.last_recommended_turn,
            reentry_armed: binding.reentry_armed,
        })
        .collect();
    let focus_is_live = !focus.is_expired_at(now_ms);
    Ok(Some(SessionSnapshot {
        session: target.clone(),
        catalog_revision: reg.catalog.revision,
        last_applied_turn_seq: state.last_applied_turn_seq,
        focus: reg.snapshot_focus(target, now_ms),
        has_material_delta: focus_is_live && focus.has_material_delta(),
        weak_touch_mask: if focus_is_live { focus.pending.weak } else { 0 },
        anchor,
        reset_pending,
        bindings,
    }))
}

fn lifecycle_identity(
    event: &LifecycleTransition,
) -> Result<(String, String, &SessionRef, i64), ApplicationError> {
    let (kind, target, source, at, parent) = match event {
        LifecycleTransition::Start(meta) => (
            "start",
            &meta.session,
            meta.source_id.clone(),
            meta.event_ts_ms,
            None,
        ),
        LifecycleTransition::Compact { meta, expected_gen } => (
            "compact",
            &meta.session,
            encode(&(&meta.source_id, expected_gen))?,
            meta.event_ts_ms,
            None,
        ),
        LifecycleTransition::Fork {
            parent,
            child,
            event_ts_ms,
        } => ("fork", child, pk(&parent.key), *event_ts_ms, Some(parent)),
        LifecycleTransition::Retire(meta) => (
            "retire",
            &meta.session,
            meta.source_id.clone(),
            meta.event_ts_ms,
            None,
        ),
    };
    let key = encode(&(kind, pk(&target.key), target.generation, source))?;
    let scope = (&target.scope.project_root, &target.scope.worktree_id);
    let parent = parent.map(|reference| {
        (
            reference.generation,
            &reference.scope.project_root,
            &reference.scope.worktree_id,
        )
    });
    let occurrence = encode(&(scope, at, parent))?;
    Ok((key, occurrence, target, at))
}

pub(super) fn lifecycle(
    db: &Connection,
    event: &LifecycleTransition,
) -> Result<LifecycleCommitOutcome, ApplicationError> {
    let (key, occurrence, target, at) = lifecycle_identity(event)?;
    let already = db
        .query_row(
            "SELECT occurrence FROM lifecycle_receipts WHERE event_key = ?1",
            [&key],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(sql_error)?;
    if let Some(stored) = already {
        return Ok(if occurrence == stored {
            LifecycleCommitOutcome::CommittedReplay
        } else {
            LifecycleCommitOutcome::Rejected
        });
    }
    let mut registry = state::registry(db)?;
    if event.apply_to(&mut registry)? != TransitionOutcome::Applied {
        return Ok(LifecycleCommitOutcome::Rejected);
    }
    save_lifecycle(db, &registry, event, target, at)?;
    db.execute(
        "INSERT INTO lifecycle_receipts VALUES (?1, ?2)",
        params![key, occurrence],
    )
    .map_err(sql_error)?;
    let current = registry
        .sessions
        .get(&target.key)
        .map_or(target, |state| state.session_ref());
    self::event(db, current, "session_changed", at).map(|()| LifecycleCommitOutcome::Applied)
}

fn save_lifecycle(
    db: &Connection,
    registry: &SessionRegistry,
    event: &LifecycleTransition,
    target: &SessionRef,
    at: i64,
) -> Result<(), ApplicationError> {
    if let Some(current) = registry.sessions.get(&target.key) {
        state::save_state(db, current, at)?;
        state::save_bindings(db, current, u64::try_from(at).unwrap_or(0))?;
        state::save_receipts(db, registry, &target.key)?;
    } else {
        state::retire(db, &target.key)?;
    }
    match event {
        LifecycleTransition::Compact { .. } => compact(db, &pk(&target.key)),
        LifecycleTransition::Fork { parent, .. } => state::save_receipts(db, registry, &parent.key),
        _ => Ok(()),
    }
}

fn compact(db: &Connection, id: &str) -> Result<(), ApplicationError> {
    db.execute("DELETE FROM turn_reservations WHERE session_pk = ?1", [id])
        .map_err(sql_error)?;
    db.execute("DELETE FROM touch_history WHERE session_pk = ?1", [id])
        .map_err(sql_error)?;
    db.execute("DELETE FROM native_origins WHERE session_pk = ?1", [id])
        .map_err(sql_error)?;
    topic::reset(db, id)
}

fn event(
    db: &Connection,
    target: &SessionRef,
    kind: &str,
    now: i64,
) -> Result<(), ApplicationError> {
    feed::event(
        db,
        Some(&pk(&target.key)),
        kind,
        &serde_json::json!({"generation": target.generation}),
        u64::try_from(now).unwrap_or(0),
    )
}

pub(super) fn prune(db: &Connection, now_ms: i64) -> Result<usize, ApplicationError> {
    let cut = now_ms.saturating_sub(skill_issue_domain::session::PRUNE_HORIZON_MS);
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
        [now_ms.saturating_sub(14 * 86_400_000)],
    )
    .map_err(sql_error)?;
    state::prune_expired(db, now_ms)?;
    prune_idle(db, now_ms)
}

fn prune_idle(db: &Connection, now_ms: i64) -> Result<usize, ApplicationError> {
    let idle_cutoff = now_ms.saturating_sub(30 * 86_400_000);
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
            "INSERT INTO retired_sessions VALUES (?1, ?2)",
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
