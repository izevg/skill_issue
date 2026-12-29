//! In-memory prompt receipt and ownership transitions.

use super::super::system_fakes::{apply_scored_in_reg, record_commit_effects};
use super::{
    FenceResult, MemoryStore, ScoredTurnCommit, SessionKey, SkippedTurnCommit, TransitionOutcome,
};

impl MemoryStore {
    fn owns_prompt(&self, key: &(SessionKey, u64), expected: &str) -> bool {
        self.inflight_owners
            .borrow()
            .get(key)
            .is_some_and(|owner| owner == expected)
    }

    pub(super) fn release_owner(&self, commit: &SkippedTurnCommit) {
        let key = (commit.session.key.clone(), commit.session.generation);
        self.owns_prompt(&key, &commit.owner_token).then(|| {
            self.inflight_owners.borrow_mut().remove(&key);
            self.registry
                .borrow_mut()
                .reservations
                .get_mut(&(key.0, key.1, commit.prompt_id.clone()))
                .into_iter()
                .filter(|reservation| reservation.turn_seq == commit.turn_seq)
                .for_each(|reservation| reservation.finalized = true);
        });
    }

    pub(super) fn apply_owned_score(&self, commit: &ScoredTurnCommit) -> FenceResult<()> {
        let key = (commit.session.key.clone(), commit.session.generation);
        let accepted = (self.owns_prompt(&key, &commit.owner_token)
            && !*self.force_stale_commit.borrow())
        .then(|| apply_scored_in_reg(&mut self.registry.borrow_mut(), commit))
        .filter(|outcome| *outcome == TransitionOutcome::Applied);
        accepted.map_or(FenceResult::StaleFence, |_| {
            self.update_topic(
                &commit.session,
                commit.invalidate_anchor,
                commit.reset_pending,
            );
            commit
                .consume_focus
                .then(|| self.reset_pending.borrow_mut().remove(&key));
            record_commit_effects(commit, &self.anchors, &self.covered_bits);
            FenceResult::Accepted(())
        })
    }

    pub(super) fn apply_owned_skip(&self, commit: &SkippedTurnCommit) -> FenceResult<()> {
        let key = (commit.session.key.clone(), commit.session.generation);
        let accepted = self
            .owns_prompt(&key, &commit.owner_token)
            .then(|| {
                self.registry.borrow_mut().apply_turn_skipped(
                    &commit.session,
                    &commit.prompt_id,
                    commit.turn_seq,
                    commit.event_ts_ms,
                )
            })
            .filter(|outcome| *outcome == TransitionOutcome::Applied);
        accepted.map_or(FenceResult::StaleFence, |_| {
            self.update_topic(
                &commit.session,
                commit.invalidate_anchor,
                commit.reset_pending,
            );
            FenceResult::Accepted(())
        })
    }
}
