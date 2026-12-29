//! Fenced POST admission and breaker completion contracts.

use skill_issue_domain::breaker::{BreakerParams, BreakerState, CompletionOutcome};
use skill_issue_domain::governor::{CommittedPermit, GrantRequest, SkipReason};
use skill_issue_domain::session::SessionRef;

use super::DebounceMark;

/// Outcome of transactional endpoint-keyed permit admission and consumption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermitAdmission {
    /// The active breaker denied admission because of upstream authentication.
    AuthOrigin,
    /// The active breaker denied admission because of upstream transport.
    TransportOrigin,
    /// Unique permit admitted and consumed atomically against live durable counters.
    Admitted(CommittedPermit),
    /// Admission denied by hard gate, breaker, lease, embargo, or finite budget cap.
    Denied(SkipReason),
}

/// Transactional per-POST admission request partitioned by `endpoint_key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostDebitRequest {
    /// Canonical endpoint identity partitioning rolling 60s minute debits.
    pub endpoint_key: String,
    /// Pure governor grant inputs (scope, timestamp, deadline, config).
    pub grant: GrantRequest,
    /// Closed epoch or half-open lease rechecked inside the write transaction.
    pub fence: BreakerFence,
    /// Remaining phase size on the first admission, one on subsequent admissions.
    /// The transaction checks capacity for this count and debits only one POST.
    pub required_posts: u64,
    /// First-admission debounce mark persisted in the same transaction as the debit.
    pub debounce: Option<(SessionRef, DebounceMark)>,
}

/// Request to atomically claim an expired/open breaker probe lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimProbeRequest {
    /// Canonical endpoint identity.
    pub endpoint_key: String,
    /// Breaker tuning parameters.
    pub params: BreakerParams,
    /// Unique owner identifier for the probe lease.
    pub owner: String,
    /// Current timestamp in milliseconds.
    pub now_ms: i64,
}

/// Granted half-open probe lease metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedProbe {
    /// Persisted half-open breaker state.
    pub breaker: BreakerState,
    /// Granted lease owner.
    pub owner: String,
    /// Granted monotonic fence epoch.
    pub epoch: u64,
}

/// Optional lease owner and monotonic epoch fencing breaker completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakerFence {
    /// Optional half-open lease owner (`None` when admitted in `Closed`).
    pub owner: Option<String>,
    /// Captured fence epoch.
    pub epoch: u64,
    /// Inclusive lease deadline when half-open.
    pub lease_until_ms: Option<i64>,
}

impl BreakerFence {
    /// Captures the admitted closed epoch or the returned live probe lease.
    pub fn capture(state: &BreakerState) -> Self {
        match &state.mode {
            skill_issue_domain::breaker::BreakerMode::HalfOpen(lease) => Self {
                owner: Some(lease.owner.clone()),
                epoch: lease.epoch,
                lease_until_ms: Some(lease.lease_until_ms),
            },
            _ => Self {
                owner: None,
                epoch: state.epoch,
                lease_until_ms: None,
            },
        }
    }

    /// Returns the operation deadline clamped to the inclusive probe lease.
    pub fn deadline(&self, operation_deadline_ms: u64) -> u64 {
        self.lease_until_ms.map_or(operation_deadline_ms, |lease| {
            operation_deadline_ms.min(u64::try_from(lease).unwrap_or(0))
        })
    }
}

/// Fenced breaker completion request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakerFinalizeRequest {
    /// Canonical endpoint identity.
    pub endpoint_key: String,
    /// Breaker tuning parameters.
    pub params: BreakerParams,
    /// Captured lease owner and fence epoch.
    pub fence: BreakerFence,
    /// Consumed permit authorizing this completion. Only a lease release can omit it.
    pub permit: Option<CommittedPermit>,
    /// Classified outcome (`Http429`, `Auth`, `Success`, etc.).
    pub outcome: CompletionOutcome,
    /// Current timestamp in milliseconds.
    pub now_ms: i64,
}
