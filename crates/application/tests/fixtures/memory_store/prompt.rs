//! In-memory prompt ownership and commit delegation to `SessionRegistry`.

use skill_issue_domain::session::{CommittedTurnDecision, ScoredTurn, ScoredTurnOutcome};

use super::{
    FenceResult, MemoryStore, ScoredTurnCommit, SessionKey, SkippedTurnCommit, TransitionOutcome,
};

impl MemoryStore {
    fn owns_prompt(&self, key: &(SessionKey, u64), expected: Option<&str>) -> bool {
        match expected {
            Some(tok) => self
                .inflight_owners
                .borrow()
                .get(key)
                .is_some_and(|owner| owner == tok),
            None => true,
        }
    }

    pub(super) fn release_owner(&self, commit: &SkippedTurnCommit) {
        let key = (commit.session.key.clone(), commit.session.generation);
        let Some(tok) = commit.owner_token.as_deref() else {
            return;
        };
        if self.owns_prompt(&key, Some(tok)) {
            self.inflight_owners.borrow_mut().remove(&key);
            if let Some(res) = self.registry.borrow_mut().reservations.get_mut(&(
                key.0,
                key.1,
                commit.prompt_id.clone(),
            )) && res.turn_seq == commit.turn_seq
            {
                res.finalized = true;
            }
        }
    }

    pub(super) fn apply_owned_score(
        &self,
        commit: &ScoredTurnCommit,
    ) -> FenceResult<CommittedTurnDecision> {
        let key = (commit.session.key.clone(), commit.session.generation);
        if !self.owns_prompt(&key, commit.owner_token.as_deref())
            || *self.force_stale_commit.borrow()
        {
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
        if commit.owner_token.is_some() {
            self.inflight_owners.borrow_mut().remove(&key);
        }
        self.update_topic(
            &commit.session,
            commit.invalidate_anchor,
            commit.reset_pending,
        );
        if commit.consume_focus {
            self.reset_pending.borrow_mut().remove(&key);
        }
        if let Some(anchor) = commit.new_anchor.clone() {
            self.anchors
                .borrow_mut()
                .insert(commit.session.key.clone(), anchor);
        }
        FenceResult::Accepted(decision)
    }

    pub(super) fn apply_owned_skip(&self, commit: &SkippedTurnCommit) -> FenceResult<()> {
        let key = (commit.session.key.clone(), commit.session.generation);
        if !self.owns_prompt(&key, commit.owner_token.as_deref()) {
            return FenceResult::StaleFence;
        }
        let outcome = self.registry.borrow_mut().apply_turn_skipped(
            &commit.session,
            &commit.prompt_id,
            commit.turn_seq,
            commit.event_ts_ms,
            commit.event_ts_ms,
        );
        if outcome != TransitionOutcome::Applied {
            return FenceResult::StaleFence;
        }
        if commit.owner_token.is_some() {
            self.inflight_owners.borrow_mut().remove(&key);
        }
        self.update_topic(
            &commit.session,
            commit.invalidate_anchor,
            commit.reset_pending,
        );
        FenceResult::Accepted(())
    }
}
