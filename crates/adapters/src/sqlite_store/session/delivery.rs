use rusqlite::Connection;
use skill_issue_application::{
    ApplicationError,
    ports::{LoadStageCommit, LoadStageOutcome, LoadTerminalCommit, NativeReadCommit},
};
use skill_issue_domain::session::{
    BindingStatus, EventReceipt, SessionRef, SessionRegistry, TerminalReport, TransitionOutcome,
};

use super::{catalog, event, pk, state};

pub(in crate::sqlite_store) fn stage_load(
    db: &Connection,
    commit: &LoadStageCommit,
) -> Result<LoadStageOutcome, ApplicationError> {
    let mut reg = state::selected_registry(db, Some(&pk(&commit.session.key)))?;
    let Some(session) = reg
        .sessions
        .get(&commit.session.key)
        .filter(|s| s.session_ref() == &commit.session)
    else {
        return Ok(LoadStageOutcome::StaleScope);
    };
    if !matches_catalog(db, commit)? {
        return Ok(LoadStageOutcome::CatalogMismatch);
    }
    let receipt = EventReceipt::RequestLoad {
        generation: commit.session.generation,
        invocation_id: commit.slot.invocation_id,
    };
    if reg
        .receipts
        .contains_key(&(commit.session.key.clone(), receipt))
    {
        return Ok(LoadStageOutcome::DuplicateReceipt);
    }
    let binding = session
        .bindings
        .get(&commit.key.slot_id())
        .filter(|binding| binding.key == commit.key);
    match binding.map(|binding| &binding.status) {
        Some(BindingStatus::Delivered) => return Ok(LoadStageOutcome::AlreadyDelivered),
        Some(BindingStatus::LoadPending(_)) => return Ok(LoadStageOutcome::PendingConflict),
        _ => {}
    }
    let outcome = reg.request_load(
        &commit.session,
        &commit.key,
        commit.slot.clone(),
        commit.event_ts_ms,
    );
    if outcome != TransitionOutcome::Applied {
        return Ok(LoadStageOutcome::CatalogMismatch);
    }
    save(db, &reg, &commit.session, commit.event_ts_ms)?;
    Ok(LoadStageOutcome::Staged)
}

fn matches_catalog(db: &Connection, commit: &LoadStageCommit) -> Result<bool, ApplicationError> {
    let best = catalog::record(db, &commit.session.scope.project_root, &commit.key.skill_id)?;
    let matching = best.is_some_and(|row| {
        row.key == commit.key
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
) -> Result<TransitionOutcome, ApplicationError> {
    let mut reg = state::selected_registry(db, Some(&pk(&commit.session.key)))?;
    let report = TerminalReport {
        target: &commit.session,
        key: &commit.key,
        invocation_id: commit.invocation_id,
        channel: commit.channel,
        payload: commit.payload.clone(),
        native_witness: commit.native_witness.as_ref(),
    };
    let outcome = reg.apply_load_terminal(report, commit.event_ts_ms);
    if outcome == TransitionOutcome::Applied {
        save(db, &reg, &commit.session, commit.event_ts_ms)?;
    }
    Ok(outcome)
}

pub(in crate::sqlite_store) fn native_read(
    db: &Connection,
    commit: &NativeReadCommit,
) -> Result<TransitionOutcome, ApplicationError> {
    let mut reg = state::selected_registry(db, Some(&pk(&commit.session.key)))?;
    let best = catalog::record(db, &commit.session.scope.project_root, &commit.key.skill_id)?;
    if best.is_none_or(|row| row.key != commit.key || !row.available) {
        return Ok(TransitionOutcome::NoOp);
    }
    let outcome = reg.apply_native_read(
        &commit.session,
        &commit.key,
        &commit.witness,
        commit.receipt_ts_ms,
        commit.event_ts_ms,
    );
    if outcome == TransitionOutcome::Applied {
        save(db, &reg, &commit.session, commit.event_ts_ms)?;
    }
    Ok(outcome)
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
