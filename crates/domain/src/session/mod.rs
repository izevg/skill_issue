//! Session delivery state machine and push-suppression rules (`THM-SM-01`..`THM-SM-12`).

pub mod model;
pub mod suppression;
pub mod transitions;

pub use model::{
    BindingRecord, BindingStatus, DeliveryChannel, PendingSlot, ScopeKey, SessionEvent, SessionRef,
    SessionState, SkillKey, SuppressionDecision, SuppressionReason, TerminalPayload,
    TransitionOutcome,
};
pub use suppression::{is_present, should_suppress, should_suppress_reentry};
pub use transitions::{apply_event, compact_generation, fork_session, retire_session};
