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

/// Verified session fence revalidated inside the SQLite debit transaction (`B04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebitSessionFence {
    /// Unbound search, doctor probe, or online eval (no session row required).
    Unbound,
    /// Bound push turn requiring exact live `SessionRef`, `prompt_id`, `turn_seq`, and active owner.
    PromptTurn {
        /// Verified session reference including scope and generation.
        session: SessionRef,
        /// Immutable prompt event identifier.
        prompt_id: String,
        /// Expected generation-scoped turn sequence.
        turn_seq: u64,
        /// Active unexpired single-flight owner token.
        owner_token: String,
    },
    /// Bound search requiring exact live `SessionRef` and optional originating turn reservation.
    BoundSearch {
        /// Verified session reference including scope and generation.
        session: SessionRef,
        /// Optional verified originating turn sequence in this generation.
        turn_seq: Option<u64>,
    },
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
    /// Verified session/generation/owner fence for bound scopes (`B04`).
    pub session_fence: DebitSessionFence,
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
            (snapshot == current).then_some(())?;
            return self.complete_after_embargo(current);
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

    fn complete_after_embargo(&self, current: &BreakerState) -> Option<BreakerState> {
        match self.outcome {
            CompletionOutcome::Auth if self.paired_auth.is_none() => {
                self.auth_with_embargo(current)
            }
            CompletionOutcome::Http429 { retry_after_ms } => {
                self.extend_embargo(current, retry_after_ms)
            }
            _ => None,
        }
    }

    fn extend_embargo(
        &self,
        current: &BreakerState,
        retry_after_ms: Option<i64>,
    ) -> Option<BreakerState> {
        self.fence.owner.is_none().then_some(())?;
        let cooldown_until = self.now_ms.saturating_add(self.params.cooldown_ms);
        let header_until = retry_after_ms
            .filter(|delta| delta.is_positive())
            .map_or(cooldown_until, |delta| self.now_ms.saturating_add(delta));
        let mut next = current.clone();
        next.retry_until_ms = current.retry_until_ms.max(cooldown_until).max(header_until);
        if self.paired_auth.is_some() {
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

#[cfg(test)]
mod tests {
    use skill_issue_domain::breaker::TripOrigin;
    use skill_issue_domain::governor::OperationScope;

    use super::*;

    fn consumed_permit(id: u64) -> CommittedPermit {
        CommittedPermit {
            id,
            scope: OperationScope::UnboundSearch {
                operation_id: "search".into(),
            },
            charged_ms: 1_000,
            consumed: true,
        }
    }

    fn auth_after_embargo() -> BreakerFinalizeRequest {
        BreakerFinalizeRequest {
            endpoint_key: "https://scorer.example.com/v1/systemone".into(),
            params: BreakerParams::default(),
            fence: BreakerFence::capture(&BreakerState::closed()),
            permit: Some(consumed_permit(2)),
            after_embargo: Some(consumed_permit(1)),
            paired_auth: None,
            outcome: CompletionOutcome::Auth,
            now_ms: 1_001,
        }
    }

    fn embargo_snapshot() -> BreakerState {
        BreakerState {
            mode: BreakerMode::Open,
            epoch: 1,
            consecutive_failures: 1,
            opened_at_ms: Some(1_000),
            open_until_ms: 61_000,
            retry_until_ms: 121_000,
            trip_origin: Some(TripOrigin::Transport),
        }
    }

    #[test]
    fn completion_rejects_a_superseded_embargo_snapshot() {
        let request = auth_after_embargo();
        let verified = embargo_snapshot();
        let current = BreakerState {
            epoch: 2,
            ..verified.clone()
        };

        let result = request.complete(&current, Some(&verified));

        assert_eq!(result, None);
    }

    #[test]
    fn completion_rejects_non_auth_outcome_after_embargo() {
        let request = BreakerFinalizeRequest {
            outcome: CompletionOutcome::Success,
            ..auth_after_embargo()
        };
        let verified = embargo_snapshot();

        let result = request.complete(&verified, Some(&verified));

        assert_eq!(result, None);
    }

    #[test]
    fn completion_rejects_paired_auth_after_embargo() {
        let request = BreakerFinalizeRequest {
            paired_auth: Some(consumed_permit(3)),
            ..auth_after_embargo()
        };
        let verified = embargo_snapshot();

        let result = request.complete(&verified, Some(&verified));

        assert_eq!(result, None);
    }

    #[test]
    fn auth_after_verified_embargo_trips_breaker_and_retains_backoff() {
        // Arrange
        let request = auth_after_embargo();
        let verified = embargo_snapshot();

        // Act
        let result = request.complete(&verified, Some(&verified));

        // Assert
        assert_eq!(
            result,
            Some(BreakerState {
                mode: BreakerMode::Open,
                epoch: 2,
                consecutive_failures: 2,
                opened_at_ms: Some(1_001),
                open_until_ms: 61_001,
                retry_until_ms: 121_000,
                trip_origin: Some(TripOrigin::Auth),
            })
        );
    }

    #[test]
    fn a_second_rate_limit_can_extend_verified_embargo() {
        // Arrange
        let request = BreakerFinalizeRequest {
            outcome: CompletionOutcome::Http429 {
                retry_after_ms: Some(180_000),
            },
            ..auth_after_embargo()
        };
        let verified = embargo_snapshot();

        // Act
        let result = request.complete(&verified, Some(&verified));

        // Assert
        assert_eq!(
            result,
            Some(BreakerState {
                retry_until_ms: 181_001,
                ..verified
            })
        );
    }
}
