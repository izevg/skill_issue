mod delivery;
mod state;
mod topic;
mod turn;

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use skill_issue_application::{
    ApplicationError,
    ports::{BindingSnapshot, LifecycleCommitOutcome, LifecycleTransition, SessionSnapshot},
};
use skill_issue_domain::session::{
    PRUNE_HORIZON_MS, SESSION_RETIRE_TTL_MS, SessionKey, SessionRef, SessionRegistry,
    TransitionOutcome,
};

use super::{catalog, decode, encode, feed, rows, sql_error};
use crate::digest::sha256_hex;

pub(super) use delivery::{
    expire_overdue_loads, has_overdue_load, native_read, stage_load, terminal,
};
pub(super) use state::{registry, save_bindings, save_native_origins};
pub(super) use topic::{load_debounce, mark_debounce, save_debounce, touch};
pub(super) use turn::{claim_owner, fence_legacy_owners_v4, finish, reserve, score, skip};

pub(super) fn pk(key: &SessionKey) -> String {
    sha256_hex(&key.canonical_session_key_bytes())
}

fn live(reg: &SessionRegistry, target: &SessionRef) -> bool {
    reg.sessions
        .get(&target.key)
        .is_some_and(|state| state.session_ref() == target)
}

pub(super) fn recover(db: &Connection, now_ms: i64) -> Result<(), ApplicationError> {
    turn::reap_expired_owners(db, None, now_ms)?;
    delivery::expire_overdue_loads(db, None, now_ms)
}

fn pending_pk_updates(db: &Connection) -> Result<Vec<(String, String)>, ApplicationError> {
    let existing = rows(
        db,
        "SELECT session_pk, harness_id, host_session_id FROM sessions",
        [],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;
    let mut updates = Vec::new();
    for (old_pk, harness, host) in existing {
        let new_pk = pk(&state::decode_key(&harness, &host)?);
        if old_pk != new_pk {
            updates.push((old_pk, new_pk));
        }
    }
    Ok(updates)
}

pub(super) fn migrate_session_pks_v3(db: &Connection) -> Result<(), ApplicationError> {
    let updates = pending_pk_updates(db)?;
    if updates.is_empty() {
        return Ok(());
    }
    db.execute_batch("PRAGMA defer_foreign_keys = ON;")
        .map_err(sql_error)?;
    for (old_pk, new_pk) in &updates {
        rekey_session_tables(db, old_pk, new_pk)?;
    }
    Ok(())
}

fn legacy_pk(key: &SessionKey) -> String {
    sha256_hex(format!("{:?}:{:?}", key.harness, key.host).as_bytes())
}

fn insert_pk_mapping(
    map: &mut BTreeMap<String, String>,
    stored_pk: Option<String>,
    harness: &str,
    host: &str,
) -> Result<(), ApplicationError> {
    let key = state::decode_key(harness, host)?;
    let new_pk = pk(&key);
    let old_pk = legacy_pk(&key);
    if old_pk != new_pk {
        map.insert(old_pk, new_pk.clone());
    }
    if let Some(prev) = stored_pk
        && prev != new_pk
    {
        map.insert(prev, new_pk);
    }
    Ok(())
}

fn collect_live_pk_mappings(
    db: &Connection,
    map: &mut BTreeMap<String, String>,
) -> Result<(), ApplicationError> {
    let live_rows = rows(
        db,
        "SELECT session_pk, harness_id, host_session_id FROM sessions",
        [],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;
    for (stored_pk, harness, host) in live_rows {
        insert_pk_mapping(map, Some(stored_pk), &harness, &host)?;
    }
    Ok(())
}

fn build_v4_pk_map(db: &Connection) -> Result<BTreeMap<String, String>, ApplicationError> {
    let mut map = BTreeMap::new();
    collect_live_pk_mappings(db, &mut map)?;
    let retired_rows = rows(
        db,
        "SELECT harness_id, host_session_id FROM retired_sessions",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    for (harness, host) in retired_rows {
        insert_pk_mapping(&mut map, None, &harness, &host)?;
    }
    Ok(map)
}

pub(super) fn rekey_lifecycle_receipts_v4(db: &Connection) -> Result<(), ApplicationError> {
    let pk_map = build_v4_pk_map(db)?;
    if pk_map.is_empty() {
        return Ok(());
    }
    let receipts = rows(db, "SELECT event_key FROM lifecycle_receipts", [], |row| {
        row.get::<_, String>(0)
    })?;
    for old_key in receipts {
        let (kind, target_pk, generation, source): (String, String, u64, String) =
            decode(&old_key)?;
        let new_target = pk_map.get(&target_pk).cloned().unwrap_or(target_pk);
        let new_source = if kind == "fork" {
            pk_map.get(&source).cloned().unwrap_or(source)
        } else {
            source
        };
        let new_key = encode(&(kind, new_target, generation, new_source))?;
        if new_key != old_key {
            db.execute(
                "UPDATE lifecycle_receipts SET event_key = ?2 WHERE event_key = ?1",
                params![old_key, new_key],
            )
            .map_err(sql_error)?;
        }
    }
    Ok(())
}

fn rekey_session_tables(
    db: &Connection,
    old_pk: &str,
    new_pk: &str,
) -> Result<(), ApplicationError> {
    const STATEMENTS: &[&str] = &[
        "UPDATE sessions SET session_pk = ?2 WHERE session_pk = ?1",
        "UPDATE sessions SET parent_session_pk = ?2 WHERE parent_session_pk = ?1",
        "UPDATE session_skill_states SET session_pk = ?2 WHERE session_pk = ?1",
        "UPDATE verdict_ledger SET session_pk = ?2 WHERE session_pk = ?1",
        "UPDATE turn_reservations SET session_pk = ?2 WHERE session_pk = ?1",
        "UPDATE processed_events SET session_pk = ?2 WHERE session_pk = ?1",
        "UPDATE native_origins SET session_pk = ?2 WHERE session_pk = ?1",
        "UPDATE state_events SET session_pk = ?2 WHERE session_pk = ?1",
        "UPDATE telemetry_events SET session_pk = ?2 WHERE session_pk = ?1",
    ];
    for sql in STATEMENTS {
        db.execute(sql, params![old_pk, new_pk])
            .map_err(sql_error)?;
    }
    Ok(())
}

pub(super) fn snapshot(
    db: &Connection,
    target: &SessionRef,
    now_ms: u64,
) -> Result<Option<SessionSnapshot>, ApplicationError> {
    let reg = state::selected_registry(db, Some(&pk(&target.key)))?;
    snapshot_from_registry(db, &reg, target, now_ms)
}

pub(super) fn snapshot_from_registry(
    db: &Connection,
    reg: &SessionRegistry,
    target: &SessionRef,
    now_ms: u64,
) -> Result<Option<SessionSnapshot>, ApplicationError> {
    let Some(state) = reg
        .sessions
        .get(&target.key)
        .filter(|state| state.session_ref() == target)
    else {
        return Ok(None);
    };
    let focus = state.touch_focus();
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
    now_ms: i64,
) -> Result<LifecycleCommitOutcome, ApplicationError> {
    let (key, occurrence, target, _at) = lifecycle_identity(event)?;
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
    if event.apply_to(&mut registry, now_ms)? != TransitionOutcome::Applied {
        return Ok(LifecycleCommitOutcome::Rejected);
    }
    save_lifecycle(db, &registry, event, target, now_ms)?;
    db.execute(
        "INSERT INTO lifecycle_receipts VALUES (?1, ?2)",
        params![key, occurrence],
    )
    .map_err(sql_error)?;
    let current = registry
        .sessions
        .get(&target.key)
        .map_or(target, |state| state.session_ref());
    self::event(db, current, "session_changed", now_ms).map(|()| LifecycleCommitOutcome::Applied)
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
    recover(db, now_ms)?;
    let cut = now_ms.saturating_sub(PRUNE_HORIZON_MS);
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
    let idle_cutoff = now_ms.saturating_sub(SESSION_RETIRE_TTL_MS);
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
