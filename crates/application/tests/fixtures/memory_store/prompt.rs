//! Thin turn reservation and commit delegation to `SessionRegistry`.

use skill_issue_application::ports::{
    PromptReservationOutcome, ReservePromptRequest, SessionSnapshot,
};
use skill_issue_domain::session::{
    CommittedTurnDecision, ScoredTurn, ScoredTurnOutcome, SessionRef, SkippedTurn,
    TransitionOutcome,
};

use super::{FenceResult, MemoryStore, ScoredTurnCommit, SkippedTurnCommit};

impl MemoryStore {
    pub(super) fn snapshot_for(
        &self,
        session: &SessionRef,
        now_ms: u64,
    ) -> Option<SessionSnapshot> {
        let reg = self.registry.borrow();
        let anchor = self.anchors.borrow().get(&session.key).cloned();
        let key = (session.key.clone(), session.generation);
        super::super::system_fakes::build_snapshot(&reg, session, now_ms, anchor).map(|mut snap| {
            snap.reset_pending = self.reset_pending.borrow().contains(&key);
            snap
        })
    }

    pub(super) fn reserve_prompt(&self, req: &ReservePromptRequest) -> PromptReservationOutcome {
        let mut reg = self.registry.borrow_mut();
        let Some(turn_seq) = reg.reserve_turn(
            &req.session,
            &req.prompt_id,
            &req.request_digest,
            req.event_ts_ms,
            req.event_ts_ms,
        ) else {
            return PromptReservationOutcome::Duplicate;
        };
        let catalog_revision = reg.catalog.revision;
        let now_u64 = u64::try_from(req.event_ts_ms).unwrap_or(0);
        let anchor = self.anchors.borrow().get(&req.session.key).cloned();
        let key = (req.session.key.clone(), req.session.generation);
        let Some(mut snapshot) =
            super::super::system_fakes::build_snapshot(&reg, &req.session, now_u64, anchor)
        else {
            return PromptReservationOutcome::Duplicate;
        };
        snapshot.reset_pending = self.reset_pending.borrow().contains(&key);
        if let Some(touch) = self.on_reserve_hook.borrow_mut().take() {
            reg.record_touch(&req.session, touch, now_u64, req.event_ts_ms);
        }
        PromptReservationOutcome::Reserved {
            turn_seq,
            owner_token: req.owner_token.clone(),
            catalog_revision,
            snapshot: Box::new(snapshot),
        }
    }

    fn update_topic(&self, session: &SessionRef, invalidate: bool, reset_pending: bool) {
        if invalidate && let Some(anchor) = self.anchors.borrow_mut().get_mut(&session.key) {
            anchor.unresolved_substantive = true;
        }
        if reset_pending {
            self.reset_pending
                .borrow_mut()
                .insert((session.key.clone(), session.generation));
        }
    }

    pub(super) fn apply_score(
        &self,
        commit: &ScoredTurnCommit,
    ) -> FenceResult<CommittedTurnDecision> {
        if *self.force_stale_commit.borrow() {
            return FenceResult::StaleFence;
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
            goal_change: commit.goal_change,
            consume_focus: commit.consume_focus,
            event_ts_ms: commit.event_ts_ms,
            now_ms: commit.event_ts_ms,
        };
        let ScoredTurnOutcome::Applied(decision) = self.registry.borrow_mut().apply_turn_scored(
            &commit.session,
            &commit.prompt_id,
            commit.turn_seq,
            scored,
        ) else {
            return FenceResult::StaleFence;
        };
        self.update_topic(
            &commit.session,
            commit.invalidate_anchor,
            commit.reset_pending,
        );
        if commit.consume_focus {
            self.reset_pending
                .borrow_mut()
                .remove(&(commit.session.key.clone(), commit.session.generation));
        }
        if let Some(anchor) = commit.new_anchor.clone() {
            self.anchors
                .borrow_mut()
                .insert(commit.session.key.clone(), anchor);
        }
        FenceResult::Accepted(decision)
    }

    pub(super) fn apply_skip(&self, commit: &SkippedTurnCommit) -> FenceResult<()> {
        let topic_reset = commit.invalidate_anchor && commit.reset_pending;
        let outcome = self.registry.borrow_mut().apply_turn_skipped(
            &commit.session,
            SkippedTurn {
                prompt_id: &commit.prompt_id,
                turn_seq: commit.turn_seq,
                topic_reset,
                event_ts_ms: commit.event_ts_ms,
                now_ms: commit.event_ts_ms,
            },
        );
        if outcome != TransitionOutcome::Applied {
            return FenceResult::StaleFence;
        }
        self.update_topic(
            &commit.session,
            commit.invalidate_anchor,
            commit.reset_pending,
        );
        FenceResult::Accepted(())
    }
}
