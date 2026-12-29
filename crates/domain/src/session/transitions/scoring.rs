//! Turn reservations and atomic score, recommendation, and touch transitions.

use std::collections::{BTreeMap, BTreeSet};

use super::super::model::{
    ActiveCatalog, BindingRecord, BindingStatus, EventReceipt, ScoreObservation, SessionRef,
    SessionState, SkillKey, SuppressionDecision, TransitionOutcome, TurnReservation,
    valid_event_time,
};
use super::super::suppression::should_suppress_reentry;
use super::registry::SessionRegistry;
use crate::activation::{Candidate, MAX_BPS, PackReason, PolicyParams, Tier, evaluate_push};
use crate::governor::touch_set::{
    FocusConsumption, TouchSet, consume_used_focus, observe_touch, reset_covered_focus,
    snapshot_domains,
};

/// Strong workspace evidence snapshot captured for a prospective scored push.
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
    /// Focus window revision at snapshot time.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Focus window expiry timestamp in milliseconds.
    pub fn expires_ms(&self) -> u64 {
        self.expires_ms
    }
    /// Owning session reference at snapshot time.
    pub fn session(&self) -> &SessionRef {
        &self.session
    }
}

/// Candidate metadata paired with its verified score observation for authoritative
/// in-transaction activation and push decision (`B09`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoredCandidateInput {
    /// Active scoped skill key.
    pub key: SkillKey,
    /// Verified score observation.
    pub observation: ScoreObservation,
    /// Candidate activation record (with raw/EMA/provenance/flags).
    pub candidate: Candidate,
}

/// Authoritative committed turn decision returned by `apply_turn_scored` (`B09`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedTurnDecision {
    /// Final committed required skill keys in canonical rank order.
    pub required: Vec<SkillKey>,
    /// Final committed optional skill keys in canonical rank order.
    pub optional: Vec<SkillKey>,
    /// Exact UTF-8 recommendation frame matching the committed decision.
    pub frame: String,
    /// Packing outcome classification.
    pub reason: PackReason,
}

/// Result of committing a scored turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScoredTurnOutcome {
    /// Turn committed atomically with the exact authoritative decision.
    Applied(CommittedTurnDecision),
    /// Event was rejected before mutating state.
    NoOp,
}

/// Complete scorer result supplied by the activation pipeline.
#[derive(Debug, Clone, Copy)]
pub struct ScoredTurn<'a> {
    /// Revision used to produce these observations.
    pub catalog_revision: u64,
    /// Non-empty verified activation observations and candidates keyed by exact catalog binding.
    pub candidates: &'a [ScoredCandidateInput],
    /// Activation policy parameters (thresholds, caps, token budget).
    pub policy: PolicyParams,
    /// True when the user explicitly asked to re-recommend skills this turn.
    pub explicit_reask: bool,
    /// Observed workspace focus snapshot, when present.
    pub focus: Option<&'a FocusSnapshot>,
    /// Exact strong domain bits actually consumed in `READ DOMAINS` or retrieval.
    pub used_strong_mask: u64,
    /// Exact weak domain bits actually consumed in Stage 1 retrieval.
    pub used_weak_mask: u64,
    /// True when a substantive topic/goal reset expires prior recommendations and replaces covered.
    pub topic_reset: bool,
    /// True only when exact shortlist coverage allows focus consumption.
    pub consume_focus: bool,
    /// Authenticated prompt event timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Independent trusted commit timestamp in milliseconds.
    pub now_ms: i64,
}

fn active_winner_matches(catalog: &ActiveCatalog, target: &SessionRef, key: &SkillKey) -> bool {
    catalog
        .active_winner(&target.scope.project_root, &key.skill_id)
        .is_some_and(|entry| entry.available && entry.key == *key)
}

fn valid_candidates(catalog: &ActiveCatalog, target: &SessionRef, turn: ScoredTurn<'_>) -> bool {
    if turn.candidates.is_empty() || turn.policy.validate().is_err() {
        return false;
    }
    let mut seen = BTreeSet::new();
    turn.candidates.iter().all(|item| {
        item.observation.score_bps <= MAX_BPS
            && item.observation.ema_bps <= MAX_BPS
            && item.candidate.scope_root_id == item.key.scope_root_id
            && item.candidate.skill_id == item.key.skill_id
            && active_winner_matches(catalog, target, &item.key)
            && seen.insert(&item.key)
    })
}

fn expire_recommendations(session: &mut SessionState) {
    for entry in session.bindings.values_mut() {
        if entry.status == BindingStatus::Recommended {
            entry.status = BindingStatus::Eligible;
            entry.reentry_armed = false;
            entry.last_recommended_turn = None;
            if let Some(score) = entry.score.as_mut() {
                score.tier = Tier::None;
            }
        }
    }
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

fn build_live_candidates(
    session: &SessionState,
    turn_seq: u64,
    turn: ScoredTurn<'_>,
) -> Vec<Candidate> {
    turn.candidates
        .iter()
        .map(|item| {
            let mut cand = item.candidate.clone();
            let allowed =
                should_suppress_reentry(session, &item.key, turn_seq, turn.explicit_reask)
                    == SuppressionDecision::Allow;
            let live_ok = session
                .bindings
                .get(&item.key.slot_id())
                .is_some_and(|entry| {
                    entry.key == item.key
                        && entry.applied_seq_floor == turn_seq
                        && matches!(
                            entry.status,
                            BindingStatus::Eligible | BindingStatus::Recommended
                        )
                });
            cand.push_emission_eligible = allowed && live_ok;
            cand
        })
        .collect()
}

fn commit_decision_bindings(
    session: &mut SessionState,
    turn_seq: u64,
    turn: ScoredTurn<'_>,
) -> CommittedTurnDecision {
    let live_candidates = build_live_candidates(session, turn_seq, turn);
    let act = evaluate_push(turn.policy, turn.topic_reset, &live_candidates);
    let key_by_slot: BTreeMap<_, _> = turn
        .candidates
        .iter()
        .map(|item| (item.key.slot_id(), item.key.clone()))
        .collect();
    let mut collect_tier = |items: &[Candidate], tier: Tier| {
        items
            .iter()
            .filter_map(|cand| {
                let key = key_by_slot.get(&(cand.scope_root_id.clone(), cand.skill_id.clone()))?;
                mark_recommended(session, key, turn_seq, tier);
                Some(key.clone())
            })
            .collect::<Vec<_>>()
    };
    CommittedTurnDecision {
        required: collect_tier(&act.required, Tier::Required),
        optional: collect_tier(&act.optional, Tier::Optional),
        frame: act.frame,
        reason: act.reason,
    }
}

fn mark_recommended(session: &mut SessionState, key: &SkillKey, turn_seq: u64, tier: Tier) {
    if let Some(entry) = session.bindings.get_mut(&key.slot_id()) {
        entry.status = BindingStatus::Recommended;
        entry.reentry_armed = false;
        entry.rec_count = entry.rec_count.saturating_add(1);
        entry.last_recommended_turn = Some(turn_seq);
        if let Some(score) = entry.score.as_mut() {
            score.tier = tier;
        }
    }
}

fn consume_turn_focus(session: &mut SessionState, turn: ScoredTurn<'_>) {
    if !turn.consume_focus {
        return;
    }
    if let Some(focus) = turn.focus
        && focus.session == session.session_ref
        && let Ok(now_ms) = u64::try_from(turn.now_ms)
    {
        session.touch_focus = consume_used_focus(
            session.touch_focus,
            FocusConsumption {
                used_strong: turn.used_strong_mask & focus.strong,
                used_weak: turn.used_weak_mask,
                expected_revision: focus.revision,
                expected_expires_ms: focus.expires_ms,
                now_ms,
                reset_covered: turn.topic_reset,
            },
        );
    } else if turn.topic_reset {
        session.touch_focus = reset_covered_focus(session.touch_focus);
    }
}

fn valid_prompt_target(
    session: &SessionState,
    target: &SessionRef,
    event_ts_ms: i64,
    now_ms: i64,
) -> bool {
    session.session_ref == *target
        && valid_event_time(event_ts_ms, now_ms)
        && event_ts_ms > session.watermark_ms
}

impl SessionRegistry {
    /// Accumulates verified workspace touch evidence in the addressed live session.
    pub fn record_touch(
        &mut self,
        target: &SessionRef,
        touch: TouchSet,
        event_ms: u64,
        now_ms: i64,
    ) {
        let Ok(event_i64) = i64::try_from(event_ms) else {
            return;
        };
        if let Some(session) = self.sessions.get_mut(&target.key)
            && valid_prompt_target(session, target, event_i64, now_ms)
        {
            session.touch_focus = observe_touch(session.touch_focus, touch, event_ms);
            session.last_activity_ms = session.last_activity_ms.max(now_ms);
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
        now_ms: i64,
    ) -> Option<u64> {
        if prompt_id.is_empty()
            || request_digest.is_empty()
            || self.tombstones.contains(&target.key)
        {
            return None;
        }
        let session = self.sessions.get_mut(&target.key)?;
        if !valid_prompt_target(session, target, event_ts_ms, now_ms) {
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
        session.last_activity_ms = session.last_activity_ms.max(now_ms);
        let reservation = TurnReservation {
            catalog_revision: self.catalog.revision,
            event_ts_ms,
            turn_seq: seq,
            request_digest: request_digest.to_string(),
            finalized: false,
        };
        self.reservations.insert(res_key, reservation);
        Some(seq)
    }

    fn finalize_turn(
        &mut self,
        target: &SessionRef,
        prompt_id: &str,
        turn_seq: u64,
        receipt: EventReceipt,
        times: (i64, i64),
    ) -> Option<&mut SessionState> {
        let (event_ts_ms, now_ms) = times;
        if !self.can_admit(target, &receipt, event_ts_ms, now_ms) {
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
        session.last_activity_ms = session.last_activity_ms.max(now_ms);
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
        now_ms: i64,
    ) -> TransitionOutcome {
        let receipt = EventReceipt::TurnSkipped {
            generation: target.generation,
            turn_seq,
        };
        if self
            .finalize_turn(target, prompt_id, turn_seq, receipt, (event_ts_ms, now_ms))
            .is_some()
        {
            return TransitionOutcome::Applied;
        }
        TransitionOutcome::NoOp
    }

    /// Commits observations, evaluates live suppression/packing authoritatively, and consumes
    /// only actually used focus bits at trusted `now_ms` (`B09`, `M03`, `M05`, `M12`).
    pub fn apply_turn_scored(
        &mut self,
        target: &SessionRef,
        prompt_id: &str,
        turn_seq: u64,
        turn: ScoredTurn<'_>,
    ) -> ScoredTurnOutcome {
        let res_key = (target.key.clone(), target.generation, prompt_id.to_string());
        if turn.catalog_revision != self.catalog.revision
            || !self
                .reservations
                .get(&res_key)
                .is_some_and(|r| r.catalog_revision == turn.catalog_revision)
            || !valid_candidates(&self.catalog, target, turn)
        {
            return ScoredTurnOutcome::NoOp;
        }
        let receipt = EventReceipt::TurnScored {
            generation: target.generation,
            turn_seq,
        };
        let times = (turn.event_ts_ms, turn.now_ms);
        let Some(session) = self.finalize_turn(target, prompt_id, turn_seq, receipt, times) else {
            return ScoredTurnOutcome::NoOp;
        };
        if turn.topic_reset {
            expire_recommendations(session);
        }
        for item in turn.candidates {
            apply_observation(
                session,
                &item.key,
                item.observation,
                turn_seq,
                turn.policy.req_exit_bps,
            );
        }
        let decision = commit_decision_bindings(session, turn_seq, turn);
        consume_turn_focus(session, turn);
        ScoredTurnOutcome::Applied(decision)
    }
}
