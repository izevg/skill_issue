//! Prompt fixtures are set before dispatch. Only captured calls change during a test.

use super::{
    CommittedTurnDecision, FenceResult, MemoryStore, PromptReservationOutcome, SessionRef,
    SessionSnapshot,
};
use skill_issue_domain::{activation::PackReason, session::SkillKey};

pub fn snapshot(session: &SessionRef) -> SessionSnapshot {
    SessionSnapshot {
        session: session.clone(),
        catalog_revision: 1,
        last_applied_turn_seq: 0,
        focus: None,
        has_material_delta: false,
        weak_touch_mask: 0,
        anchor: None,
        reset_pending: false,
        bindings: Vec::new(),
    }
}

impl MemoryStore {
    pub fn reserve(&self, id: &str, seq: u64, snapshot: SessionSnapshot) {
        self.reservations.set(
            (snapshot.session.clone(), id.into()),
            PromptReservationOutcome::Reserved {
                turn_seq: seq,
                owner_token: "reserved-owner".into(),
                catalog_revision: 1,
                snapshot: Box::new(snapshot),
            },
        );
    }

    pub fn turn_result(
        &self,
        session: &SessionRef,
        id: &str,
        seq: u64,
        required: Vec<SkillKey>,
        frame: &str,
    ) {
        self.scores.set(
            (session.clone(), id.into(), seq),
            FenceResult::Accepted(CommittedTurnDecision {
                required,
                optional: Vec::new(),
                frame: frame.into(),
                reason: PackReason::PackedFull,
            }),
        );
    }
}
