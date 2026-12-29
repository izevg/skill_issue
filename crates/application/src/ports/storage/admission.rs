//! Fenced POST admission and breaker completion contracts.

use skill_issue_domain::breaker::{
    BreakerMode, BreakerParams, BreakerState, CompletionOutcome, complete_fenced,
};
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
    /// For auth completion after a concurrent 429, the permit that recorded
    /// the embargo under this same fence and operation.
    pub after_embargo: Option<CommittedPermit>,
    /// Auth permit already observed when a concurrent 429 is finalized.
    /// Its auth trip and the 429 embargo are published atomically.
    pub paired_auth: Option<CommittedPermit>,
    /// Classified outcome (`Http429`, `Auth`, `Success`, etc.).
    pub outcome: CompletionOutcome,
    /// Current timestamp in milliseconds.
    pub now_ms: i64,
}

impl BreakerFinalizeRequest {
    /// Applies the completion after the store validates the permit and fence.
    ///
    /// The store may supply a verified embargo snapshot for auth only. It must
    /// be the post-image of the referenced 429 transition for this operation.
    pub fn complete(
        &self,
        current: &BreakerState,
        verified_embargo: Option<&BreakerState>,
    ) -> Option<BreakerState> {
        (self.after_embargo.is_some() == verified_embargo.is_some()).then_some(())?;
        if let Some(snapshot) = verified_embargo {
            (self.outcome == CompletionOutcome::Auth
                && snapshot == current
                && self.paired_auth.is_none())
            .then_some(())?;
            return self.auth_with_embargo(current);
        }
        let next = complete_fenced(
            current,
            self.params,
            self.fence.owner.as_deref(),
            self.fence.epoch,
            self.outcome,
            self.now_ms,
        )?;
        if self.paired_auth.is_some() {
            matches!(self.outcome, CompletionOutcome::Http429 { .. }).then_some(())?;
            return self.auth_with_embargo(&next);
        }
        Some(next)
    }

    fn auth_with_embargo(&self, current: &BreakerState) -> Option<BreakerState> {
        self.fence.owner.is_none().then_some(())?;
        // Only a same-operation 429 can precede this auth transition.
        let state = BreakerState {
            mode: BreakerMode::Closed,
            ..current.clone()
        };
        complete_fenced(
            &state,
            self.params,
            None,
            state.epoch,
            CompletionOutcome::Auth,
            self.now_ms,
        )
    }
}
