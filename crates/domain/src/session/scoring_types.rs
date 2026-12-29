//! Typed inputs and committed outputs for scored and skipped session turn transitions.

use super::model::{ScoreObservation, SessionRef, SkillKey};
use crate::activation::{Candidate, PackReason, PolicyParams};

/// Workspace evidence snapshot captured for a prospective scored push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusSnapshot {
    pub(super) session: SessionRef,
    pub(super) strong: u64,
    pub(super) weak: u64,
    pub(super) revision: u64,
    pub(super) expires_ms: u64,
}

impl FocusSnapshot {
    /// Strong domain bits available to the scorer.
    pub fn strong(&self) -> u64 {
        self.strong
    }

    /// Weak domain bits captured at snapshot time.
    pub fn weak(&self) -> u64 {
        self.weak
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
    /// True when an explicit goal change discards prior-task snapshot touches (`R10`).
    pub goal_change: bool,
    /// True only when exact shortlist coverage allows focus consumption.
    pub consume_focus: bool,
    /// Authenticated prompt event timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Independent trusted commit timestamp in milliseconds.
    pub now_ms: i64,
}

/// Inputs for committing a governor-skipped turn (`R08`).
#[derive(Debug, Clone, Copy)]
pub struct SkippedTurn<'a> {
    /// Authenticated immutable prompt event ID.
    pub prompt_id: &'a str,
    /// Reserved turn sequence number.
    pub turn_seq: u64,
    /// True when this skip represents a substantive topic/goal reset expiring recommendations.
    pub topic_reset: bool,
    /// Authenticated prompt event timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Independent trusted commit timestamp in milliseconds.
    pub now_ms: i64,
}
