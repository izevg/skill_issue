mod reap;
mod verdict;

use rusqlite::{Connection, params};
use skill_issue_application::{
    ApplicationError,
    ports::{
        ClaimPromptOwnerRequest, FenceResult, PromptOwnerOutcome, PromptReservationOutcome,
        ReservePromptRequest, ScoredTurnCommit, SkippedTurnCommit,
    },
};
use skill_issue_domain::{
    governor::SkipReason,
    identity::host_turn_key,
    session::{
        CommittedTurnDecision, ScoredTurn, ScoredTurnOutcome, SessionRef, SessionRegistry,
        TransitionOutcome,
    },
};

use super::{event, live, pk, rows, sql_error, state, topic};
pub(super) use reap::reap_expired_owners;
use reap::reservation_conflicts;

fn resolve_host_key(req: &ReservePromptRequest) -> Option<Option<String>> {
    if req.owner_token.is_empty() || req.prompt_id.is_empty() {
        return None;
    }
    match req.host_turn_id.as_deref() {
        Some(raw) => host_turn_key(raw).map(Some),
        None => Some(None),
    }
}

pub(in crate::sqlite_store) fn reserve(
    db: &Connection,
    req: &ReservePromptRequest,
    now_ms: i64,
) -> Result<PromptReservationOutcome, ApplicationError> {
    let id = pk(&req.session.key);
    reap_expired_owners(db, Some(&id), now_ms)?;
    let Some(host_key) = resolve_host_key(req) else {
        return Ok(PromptReservationOutcome::Duplicate);
    };
    if reservation_conflicts(db, &id, req, host_key.as_deref())? {
        return Ok(PromptReservationOutcome::Duplicate);
    }
    let mut reg = state::selected_registry(db, Some(&id))?;
    let Some(seq) = reg.reserve_turn(
        &req.session,
        &req.prompt_id,
        &req.request_digest,
        req.event_ts_ms,
        now_ms,
    ) else {
        return Ok(PromptReservationOutcome::Duplicate);
    };
    let revision = reg.catalog.revision;
    let turn_key = host_key.unwrap_or_else(|| format!("syn:{seq}:{}", req.request_digest));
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
    persist_session(db, &reg, &req.session, now_ms).map(|_| PromptReservationOutcome::Reserved {
        turn_seq: seq,
        owner_token: req.owner_token.clone(),
        catalog_revision: revision,
    })
}

pub(in crate::sqlite_store) fn claim_owner(
    db: &Connection,
    req: &ClaimPromptOwnerRequest,
    now_ms: i64,
) -> Result<PromptOwnerOutcome, ApplicationError> {
    let id = pk(&req.session.key);
    reap_expired_owners(db, Some(&id), now_ms)?;
    let mut reg = state::selected_registry(db, Some(&id))?;
    if !can_claim_owner(db, &reg, &id, req)? {
        return Ok(PromptOwnerOutcome::StaleFence);
    }
    let busy: bool = db
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM turn_reservations
                WHERE session_pk = ?1 AND context_generation = ?2 AND scorer_owner IS NOT NULL
            )",
            params![id, req.session.generation],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if busy {
        let commit = SkippedTurnCommit {
            session: req.session.clone(),
            prompt_id: req.prompt_id.clone(),
            turn_seq: req.turn_seq,
            owner_token: None,
            event_ts_ms: req.event_ts_ms,
            reason: SkipReason::InFlight,
            invalidate_anchor: req.substantive,
            reset_pending: req.substantive && req.reset_pending,
        };
        apply_skip(db, &mut reg, &commit, now_ms)?;
        return Ok(PromptOwnerOutcome::InFlight);
    }
    let lease = i64::try_from(req.owner_lease_ms).unwrap_or(i64::MAX);
    let expires_ms = now_ms.saturating_add(lease);
    db.execute(
        "UPDATE turn_reservations
         SET scorer_owner = ?5, owner_expires_ms = ?6
         WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3
           AND prompt_event_id = ?4 AND finalized = 0 AND scorer_owner IS NULL",
        params![
            id,
            req.session.generation,
            req.turn_seq,
            req.prompt_id,
            req.owner_token,
            expires_ms
        ],
    )
    .map_err(sql_error)?;
    Ok(PromptOwnerOutcome::Claimed)
}

fn can_claim_owner(
    db: &Connection,
    reg: &SessionRegistry,
    id: &str,
    req: &ClaimPromptOwnerRequest,
) -> Result<bool, ApplicationError> {
    let Some(session) = reg
        .sessions
        .get(&req.session.key)
        .filter(|s| s.session_ref() == &req.session)
    else {
        return Ok(false);
    };
    if req.owner_token.is_empty()
        || req.owner_lease_ms == 0
        || reg.catalog.revision != req.catalog_revision
        || session.last_applied_turn_seq >= req.turn_seq
    {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM turn_reservations
            WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3
              AND prompt_event_id = ?4 AND event_ts_ms = ?5
              AND catalog_revision = ?6 AND finalized = 0 AND scorer_owner IS NULL
        )",
        params![
            id,
            req.session.generation,
            req.turn_seq,
            req.prompt_id,
            req.event_ts_ms,
            req.catalog_revision
        ],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

struct Owner<'a> {
    session: &'a SessionRef,
    prompt_id: &'a str,
    sequence: u64,
    token: Option<&'a str>,
    event_ms: i64,
}

impl Owner<'_> {
    fn owns(
        &self,
        db: &Connection,
        reg: &SessionRegistry,
        now_ms: i64,
    ) -> Result<bool, ApplicationError> {
        if !live(reg, self.session) {
            return Ok(false);
        }
        db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM turn_reservations
                WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3
                  AND prompt_event_id = ?4 AND event_ts_ms = ?5 AND finalized = 0
                  AND ((?6 IS NULL AND scorer_owner IS NULL)
                    OR (?6 IS NOT NULL AND scorer_owner = ?6
                        AND (owner_expires_ms IS NULL OR owner_expires_ms >= ?7)))
            )",
            params![
                pk(&self.session.key),
                self.session.generation,
                self.sequence,
                self.prompt_id,
                self.event_ms,
                self.token,
                now_ms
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
            token: commit.owner_token.as_deref(),
            event_ms: commit.event_ts_ms,
        }
    }
}

pub(in crate::sqlite_store) fn finish(
    db: &Connection,
    commit: &SkippedTurnCommit,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    skip(db, commit, now_ms)?;
    if let Some(token) = &commit.owner_token {
        db.execute(
            "UPDATE turn_reservations
             SET scorer_owner = NULL, owner_expires_ms = NULL, finalized = 1
             WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3
               AND prompt_event_id = ?4 AND scorer_owner = ?5 AND event_ts_ms = ?6",
            params![
                pk(&commit.session.key),
                commit.session.generation,
                commit.turn_seq,
                commit.prompt_id,
                token,
                commit.event_ts_ms
            ],
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

pub(in crate::sqlite_store) fn skip(
    db: &Connection,
    commit: &SkippedTurnCommit,
    now_ms: i64,
) -> Result<FenceResult<()>, ApplicationError> {
    let id = pk(&commit.session.key);
    reap_expired_owners(db, Some(&id), now_ms)?;
    let mut reg = state::selected_registry(db, Some(&id))?;
    if !Owner::from(commit).owns(db, &reg, now_ms)? {
        return Ok(FenceResult::StaleFence);
    }
    apply_skip(db, &mut reg, commit, now_ms)
}

fn apply_skip(
    db: &Connection,
    reg: &mut SessionRegistry,
    commit: &SkippedTurnCommit,
    now_ms: i64,
) -> Result<FenceResult<()>, ApplicationError> {
    let outcome = reg.apply_turn_skipped(
        &commit.session,
        &commit.prompt_id,
        commit.turn_seq,
        commit.event_ts_ms,
        now_ms,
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
    persist_session(db, reg, &commit.session, now_ms)?;
    verdict::skipped(db, commit)?;
    event(db, &commit.session, "turn_committed", now_ms)?;
    Ok(FenceResult::Accepted(()))
}

pub(in crate::sqlite_store) fn score(
    db: &Connection,
    commit: &ScoredTurnCommit,
    now_ms: i64,
) -> Result<FenceResult<CommittedTurnDecision>, ApplicationError> {
    let id = pk(&commit.session.key);
    reap_expired_owners(db, Some(&id), now_ms)?;
    let mut reg = state::selected_registry(db, Some(&id))?;
    let owner = Owner {
        session: &commit.session,
        prompt_id: &commit.prompt_id,
        sequence: commit.turn_seq,
        token: commit.owner_token.as_deref(),
        event_ms: commit.event_ts_ms,
    };
    if !owner.owns(db, &reg, now_ms)? || !valid_anchor(commit) {
        return Ok(FenceResult::StaleFence);
    }
    let scored = ScoredTurn {
        catalog_revision: commit.catalog_revision,
        candidates: &commit.candidates,
        policy: commit.policy,
        explicit_reask: commit.explicit_reask,
        focus: commit.focus.as_ref(),
        used_strong_mask: commit.used_strong_mask,
        used_weak_mask: commit.used_weak_mask,
        topic_reset: commit.topic_reset,
        consume_focus: commit.consume_focus,
        event_ts_ms: commit.event_ts_ms,
        now_ms,
    };
    let ScoredTurnOutcome::Applied(decision) =
        reg.apply_turn_scored(&commit.session, &commit.prompt_id, commit.turn_seq, scored)
    else {
        return Ok(FenceResult::StaleFence);
    };
    apply_score(db, &reg, commit, &decision, now_ms)?;
    Ok(FenceResult::Accepted(decision))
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
    decision: &CommittedTurnDecision,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    let id = pk(&commit.session.key);
    let session = persist_session(db, reg, &commit.session, now_ms)?;
    state::save_focus(db, &id, session.touch_focus())?;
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
    state::save_bindings(db, session, u64::try_from(now_ms).unwrap_or(0))?;
    verdict::scored(db, commit, decision)?;
    event(db, &commit.session, "turn_committed", now_ms)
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
