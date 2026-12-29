//! Pure turn reservation, skip floor fencing, and scored recommendation commits.

use super::super::model::{
    ActiveCatalog, BindingRecord, BindingStatus, EventReceipt, SessionRef, SessionState, SkillKey,
    SuppressionDecision, TransitionOutcome, TurnReservation,
};
use super::super::suppression::should_suppress_reentry;
use super::registry::SessionRegistry;

fn emit_final_list(
    catalog: &ActiveCatalog,
    session: &mut SessionState,
    target: &SessionRef,
    turn_seq: u64,
    final_list: &[(SkillKey, bool)],
) {
    for (key, explicit_reask) in final_list {
        let active_ok = catalog
            .entries
            .get(&key.slot_id())
            .is_some_and(|e| e.available && e.key == *key);
        if !active_ok {
            continue;
        }
        if should_suppress_reentry(session, key, turn_seq, *explicit_reask)
            != SuppressionDecision::Allow
        {
            continue;
        }
        let entry = session
            .bindings
            .entry(key.slot_id())
            .or_insert_with(|| BindingRecord::fresh(key.clone(), target.generation));
        if entry.generation != target.generation || entry.key != *key {
            *entry = BindingRecord::fresh(key.clone(), target.generation);
        }
        entry.status = BindingStatus::Recommended;
        entry.reentry_armed = false;
        entry.rec_count = entry.rec_count.saturating_add(1);
        entry.last_recommended_turn = Some(turn_seq);
    }
}

fn reserve_args_valid(
    reg: &SessionRegistry,
    target: &SessionRef,
    prompt_id: &str,
    request_digest: &str,
    event_ts_ms: i64,
) -> bool {
    !prompt_id.is_empty()
        && !request_digest.is_empty()
        && !reg.tombstones.contains(&target.key)
        && event_ts_ms >= 0
}

impl SessionRegistry {
    /// Reserves a generation-scoped turn sequence for an authenticated prompt event.
    pub fn reserve_turn(
        &mut self,
        target: &SessionRef,
        prompt_id: &str,
        request_digest: &str,
        event_ts_ms: i64,
    ) -> Option<u64> {
        if !reserve_args_valid(self, target, prompt_id, request_digest, event_ts_ms) {
            return None;
        }
        let res_key = (target.key.clone(), target.generation, prompt_id.to_string());
        if let Some(existing) = self.reservations.get(&res_key) {
            return (existing.request_digest == request_digest).then_some(existing.turn_seq);
        }
        let session = self.sessions.get_mut(&target.key)?;
        if session.session_ref != *target
            || event_ts_ms <= session.watermark_ms
            || event_ts_ms < session.latest_prompt_ts_ms
        {
            return None;
        }
        let seq = session.next_turn_seq;
        session.next_turn_seq = session.next_turn_seq.checked_add(1)?;
        session.latest_prompt_ts_ms = event_ts_ms;
        self.reservations.insert(
            res_key,
            TurnReservation {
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
        self.sessions.get_mut(&target.key)
    }

    /// Commits a governor-skipped turn, advancing `last_applied_turn_seq` to fence stale completions.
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

    /// Commits a scored turn and emits recommendations ONLY for valid final-list catalog winners.
    pub fn apply_turn_scored(
        &mut self,
        target: &SessionRef,
        prompt_id: &str,
        turn_seq: u64,
        final_list: &[(SkillKey, bool)],
        event_ts_ms: i64,
    ) -> TransitionOutcome {
        let receipt = EventReceipt::TurnScored {
            generation: target.generation,
            turn_seq,
        };
        if self
            .finalize_turn(target, prompt_id, turn_seq, receipt, event_ts_ms)
            .is_none()
        {
            return TransitionOutcome::NoOp;
        }
        let Some(session) = self.sessions.get_mut(&target.key) else {
            return TransitionOutcome::NoOp;
        };
        emit_final_list(&self.catalog, session, target, turn_seq, final_list);
        TransitionOutcome::Applied
    }
}
