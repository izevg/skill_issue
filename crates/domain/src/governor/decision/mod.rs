//! Invocation governor, tightening rules, durable permit ledger, and typed cache checks.

pub mod cache;
pub mod config;
pub mod ledger;

pub use cache::{
    AbstractCacheKey, CacheBatch, CachedObservation, ChoiceCandidateObservation, ChoiceGroup,
    ChoiceGroupObservation, NoulObservation, OrderedCandidateKey, ScoredObservations,
    batch_complete_and_valid, cache_is_fresh, resolve_observations,
};
pub use config::{
    InvocationConfig, InvocationProfile, PostLimit, ProjectInvocationOverride, is_stable_ack,
    worst_case_posts,
};
pub use ledger::{
    AuthorizationState, CommittedPermit, DebitLedger, GrantRequest, OperationScope, OwnerState,
    SkipReason, UsageSnapshot,
};

/// Decision emitted by the pure invocation governor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GovernorDecision {
    /// Skip without cache write or HTTP spend.
    SkipLocal(SkipReason),
    /// Serve validated fresh cache entry (zero debit).
    ServeCache,
    /// Proceed with scorer call using the committed single-use permit and updated ledger.
    CallScorer {
        /// Updated ledger containing the newly granted permit.
        next_ledger: DebitLedger,
        /// Single-use permit required before issuing the HTTP POST.
        permit: CommittedPermit,
    },
}

/// Inputs required for the full first-matching guard decision.
pub struct DecisionInputs<'a> {
    /// Effective governor config.
    pub config: &'a InvocationConfig,
    /// True for push hooks, false for explicit pull.
    pub is_push: bool,
    /// True for duplicate prompt replay.
    pub is_duplicate: bool,
    /// True when a stable anchor exists and text is a `StableAck`.
    pub stable_ack: bool,
    /// True when eligible candidate set or shortlist is empty.
    pub empty_candidates: bool,
    /// True when batch matches last admitted batch within debounce window.
    pub debounced: bool,
    /// True when outbound preflight authorized the request.
    pub preflight_authorized: bool,
    /// Active endpoint auth state (checked before cache lookup).
    pub auth_state: AuthorizationState,
    /// Single-flight owner state.
    pub owner_state: OwnerState,
    /// Typed request cache key.
    pub request_key: &'a AbstractCacheKey,
    /// Optional cached batch candidate.
    pub cached: Option<&'a CacheBatch>,
    /// Current durable debit ledger.
    pub ledger: &'a DebitLedger,
    /// Hard-gate grant request.
    pub grant_req: &'a GrantRequest,
}

fn local_pre_skip(input: &DecisionInputs<'_>) -> Option<SkipReason> {
    let adaptive_push = input.is_push && input.config.profile == InvocationProfile::Adaptive;
    if input.is_duplicate {
        return Some(SkipReason::Duplicate);
    }
    if input.is_push && input.config.profile == InvocationProfile::PullOnly {
        return Some(SkipReason::ObservationOnly);
    }
    if adaptive_push && input.stable_ack {
        return Some(SkipReason::StableAck);
    }
    if input.empty_candidates {
        return Some(SkipReason::Empty);
    }
    if input.auth_state == AuthorizationState::AuthDenied {
        return Some(SkipReason::AuthFailed);
    }
    if !input.preflight_authorized {
        return Some(SkipReason::PreflightDenied);
    }
    None
}

fn is_valid_cache_hit(input: &DecisionInputs<'_>) -> bool {
    if input.config.cache_ttl_ms == 0 {
        return false;
    }
    input.cached.is_some_and(|batch| {
        batch.key == *input.request_key
            && cache_is_fresh(batch, input.grant_req.now_ms, input.config.cache_ttl_ms)
            && batch_complete_and_valid(&batch.observations, input.request_key)
    })
}

/// Pure first-matching invocation governor decision (`THM-GOV-01`, `THM-GOV-02`).
pub fn decide(input: &DecisionInputs<'_>) -> GovernorDecision {
    if let Some(reason) = local_pre_skip(input) {
        return GovernorDecision::SkipLocal(reason);
    }
    if is_valid_cache_hit(input) {
        return GovernorDecision::ServeCache;
    }
    if input.is_push && input.config.profile == InvocationProfile::Adaptive && input.debounced {
        return GovernorDecision::SkipLocal(SkipReason::Debounced);
    }
    if input.owner_state == OwnerState::InFlight {
        return GovernorDecision::SkipLocal(SkipReason::InFlight);
    }
    match input.ledger.grant_permit(input.grant_req) {
        Ok((next_ledger, permit)) => GovernorDecision::CallScorer {
            next_ledger,
            permit,
        },
        Err(reason) => GovernorDecision::SkipLocal(reason),
    }
}
