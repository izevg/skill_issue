//! Session delivery state machine and push-suppression rules (`THM-SM-01`..`THM-SM-12`).

pub mod model;
pub mod suppression;
pub mod transitions;

pub use model::{
    ActiveCatalog, BindingRecord, BindingStatus, CatalogEntry, DeliveryChannel, EventReceipt,
    HarnessNamespace, HostIdentity, MAX_FUTURE_SKEW_MS, NativeOriginKey, PRUNE_HORIZON_MS,
    PendingNativeOrigin, PendingSlot, SESSION_RETIRE_TTL_MS, ScopeKey, ScoreObservation,
    SessionKey, SessionRef, SessionState, SkillKey, SuppressionDecision, SuppressionReason,
    TerminalClass, TerminalPayload, TransitionOutcome, TurnReservation, valid_event_time,
};
pub use suppression::{is_present, should_suppress, should_suppress_reentry};
pub use transitions::scoring::{
    CommittedTurnDecision, FocusSnapshot, ScoredCandidateInput, ScoredTurn, ScoredTurnOutcome,
};
pub use transitions::{NativeReadReport, SessionRegistry, TerminalReport};
