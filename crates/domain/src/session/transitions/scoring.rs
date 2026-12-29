//! Turn reservations and atomic score, recommendation, and touch transitions.

use std::collections::BTreeSet;

use super::super::model::{
    ActiveCatalog, BindingRecord, BindingStatus, EventReceipt, ScoreObservation, SessionRef,
    SessionState, SkillKey, SuppressionDecision, TransitionOutcome, TurnReservation,
};
use super::super::suppression::should_suppress_reentry;
use super::registry::SessionRegistry;
use crate::activation::{MAX_BPS, Tier};
use crate::governor::touch_set::{TouchSet, consume_snapshot, observe_touch, snapshot_domains};

/// Strong workspace evidence used by a complete scored push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusSnapshot {
    session: SessionRef,
    strong: u64,
    revision: u64,
    expires_ms: u64,
}

impl FocusSnapshot {
    /// Strong domain bits available to the scorer.
    pub fn strong(&self) -> u64 {
        self.strong
    }
}

/// Complete scorer result supplied by the activation pipeline.
#[derive(Debug, Clone, Copy)]
pub struct ScoredTurn<'a> {
    /// Revision used to produce these observations.
    pub catalog_revision: u64,
    /// Verified activation observations keyed by exact catalog binding.
    pub observations: &'a [(SkillKey, ScoreObservation)],
    /// Packed recommendations paired with the explicit re-ask flag.
    pub final_list: &'a [(SkillKey, bool)],
    /// Observed workspace focus, when used by the push.
    pub focus: Option<&'a FocusSnapshot>,
    /// Whether a substantive topic reset replaces covered focus.
    pub reset_covered: bool,
    /// Required-tier exit threshold from the policy used by the scorer.
    pub required_exit_bps: u16,
}

fn active_binding(catalog: &ActiveCatalog, key: &SkillKey) -> bool {
    catalog
        .entries
        .get(&key.slot_id())
        .is_some_and(|entry| entry.available && entry.key == *key)
}

fn valid_observations(catalog: &ActiveCatalog, turn: ScoredTurn<'_>) -> bool {
    let mut seen = BTreeSet::new();
    turn.observations.iter().all(|(key, score)| {
        score.score_bps <= MAX_BPS
            && score.ema_bps <= MAX_BPS
            && active_binding(catalog, key)
            && seen.insert(key)
    })
}

fn apply_observation(
    session: &mut SessionState,
    key: &SkillKey,
    score: ScoreObservation,
    seq: u64,
    required_exit_bps: u16,
) {
    let generation = session.session_ref.generation;
    let entry = session
        .bindings
        .entry(key.slot_id())
        .or_insert_with(|| BindingRecord::fresh(key.clone(), generation));
    if seq <= entry.applied_seq_floor {
        return;
    }
    if entry.generation != generation || entry.key != *key {
        *entry = BindingRecord::fresh(key.clone(), generation);
    }
    entry.score = Some(score);
    entry.applied_seq_floor = seq;
    match entry.status {
        BindingStatus::Fresh
        | BindingStatus::Eligible
        | BindingStatus::LoadUnknown
        | BindingStatus::Deactivated
            if score.eligible && score.tier != Tier::None =>
        {
            entry.status = BindingStatus::Eligible;
        }
        BindingStatus::Eligible => entry.status = BindingStatus::Fresh,
        BindingStatus::Recommended if score.ema_bps < required_exit_bps => {
            entry.reentry_armed = true
        }
        _ => {}
    }
}

fn emit_final_list(session: &mut SessionState, turn_seq: u64, final_list: &[(SkillKey, bool)]) {
    let mut emitted = BTreeSet::new();
    for (key, explicit_reask) in final_list {
        if should_suppress_reentry(session, key, turn_seq, *explicit_reask)
            != SuppressionDecision::Allow
            || emitted.contains(key)
        {
            continue;
        }
        let Some(entry) = session.bindings.get_mut(&key.slot_id()) else {
            continue;
        };
        if entry.key == *key
            && entry.applied_seq_floor == turn_seq
            && matches!(
                entry.status,
                BindingStatus::Eligible | BindingStatus::Recommended
            )
            && entry
                .score
                .is_some_and(|score| score.eligible && score.tier != Tier::None)
        {
            emitted.insert(key);
            entry.status = BindingStatus::Recommended;
            entry.reentry_armed = false;
            entry.rec_count = entry.rec_count.saturating_add(1);
            entry.last_recommended_turn = Some(turn_seq);
        }
    }
}

fn consume_turn_focus(session: &mut SessionState, turn: ScoredTurn<'_>, event_ts_ms: i64) {
    if let Some(focus) = turn.focus
        && focus.session == session.session_ref
        && let Ok(now_ms) = u64::try_from(event_ts_ms)
        && now_ms < focus.expires_ms
    {
        session.touch_focus = consume_snapshot(
            session.touch_focus,
            focus.strong,
            focus.revision,
            focus.expires_ms,
            now_ms,
            turn.reset_covered,
        );
    }
}

fn valid_prompt_target(session: &SessionState, target: &SessionRef, event_ts_ms: i64) -> bool {
    session.session_ref == *target && event_ts_ms >= 0 && event_ts_ms > session.watermark_ms
}

impl SessionRegistry {
    /// Accumulates verified workspace touch evidence in the addressed live session.
    pub fn record_touch(&mut self, target: &SessionRef, touch: TouchSet, event_ms: u64) {
        if let Some(session) = self.sessions.get_mut(&target.key)
            && session.session_ref == *target
            && i128::from(event_ms) > i128::from(session.watermark_ms)
        {
            session.touch_focus = observe_touch(session.touch_focus, touch, event_ms);
        }
    }

    /// Snapshots unexpired workspace evidence for a prospective scored push.
    pub fn snapshot_focus(&self, target: &SessionRef, now_ms: u64) -> Option<FocusSnapshot> {
        let session = self.sessions.get(&target.key)?;
        if session.session_ref != *target {
            return None;
        }
        let (strong, revision, expires_ms) = snapshot_domains(session.touch_focus, now_ms)?;
        Some(FocusSnapshot {
            session: target.clone(),
            strong,
            revision,
            expires_ms,
        })
    }

    /// Reserves a generation-scoped turn sequence for an authenticated prompt event.
    pub fn reserve_turn(
        &mut self,
        target: &SessionRef,
        prompt_id: &str,
        request_digest: &str,
        event_ts_ms: i64,
    ) -> Option<u64> {
        if prompt_id.is_empty()
            || request_digest.is_empty()
            || self.tombstones.contains(&target.key)
        {
            return None;
        }
        let session = self.sessions.get_mut(&target.key)?;
        if !valid_prompt_target(session, target, event_ts_ms) {
            return None;
        }
        let res_key = (target.key.clone(), target.generation, prompt_id.to_string());
        if let Some(existing) = self.reservations.get(&res_key) {
            return (existing.request_digest == request_digest
                && existing.event_ts_ms == event_ts_ms)
                .then_some(existing.turn_seq);
        }
        if event_ts_ms < session.latest_prompt_ts_ms {
            return None;
        }
        let seq = session.next_turn_seq;
        session.next_turn_seq = seq.checked_add(1)?;
        session.latest_prompt_ts_ms = event_ts_ms;
        self.reservations.insert(
            res_key,
            TurnReservation {
                catalog_revision: self.catalog.revision,
                event_ts_ms,
                turn_seq: seq,
                request_digest: request_digest.to_string(),
                finalized: false,
            },
        );
        Some(seq)
    }

    fn finalize_turn(
        &mut self,
        target: &SessionRef,
        prompt_id: &str,
        turn_seq: u64,
        receipt: EventReceipt,
        event_ts_ms: i64,
    ) -> Option<&mut SessionState> {
        if !self.can_admit(target, &receipt, event_ts_ms) {
            return None;
        }
        let res_key = (target.key.clone(), target.generation, prompt_id.to_string());
        let res = self.reservations.get_mut(&res_key)?;
        let session = self.sessions.get_mut(&target.key)?;
        if res.finalized || res.turn_seq != turn_seq || turn_seq <= session.last_applied_turn_seq {
            return None;
        }
        res.finalized = true;
        session.last_applied_turn_seq = turn_seq;
        self.receipts
            .insert((target.key.clone(), receipt), event_ts_ms);
        Some(session)
    }

    /// Commits a governor skip, fencing out older completions without applying observations.
    pub fn apply_turn_skipped(
        &mut self,
        target: &SessionRef,
        prompt_id: &str,
        turn_seq: u64,
        event_ts_ms: i64,
    ) -> TransitionOutcome {
        let receipt = EventReceipt::TurnSkipped {
            generation: target.generation,
            turn_seq,
        };
        if self
            .finalize_turn(target, prompt_id, turn_seq, receipt, event_ts_ms)
            .is_some()
        {
            TransitionOutcome::Applied
        } else {
            TransitionOutcome::NoOp
        }
    }

    /// Commits current observations, eligible recommendations and used focus atomically.
    pub fn apply_turn_scored(
        &mut self,
        target: &SessionRef,
        prompt_id: &str,
        turn_seq: u64,
        turn: ScoredTurn<'_>,
        event_ts_ms: i64,
    ) -> TransitionOutcome {
        let res_key = (target.key.clone(), target.generation, prompt_id.to_string());
        if turn.required_exit_bps > MAX_BPS
            || turn.catalog_revision != self.catalog.revision
            || !self
                .reservations
                .get(&res_key)
                .is_some_and(|r| r.catalog_revision == turn.catalog_revision)
            || !valid_observations(&self.catalog, turn)
        {
            return TransitionOutcome::NoOp;
        }
        let receipt = EventReceipt::TurnScored {
            generation: target.generation,
            turn_seq,
        };
        let Some(session) = self.finalize_turn(target, prompt_id, turn_seq, receipt, event_ts_ms)
        else {
            return TransitionOutcome::NoOp;
        };
        for (key, score) in turn.observations {
            apply_observation(session, key, *score, turn_seq, turn.required_exit_bps);
        }
        emit_final_list(session, turn_seq, turn.final_list);
        consume_turn_focus(session, turn, event_ts_ms);
        TransitionOutcome::Applied
    }
}
