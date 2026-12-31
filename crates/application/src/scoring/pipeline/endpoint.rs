//! Physical admission and fenced completion shared by batch and serial scoring.

use skill_issue_domain::{
    breaker::{BreakerMode, BreakerParams, BreakerState, CompletionOutcome},
    governor::{CommittedPermit, GrantRequest, InvocationConfig, OperationScope, SkipReason},
};

use super::{ActiveLease, BatchRequest, BatchRunError, ScoringDeps, load_checked_breaker};
use crate::ports::{
    BreakerFence, BreakerFinalizeRequest, ClaimProbeRequest, ClockPort, DebitSessionFence,
    FenceResult, PermitAdmission, PostDebitRequest, ScorerWireOutcome, StateStorePort,
};

/// A single endpoint's trusted clock and durable traffic controls.
pub struct EndpointGate<'a> {
    /// Authority for live admission, lease ownership and completion.
    pub store: &'a dyn StateStorePort,
    /// Physical time source for this endpoint.
    pub clock: &'a dyn ClockPort,
    /// Canonical endpoint and pin identity.
    pub endpoint_key: &'a str,
    /// Breaker settings in effect for this request.
    pub params: BreakerParams,
}

impl<'a> EndpointGate<'a> {
    pub(super) fn for_batch(deps: &ScoringDeps<'a>, req: &BatchRequest<'a>) -> Self {
        Self {
            store: deps.store,
            clock: deps.clock,
            endpoint_key: req.endpoint.canonical_identity(),
            params: req.breaker_params,
        }
    }

    fn now(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }

    pub(super) fn claim(&self, breaker: &BreakerState) -> Result<ActiveLease, BatchRunError> {
        let now = self.now();
        if breaker.retry_until_ms > now {
            return Err(BatchRunError::Skipped(SkipReason::RetryAfter));
        }
        let claimed;
        let state = if breaker.mode == BreakerMode::Closed {
            breaker
        } else {
            let probe = self
                .store
                .claim_breaker_probe(&ClaimProbeRequest {
                    endpoint_key: self.endpoint_key.to_owned(),
                    params: self.params,
                    owner: format!("op-{now}-{}", breaker.epoch),
                    now_ms: now,
                })
                .map_err(BatchRunError::StoreError)?;
            let Some(probe) = probe else {
                load_checked_breaker(self.store, self.endpoint_key, now, None)?;
                return Err(BatchRunError::Skipped(SkipReason::BreakerDenied));
            };
            claimed = probe.breaker;
            &claimed
        };
        Ok(ActiveLease {
            fence: BreakerFence::capture(state),
            last_permit: None,
            embargo_permit: None,
            auth_finalized: false,
            retry_until_ms: state.retry_until_ms,
        })
    }

    /// Runs a serial, unbound POST under one physical permit and its original fence.
    pub fn send(
        &self,
        scope: OperationScope,
        invocation: &InvocationConfig,
        remaining_ms: u64,
        send: impl FnOnce(CommittedPermit, BreakerFence, u64) -> ScorerWireOutcome,
    ) -> Result<ScorerWireOutcome, BatchRunError> {
        if remaining_ms == 0 {
            return Err(BatchRunError::Skipped(SkipReason::DeadlineExpired));
        }
        let deadline = self.clock.now_ms().saturating_add(remaining_ms);
        let breaker = load_checked_breaker(self.store, self.endpoint_key, self.now(), None)?;
        let lease = self.claim(&breaker)?;
        let deadline_ms = lease.fence.deadline(deadline);
        let debit = PostDebitRequest {
            endpoint_key: self.endpoint_key.to_owned(),
            grant: GrantRequest {
                scope,
                now_ms: self.clock.now_ms(),
                retry_until_ms: u64::try_from(lease.retry_until_ms).unwrap_or(0),
                breaker_allowed: true,
                deadline_ms,
                durable_available: true,
                config: *invocation,
            },
            fence: lease.fence.clone(),
            session_fence: DebitSessionFence::Unbound,
            required_posts: 1,
            debounce: None,
        };
        let permit = match admit(self.store, &debit) {
            Ok(permit) => permit,
            Err(error) => {
                self.release_probe(&lease)?;
                return Err(error);
            }
        };
        let wire = send(permit.clone(), lease.fence.clone(), deadline_ms);
        let now = self.now();
        self.finish_at(&lease, Some(permit), self.completion(&wire, now), now)?;
        Ok(wire)
    }

    fn completion(&self, wire: &ScorerWireOutcome, now: i64) -> CompletionOutcome {
        use ScorerWireOutcome as Wire;
        match wire {
            Wire::Scores(_) => CompletionOutcome::Success,
            Wire::Unsupported { .. } | Wire::ParseError(_) => CompletionOutcome::Parse,
            Wire::AuthError { .. } => CompletionOutcome::Auth,
            Wire::Http429 { retry_after_raw } => self.embargo(retry_after_raw.as_deref(), now),
            Wire::Http5xx { .. } => CompletionOutcome::Http5xx,
            Wire::Timeout => CompletionOutcome::Timeout,
            Wire::Transport(_) => CompletionOutcome::Transport,
            Wire::TransportPolicyDenied(denial) => denial.completion(),
            Wire::Skipped(_) => CompletionOutcome::LocalPolicyDenied,
        }
    }

    fn embargo(&self, raw: Option<&str>, now: i64) -> CompletionOutcome {
        let (outcome, diagnostic) =
            crate::scoring::phase::retry_after_outcome(raw, now, self.params.cooldown_ms);
        if let Some(diagnostic) = diagnostic {
            eprintln!("{diagnostic}");
        }
        outcome
    }

    pub(super) fn release_probe(&self, lease: &ActiveLease) -> Result<(), BatchRunError> {
        if lease.fence.owner.is_none() || lease.embargo_permit.is_some() {
            return Ok(());
        }
        // A lost lease needs no release. Preserve the original denial and any prior debit.
        match self.finish_at(
            lease,
            None,
            CompletionOutcome::LocalPolicyDenied,
            self.now(),
        ) {
            Err(BatchRunError::StaleFence) => Ok(()),
            result => result,
        }
    }

    pub(super) fn finish(
        &self,
        lease: &ActiveLease,
        outcome: CompletionOutcome,
    ) -> Result<(), BatchRunError> {
        self.finish_at(lease, lease.last_permit.clone(), outcome, self.now())
    }

    fn finish_at(
        &self,
        lease: &ActiveLease,
        permit: Option<CommittedPermit>,
        outcome: CompletionOutcome,
        now_ms: i64,
    ) -> Result<(), BatchRunError> {
        let request = BreakerFinalizeRequest {
            endpoint_key: self.endpoint_key.to_owned(),
            params: self.params,
            fence: lease.fence.clone(),
            permit,
            after_embargo: lease
                .embargo_permit
                .clone()
                .filter(|_| outcome == CompletionOutcome::Auth),
            paired_auth: None,
            outcome,
            now_ms,
        };
        match self
            .store
            .finalize_breaker_outcome(&request)
            .map_err(BatchRunError::StoreError)?
        {
            FenceResult::Accepted(_) => Ok(()),
            FenceResult::StaleFence => Err(BatchRunError::StaleFence),
        }
    }
}

pub(in crate::scoring) fn admit(
    store: &dyn StateStorePort,
    request: &PostDebitRequest,
) -> Result<CommittedPermit, BatchRunError> {
    match store
        .admit_and_consume_post_permit(request)
        .map_err(BatchRunError::StoreError)?
    {
        PermitAdmission::Admitted(permit) => Ok(permit),
        PermitAdmission::AuthOrigin => Err(BatchRunError::AuthFailed(
            "auth-origin breaker denial".into(),
        )),
        PermitAdmission::TransportOrigin => Err(BatchRunError::Skipped(SkipReason::BreakerDenied)),
        PermitAdmission::Denied(SkipReason::BreakerDenied) => Err(BatchRunError::StaleFence),
        PermitAdmission::Denied(reason) => Err(BatchRunError::Skipped(reason)),
    }
}
