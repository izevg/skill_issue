use rusqlite::Connection;
use skill_issue_application::{
    ApplicationError,
    ports::{
        LoadStageCommit, LoadStageOutcome, LoadTerminalCommit, NativeReadCommit, RuntimeTelemetry,
    },
};
use skill_issue_domain::session::{
    BindingStatus, DeliveryChannel, EventReceipt, NativeReadReport, SessionRef, SessionRegistry,
    SkillKey, TerminalPayload, TerminalReport, TransitionOutcome,
};

use super::{catalog, event, pk, rows, sql_error, state};
use crate::sqlite_store::feed::telemetry;

struct OverdueRow {
    session_pk: String,
    key: SkillKey,
    invocation_id: u64,
    channel: DeliveryChannel,
}

fn parse_channel(raw: &str) -> Result<DeliveryChannel, ApplicationError> {
    match raw {
        "mcp" => Ok(DeliveryChannel::Mcp),
        "cli" => Ok(DeliveryChannel::Cli),
        "native_read" => Ok(DeliveryChannel::Native),
        _ => Err(ApplicationError::StoreCorrupt(
            "Invalid persisted pending load channel".into(),
        )),
    }
}

pub(in crate::sqlite_store) fn has_overdue_load(
    db: &Connection,
    target: &SessionRef,
    now_ms: i64,
) -> Result<bool, ApplicationError> {
    db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM session_skill_states
            WHERE session_pk = ?1 AND context_generation = ?2
              AND delivery_state = 'load_requested'
              AND pending_deadline_ms < ?3
        )",
        rusqlite::params![pk(&target.key), target.generation, now_ms],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

pub(in crate::sqlite_store) fn expire_overdue_loads(
    db: &Connection,
    target: Option<&SessionRef>,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    let target_pk = target.map(|reference| pk(&reference.key));
    let overdue = load_overdue_rows(db, target_pk.as_deref(), now_ms)?;
    if overdue.is_empty() {
        return Ok(());
    }
    let mut reg = state::selected_registry(db, target_pk.as_deref())?;
    let mut touched = Vec::new();
    for item in overdue {
        let Some(session_ref) = reg
            .sessions
            .values()
            .find(|s| pk(&s.session_ref().key) == item.session_pk)
            .map(|s| s.session_ref().clone())
        else {
            continue;
        };
        let report = TerminalReport {
            target: &session_ref,
            key: &item.key,
            invocation_id: item.invocation_id,
            channel: item.channel,
            payload: TerminalPayload::TimedOut { sampled_ms: now_ms },
            native_witness: None,
        };
        if reg.apply_load_terminal(report, now_ms, now_ms) == TransitionOutcome::Applied {
            touched.push(session_ref);
        }
    }
    for session_ref in touched {
        save(db, &reg, &session_ref, now_ms)?;
    }
    Ok(())
}

fn load_overdue_rows(
    db: &Connection,
    target_pk: Option<&str>,
    now_ms: i64,
) -> Result<Vec<OverdueRow>, ApplicationError> {
    let raw = rows(
        db,
        "SELECT session_pk, scope_root_id, skill_id, content_fingerprint,
                last_invocation_id, pending_channel
         FROM session_skill_states
         WHERE delivery_state = 'load_requested'
           AND pending_deadline_ms < ?1
           AND (?2 IS NULL OR session_pk = ?2)",
        rusqlite::params![now_ms, target_pk],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        },
    )?;
    raw.into_iter()
        .map(
            |(session_pk, scope_root_id, skill_id, version_hash, inv, chan)| {
                let invocation_id = inv.parse::<u64>().map_err(|_| {
                    ApplicationError::StoreCorrupt("Invalid pending invocation id".into())
                })?;
                Ok(OverdueRow {
                    session_pk,
                    key: SkillKey::new(scope_root_id, skill_id, version_hash),
                    invocation_id,
                    channel: parse_channel(&chan)?,
                })
            },
        )
        .collect()
}

fn precheck_stage(
    reg: &skill_issue_domain::session::SessionRegistry,
    commit: &LoadStageCommit,
) -> Option<LoadStageOutcome> {
    let Some(session) = reg
        .sessions
        .get(&commit.session.key)
        .filter(|s| s.session_ref() == &commit.session)
    else {
        return Some(LoadStageOutcome::StaleScope);
    };
    let receipt = EventReceipt::RequestLoad {
        generation: commit.session.generation,
        invocation_id: commit.slot.invocation_id,
    };
    if reg
        .receipts
        .contains_key(&(commit.session.key.clone(), receipt))
    {
        return Some(LoadStageOutcome::DuplicateReceipt);
    }
    let binding = session
        .bindings
        .get(&commit.key.slot_id())
        .filter(|binding| binding.key == commit.key);
    match binding.map(|binding| &binding.status) {
        Some(BindingStatus::Delivered) => Some(LoadStageOutcome::AlreadyDelivered),
        Some(BindingStatus::LoadPending(_)) => Some(LoadStageOutcome::PendingConflict),
        _ => None,
    }
}

pub(in crate::sqlite_store) fn stage_load(
    db: &Connection,
    commit: &LoadStageCommit,
    now_ms: i64,
) -> Result<LoadStageOutcome, ApplicationError> {
    expire_overdue_loads(db, Some(&commit.session), now_ms)?;
    let mut reg = state::selected_registry(db, Some(&pk(&commit.session.key)))?;
    if !matches_catalog(db, commit)? {
        return Ok(
            if reg
                .sessions
                .get(&commit.session.key)
                .is_some_and(|s| s.session_ref() == &commit.session)
            {
                LoadStageOutcome::CatalogMismatch
            } else {
                LoadStageOutcome::StaleScope
            },
        );
    }
    if let Some(early) = precheck_stage(&reg, commit) {
        return Ok(early);
    }
    let outcome = reg.request_load(
        &commit.session,
        &commit.key,
        commit.slot.clone(),
        commit.event_ts_ms,
        now_ms,
    );
    if outcome != TransitionOutcome::Applied {
        return Ok(LoadStageOutcome::CatalogMismatch);
    }
    save(db, &reg, &commit.session, now_ms)?;
    Ok(LoadStageOutcome::Staged)
}

fn matches_catalog(db: &Connection, commit: &LoadStageCommit) -> Result<bool, ApplicationError> {
    let best = catalog::record(db, &commit.session.scope.project_root, &commit.key.skill_id)?;
    let matching = best.is_some_and(|row| {
        row.available
            && row.key == commit.key
            && row.rel_path == commit.rel_path
            && row.resources == commit.resources
            && row.digest == commit.slot.expected_digest
            && row.bytes == commit.slot.expected_bytes
    });
    Ok(matching && catalog::root(db, &commit.key.scope_root_id)?.as_ref() == Some(&commit.root))
}

pub(in crate::sqlite_store) fn terminal(
    db: &Connection,
    commit: &LoadTerminalCommit,
    now_ms: i64,
) -> Result<TransitionOutcome, ApplicationError> {
    if !matches!(commit.payload, TerminalPayload::TimedOut { .. }) {
        expire_overdue_loads(db, Some(&commit.session), now_ms)?;
    }
    let mut reg = state::selected_registry(db, Some(&pk(&commit.session.key)))?;
    let report = TerminalReport {
        target: &commit.session,
        key: &commit.key,
        invocation_id: commit.invocation_id,
        channel: commit.channel,
        payload: commit.payload.clone(),
        native_witness: commit.native_witness.as_ref(),
    };
    let outcome = reg.apply_load_terminal(report, commit.event_ts_ms, now_ms);
    if outcome == TransitionOutcome::Applied {
        save(db, &reg, &commit.session, now_ms)?;
        if let TerminalPayload::FullSuccess { bytes, .. } = commit.payload {
            record_loaded(db, &commit.session, bytes, now_ms)?;
        }
    }
    Ok(outcome)
}

pub(in crate::sqlite_store) fn native_read(
    db: &Connection,
    commit: &NativeReadCommit,
    now_ms: i64,
) -> Result<TransitionOutcome, ApplicationError> {
    let mut reg = state::selected_registry(db, Some(&pk(&commit.session.key)))?;
    let best = catalog::record(db, &commit.session.scope.project_root, &commit.key.skill_id)?;
    if best.is_none_or(|row| row.key != commit.key) {
        return Ok(TransitionOutcome::NoOp);
    }
    let outcome = reg.apply_native_read(NativeReadReport {
        target: &commit.session,
        key: &commit.key,
        witness: &commit.witness,
        receipt_ts_ms: commit.receipt_ts_ms,
        event_ts_ms: commit.event_ts_ms,
        now_ms,
    });
    if outcome == TransitionOutcome::Applied {
        save(db, &reg, &commit.session, now_ms)?;
        record_loaded(db, &commit.session, commit.witness.utf8_bytes(), now_ms)?;
    }
    Ok(outcome)
}

fn record_loaded(
    db: &Connection,
    target: &SessionRef,
    bytes: u64,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    telemetry::write(
        db,
        Some(target),
        RuntimeTelemetry::LoadedSkill {
            tokens_est: bytes.div_ceil(4),
        },
        now_ms,
    )
}

fn save(
    db: &Connection,
    reg: &SessionRegistry,
    target: &SessionRef,
    at: i64,
) -> Result<(), ApplicationError> {
    let session = reg
        .sessions
        .get(&target.key)
        .ok_or_else(|| ApplicationError::StoreCorrupt("Missing committed load session".into()))?;
    state::save_state(db, session, at)?;
    state::save_bindings(db, session, u64::try_from(at).unwrap_or(0))?;
    state::save_receipts(db, reg, &target.key)?;
    state::save_native_origins(db, reg, &target.key)?;
    event(db, target, "skill_state_changed", at)
}
