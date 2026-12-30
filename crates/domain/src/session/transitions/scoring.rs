//! Turn reservations and atomic score, recommendation, and touch transitions.

use std::collections::{BTreeMap, BTreeSet};

use super::super::model::{
    ActiveCatalog, BindingRecord, BindingStatus, EventReceipt, ScoreObservation, SessionRef,
    SessionState, SkillKey, SuppressionDecision, TransitionOutcome, TurnReservation,
    valid_event_time,
};
use super::super::scoring_types::{
    CommittedTurnDecision, FocusSnapshot, ScoredTurn, ScoredTurnOutcome, SkippedTurn,
};
use super::super::suppression::{
    mark_recommended, record_non_emitted_reasons, should_suppress_reentry,
};
use super::registry::SessionRegistry;
use crate::activation::{Candidate, MAX_BPS, Tier, evaluate_push_with_footer_bytes};
use crate::governor::touch_set::{
    FocusConsumption, FocusDiscard, TouchSet, consume_used_focus, discard_prior_task_focus,
    observe_touch, reset_covered_focus, snapshot_touch,
};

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
            entry.status = BindingStatus::Deactivated;
            entry.reentry_armed = false;
            entry.last_recommended_turn = None;
            entry.score = None;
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
) -> (Vec<Candidate>, u64) {
    let mut suppressed = 0;
    let candidates = turn
        .candidates
        .iter()
        .map(|item| {
            let mut cand = item.candidate.clone();
            let allowed =
                should_suppress_reentry(session, &item.key, turn_seq, turn.explicit_reask)
                    == SuppressionDecision::Allow;
            suppressed += u64::from(!allowed && item.observation.eligible);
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
        .collect();
    (candidates, suppressed)
}

fn commit_decision_bindings(
    session: &mut SessionState,
    turn_seq: u64,
    turn: ScoredTurn<'_>,
) -> (CommittedTurnDecision, u64) {
    let (live_candidates, suppressed) = build_live_candidates(session, turn_seq, turn);
    let act = evaluate_push_with_footer_bytes(
        turn.policy,
        turn.topic_reset,
        &live_candidates,
        turn.extra_footer_bytes,
    );
    let key_by_slot: BTreeMap<_, _> = turn
        .candidates
        .iter()
        .map(|item| (item.key.slot_id(), item.key.clone()))
        .collect();
    let mut emitted = BTreeSet::new();
    let mut collect_tier = |items: &[Candidate], tier: Tier| {
        items
            .iter()
            .filter_map(|cand| {
                let slot = (cand.scope_root_id.clone(), cand.skill_id.clone());
                let key = key_by_slot.get(&slot)?;
                mark_recommended(session, key, turn_seq, tier);
                emitted.insert(slot);
                Some(key.clone())
            })
            .collect::<Vec<_>>()
    };
    let required = collect_tier(&act.required, Tier::Required);
    let optional = collect_tier(&act.optional, Tier::Optional);
    record_non_emitted_reasons(
        session,
        turn_seq,
        turn,
        &emitted,
        &act.required,
        &act.optional,
    );
    (
        CommittedTurnDecision {
            required,
            optional,
            frame: act.frame,
            reason: act.reason,
        },
        suppressed,
    )
}

fn consume_turn_focus(session: &mut SessionState, turn: ScoredTurn<'_>) {
    if !turn.consume_focus {
        return;
    }
    let valid_focus = match (
        turn.focus
            .filter(|focus| focus.session == session.session_ref),
        u64::try_from(turn.now_ms),
    ) {
        (Some(focus), Ok(now_ms)) => Some((focus, now_ms)),
        _ => None,
    };
    if turn.goal_change {
        session.touch_focus = match valid_focus {
            Some((focus, now_ms)) => discard_prior_task_focus(
                session.touch_focus,
                FocusDiscard {
                    snapshot: TouchSet {
                        strong: focus.strong,
                        weak: focus.weak,
                    },
                    expected_revision: focus.revision,
                    expected_expires_ms: focus.expires_ms,
                    now_ms,
                },
            ),
            None => reset_covered_focus(session.touch_focus),
        };
        return;
    }
    if let Some((focus, now_ms)) = valid_focus {
        session.touch_focus = consume_used_focus(
            session.touch_focus,
            FocusConsumption {
                used_strong: turn.used_strong_mask & focus.strong,
                used_weak: turn.used_weak_mask & focus.weak,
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
        let (touch, revision, expires_ms) = snapshot_touch(session.touch_focus, now_ms)?;
        Some(FocusSnapshot {
            session: target.clone(),
            strong: touch.strong,
            weak: touch.weak,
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

    /// Commits a governor skip, fencing out older completions and expiring prior
    /// recommendations when the skip is a substantive topic reset (`R08`).
    pub fn apply_turn_skipped(
        &mut self,
        target: &SessionRef,
        skip: SkippedTurn<'_>,
    ) -> TransitionOutcome {
        let receipt = EventReceipt::TurnSkipped {
            generation: target.generation,
            turn_seq: skip.turn_seq,
        };
        let Some(session) = self.finalize_turn(
            target,
            skip.prompt_id,
            skip.turn_seq,
            receipt,
            (skip.event_ts_ms, skip.now_ms),
        ) else {
            return TransitionOutcome::NoOp;
        };
        if skip.topic_reset {
            expire_recommendations(session);
        }
        TransitionOutcome::Applied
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
        self.apply_turn_scored_with_suppressions(target, prompt_id, turn_seq, turn)
            .0
    }

    /// Also returns the count of eligible observations suppressed by live delivery state.
    pub fn apply_turn_scored_with_suppressions(
        &mut self,
        target: &SessionRef,
        prompt_id: &str,
        turn_seq: u64,
        turn: ScoredTurn<'_>,
    ) -> (ScoredTurnOutcome, u64) {
        let res_key = (target.key.clone(), target.generation, prompt_id.to_string());
        if turn.catalog_revision != self.catalog.revision
            || !self
                .reservations
                .get(&res_key)
                .is_some_and(|r| r.catalog_revision == turn.catalog_revision)
            || !valid_candidates(&self.catalog, target, turn)
        {
            return (ScoredTurnOutcome::NoOp, 0);
        }
        let receipt = EventReceipt::TurnScored {
            generation: target.generation,
            turn_seq,
        };
        let times = (turn.event_ts_ms, turn.now_ms);
        let Some(session) = self.finalize_turn(target, prompt_id, turn_seq, receipt, times) else {
            return (ScoredTurnOutcome::NoOp, 0);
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
        let (decision, suppressed) = commit_decision_bindings(session, turn_seq, turn);
        consume_turn_focus(session, turn);
        (ScoredTurnOutcome::Applied(decision), suppressed)
    }
}
