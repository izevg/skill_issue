//! Atomic-lease circuit breaker state machine (`THM-CB-01`..`THM-CB-03`).

pub mod batch;
pub mod model;
pub mod transitions;

pub use batch::{BatchChunkOutcome, BatchReduction, reduce_batch_outcomes};
pub use model::{
    BreakerMode, BreakerParams, BreakerState, CompletionOutcome, FailureClass, ProbeLease,
    RetryAfterDiagnostic, TripOrigin,
};
pub use transitions::{
    allow_request, claim_probe, complete_fenced, parse_retry_after, parse_retry_after_delta_ms,
    record_failure, record_http_429, record_success,
};
