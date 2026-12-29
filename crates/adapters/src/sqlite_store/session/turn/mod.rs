mod verdict;

use rusqlite::{Connection, params};
use skill_issue_application::{
    ApplicationError,
    ports::{
        FenceResult, PromptReservationOutcome, ReservePromptRequest, ScoredTurnCommit,
        SkippedTurnCommit,
    },
};
use skill_issue_domain::session::{ScoredTurn, SessionRef, SessionRegistry, TransitionOutcome};

use super::{event, live, pk, sql_error, state, topic};

pub(in crate::sqlite_store) fn reserve(
    db: &Connection,
    req: &ReservePromptRequest,
) -> Result<PromptReservationOutcome, ApplicationError> {
    let id = pk(&req.session.key);
    let mut reg = state::selected_registry(db, Some(&id))?;
    let reservation = (
        req.session.key.clone(),
        req.session.generation,
        req.prompt_id.clone(),
    );
    if req.owner_token.is_empty() || reg.reservations.contains_key(&reservation) {
        return Ok(PromptReservationOutcome::Duplicate);
    }
    let Some(seq) = reg.reserve_turn(
        &req.session,
        &req.prompt_id,
        &req.request_digest,
        req.event_ts_ms,
    ) else {
        return Ok(PromptReservationOutcome::Duplicate);
    };
    let busy: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM turn_reservations
        WHERE session_pk = ?1 AND context_generation = ?2 AND scorer_owner IS NOT NULL)",
            params![id, req.session.generation],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    let revision = reg.catalog.revision;
    let turn_key = format!("syn:{seq}:{}", req.request_digest);
    let owner = (!busy).then_some(req.owner_token.as_str());
    db.execute(
        "INSERT INTO turn_reservations (session_pk, context_generation, turn_key, turn_seq,
        prompt_event_id, event_ts_ms, request_sha256, scorer_owner, catalog_revision) VALUES
        (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            id,
            req.session.generation,
            turn_key,
            seq,
            req.prompt_id,
            req.event_ts_ms,
            req.request_digest,
            owner,
            revision
        ],
    )
    .map_err(sql_error)?;
    if busy {
        let commit = SkippedTurnCommit {
            session: req.session.clone(),
            prompt_id: req.prompt_id.clone(),
            turn_seq: seq,
            owner_token: String::new(),
            event_ts_ms: req.event_ts_ms,
            reason: skill_issue_domain::governor::SkipReason::InFlight,
            invalidate_anchor: req.substantive,
            reset_pending: req.substantive && req.reset_pending,
        };
        apply_skip(db, &mut reg, &commit)?;
        return Ok(PromptReservationOutcome::InFlight);
    }
    persist_session(db, &reg, &req.session, req.event_ts_ms).map(|_| {
        PromptReservationOutcome::Reserved {
            turn_seq: seq,
            owner_token: req.owner_token.clone(),
            catalog_revision: revision,
        }
    })
}

struct Owner<'a> {
    session: &'a SessionRef,
    prompt_id: &'a str,
    sequence: u64,
    token: &'a str,
    event_ms: i64,
}

impl Owner<'_> {
    fn owns(&self, db: &Connection, reg: &SessionRegistry) -> Result<bool, ApplicationError> {
        if !live(reg, self.session) {
            return Ok(false);
        }
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM turn_reservations WHERE session_pk = ?1
            AND context_generation = ?2 AND turn_seq = ?3 AND prompt_event_id = ?4
            AND scorer_owner = ?5 AND event_ts_ms = ?6)",
            params![
                pk(&self.session.key),
                self.session.generation,
                self.sequence,
                self.prompt_id,
                self.token,
                self.event_ms
            ],
            |row| row.get(0),
        )
        .map_err(sql_error)
    }
}

impl<'a> From<&'a SkippedTurnCommit> for Owner<'a> {
    fn from(commit: &'a SkippedTurnCommit) -> Self {
        Self {
            session: &commit.session,
            prompt_id: &commit.prompt_id,
            sequence: commit.turn_seq,
            token: &commit.owner_token,
            event_ms: commit.event_ts_ms,
        }
    }
}

pub(in crate::sqlite_store) fn finish(
    db: &Connection,
    commit: &SkippedTurnCommit,
) -> Result<(), ApplicationError> {
    skip(db, commit)?;
    db.execute(
        "UPDATE turn_reservations SET scorer_owner = NULL, finalized = 1
        WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3 AND prompt_event_id = ?4
        AND scorer_owner = ?5 AND event_ts_ms = ?6",
        params![
            pk(&commit.session.key),
            commit.session.generation,
            commit.turn_seq,
            commit.prompt_id,
            commit.owner_token,
            commit.event_ts_ms
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(in crate::sqlite_store) fn skip(
    db: &Connection,
    commit: &SkippedTurnCommit,
) -> Result<FenceResult<()>, ApplicationError> {
    let id = pk(&commit.session.key);
    let mut reg = state::selected_registry(db, Some(&id))?;
    if !Owner::from(commit).owns(db, &reg)? {
        return Ok(FenceResult::StaleFence);
    }
    apply_skip(db, &mut reg, commit)
}

fn apply_skip(
    db: &Connection,
    reg: &mut SessionRegistry,
    commit: &SkippedTurnCommit,
) -> Result<FenceResult<()>, ApplicationError> {
    let outcome = reg.apply_turn_skipped(
        &commit.session,
        &commit.prompt_id,
        commit.turn_seq,
        commit.event_ts_ms,
    );
    if outcome != TransitionOutcome::Applied {
        return Ok(FenceResult::StaleFence);
    }
    let id = pk(&commit.session.key);
    topic::update(
        db,
        &id,
        topic::Change {
            invalidate: commit.invalidate_anchor,
            reset: commit.reset_pending,
            ..Default::default()
        },
    )?;
    persist_session(db, reg, &commit.session, commit.event_ts_ms)?;
    verdict::skipped(db, commit)?;
    event(db, &commit.session, "turn_committed", commit.event_ts_ms)?;
    Ok(FenceResult::Accepted(()))
}

pub(in crate::sqlite_store) fn score(
    db: &Connection,
    commit: &ScoredTurnCommit,
) -> Result<FenceResult<()>, ApplicationError> {
    let id = pk(&commit.session.key);
    let mut reg = state::selected_registry(db, Some(&id))?;
    let owner = Owner {
        session: &commit.session,
        prompt_id: &commit.prompt_id,
        sequence: commit.turn_seq,
        token: &commit.owner_token,
        event_ms: commit.event_ts_ms,
    };
    if !owner.owns(db, &reg)? || !valid_anchor(commit) {
        return Ok(FenceResult::StaleFence);
    }
    let focus = commit
        .consume_focus
        .then_some(commit.focus.as_ref())
        .flatten();
    let scored = ScoredTurn {
        catalog_revision: commit.catalog_revision,
        observations: &commit.observations,
        final_list: &commit.final_list,
        focus,
        reset_covered: commit.reset_covered,
        required_exit_bps: commit.required_exit_bps,
    };
    let outcome = reg.apply_turn_scored(
        &commit.session,
        &commit.prompt_id,
        commit.turn_seq,
        scored,
        commit.event_ts_ms,
    );
    if outcome != TransitionOutcome::Applied {
        return Ok(FenceResult::StaleFence);
    }
    apply_score(db, &reg, commit, focus)?;
    Ok(FenceResult::Accepted(()))
}

fn valid_anchor(commit: &ScoredTurnCommit) -> bool {
    commit.new_anchor.as_ref().is_none_or(|anchor| {
        commit.consume_focus
            && anchor.generation == commit.session.generation
            && anchor.catalog_revision == commit.catalog_revision
            && anchor.policy_revision == commit.policy_revision
            && anchor.endpoint_key == commit.endpoint_key
    })
}

fn apply_score(
    db: &Connection,
    reg: &SessionRegistry,
    commit: &ScoredTurnCommit,
    focus: Option<&skill_issue_domain::session::FocusSnapshot>,
) -> Result<(), ApplicationError> {
    let id = pk(&commit.session.key);
    if let Some(focus) = focus {
        state::consume_focus(
            db,
            &id,
            &commit.session,
            focus,
            commit.event_ts_ms,
            commit.reset_covered,
        )?;
    }
    topic::update(
        db,
        &id,
        topic::Change {
            anchor: commit.new_anchor.as_ref(),
            invalidate: commit.invalidate_anchor,
            reset: commit.reset_pending,
            consumed: commit.consume_focus,
        },
    )?;
    let session = persist_session(db, reg, &commit.session, commit.event_ts_ms)?;
    state::save_bindings(db, session, u64::try_from(commit.event_ts_ms).unwrap_or(0))?;
    verdict::scored(db, session, commit)?;
    event(db, &commit.session, "turn_committed", commit.event_ts_ms)
}

fn persist_session<'a>(
    db: &Connection,
    reg: &'a SessionRegistry,
    target: &SessionRef,
    at: i64,
) -> Result<&'a skill_issue_domain::session::SessionState, ApplicationError> {
    let session = reg
        .sessions
        .get(&target.key)
        .ok_or_else(|| ApplicationError::StoreCorrupt("Missing committed turn session".into()))?;
    state::save_state(db, session, at)?;
    state::save_receipts(db, reg, &target.key)?;
    Ok(session)
}
