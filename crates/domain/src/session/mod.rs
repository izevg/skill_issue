//! Session delivery state machine and push-suppression rules (`THM-SM-01`..`THM-SM-12`).

pub mod model;
pub mod suppression;
pub mod transitions;

pub use model::{
    ActiveCatalog, BindingRecord, BindingStatus, CatalogEntry, DeliveryChannel, EventReceipt,
    HarnessNamespace, HostIdentity, NativeOriginKey, PRUNE_HORIZON_MS, PendingNativeOrigin,
    PendingSlot, ScopeKey, ScoreObservation, SessionKey, SessionRef, SessionState, SkillKey,
    SuppressionDecision, SuppressionReason, TerminalClass, TerminalPayload, TransitionOutcome,
    TurnReservation,
};
pub use suppression::{is_present, should_suppress, should_suppress_reentry};
pub use transitions::scoring::{FocusSnapshot, ScoredTurn};
pub use transitions::{SessionRegistry, TerminalReport};
