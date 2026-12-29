//! Atomic-lease circuit breaker state machine (`THM-CB-01`..`THM-CB-03`).

pub mod model;
pub mod transitions;

pub use model::{BreakerMode, BreakerParams, BreakerState, FailureClass, ProbeLease, TripOrigin};
pub use transitions::{
    allow_request, claim_probe, parse_retry_after_delta_ms, record_failure, record_http_429,
    record_success,
};
