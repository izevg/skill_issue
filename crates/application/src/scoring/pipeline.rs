//! Shared `/v1/systemone` execution engine enforcing auth, cache, breaker, permits, and fallback.

use skill_issue_domain::breaker::{
    BatchReduction, BreakerMode, BreakerParams, BreakerState, CompletionOutcome, TripOrigin,
    allow_request, claim_probe, reduce_batch_outcomes,
};
use skill_issue_domain::governor::{
    AbstractCacheKey, AuthorizationState, CacheBatch, CachedObservation, DecisionInputs,
    GovernorDecision, GrantRequest, InvocationConfig, OperationScope, OwnerState, SkipReason,
    batch_complete_and_valid, cache_is_fresh, decide,
};

use super::key_builder::{KeyBuildParams, build_noul_key};
use super::phase::{ActiveLease, PhaseMode, PhaseState, finalize_breaker, run_phase};
use crate::ApplicationError;
use crate::ports::{
    ClockPort, EndpointPrivacyPolicy, ScoredCandidateItem, ScorerCachePort, StateStorePort,
    SystemOneEndpointConfig, SystemOneScorerPort,
};

/// Shared port dependencies injected into the scoring engine.
pub struct ScoringDeps<'a> {
    /// Durable store holding ledger and breaker state.
    pub store: &'a dyn StateStorePort,
    /// Disposable `scores.sqlite3` cache.
    pub cache: &'a dyn ScorerCachePort,
    /// Single `/v1/systemone` wire transport.
    pub scorer: &'a dyn SystemOneScorerPort,
    /// Injected clock source.
    pub clock: &'a dyn ClockPort,
}

/// Complete specification of one logical scoring batch.
pub struct BatchRequest<'a> {
    /// Validated endpoint config.
    pub endpoint: &'a SystemOneEndpointConfig,
    /// Endpoint privacy policy.
    pub privacy: &'a EndpointPrivacyPolicy,
    /// Effective governor limits.
    pub invocation: &'a InvocationConfig,
    /// Circuit breaker tuning parameters.
    pub breaker_params: BreakerParams,
    /// Authenticated caller scope for permit accounting.
    pub scope: OperationScope,
    /// True for push hooks, false for pull search / online eval.
    pub is_push: bool,
    /// Scope digest partitioning `scores.sqlite3`.
    pub scope_digest: &'a str,
    /// Scoped catalog fingerprint.
    pub catalog_fingerprint: &'a str,
    /// Pre-redacted and budgeted judge state.
    pub rendered_state: &'a str,
    /// Ordered opaque-handle candidates.
    pub candidates: &'a [ScoredCandidateItem],
    /// Inclusive operation deadline in milliseconds.
    pub deadline_ms: u64,
    /// True when push debounce matched the previous admitted batch.
    pub debounced: bool,
}

/// Successful scoring output from cache or live `/v1/systemone` execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRunOutput {
    /// Mode that produced the observations (`"noul"` or `"choice"`).
    pub mode: &'static str,
    /// Validated numeric observations.
    pub observations: Vec<CachedObservation>,
    /// True when served from `scores.sqlite3` with zero HTTP debit.
    pub from_cache: bool,
    /// True when at least one chunk failed in a tolerated partial batch.
    pub partial_batch: bool,
    /// True when a best-effort cache write failed after fenced acceptance.
    pub cache_write_degraded: bool,
    /// Canonical key representing the admitted batch (used for debounce tracking).
    pub batch_key_label: String,
    /// Physical POST count emitted during this run.
    pub posts_sent: u32,
}

/// Local skip or upstream error classification returned when scoring did not produce a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchRunError {
    /// Request skipped locally by governor policy or budget.
    Skipped(SkipReason),
    /// Upstream HTTP 401/403 or active auth-origin breaker denial.
    AuthFailed(String),
    /// Local transport policy denial (redirect, cleartext non-loopback, TLS failure).
    TransportPolicyDenied(String),
    /// Transient transport/timeout/5xx/429 failure.
    Transport(String),
    /// Bad response shape or exhausted unsupported fallback.
    BadResponse(String),
    /// Durable state store failure preventing safe permit debit.
    StoreError(ApplicationError),
}

/// Top-level result of executing `run_scored_batch`.
pub type ScoringOutcome = Result<BatchRunOutput, BatchRunError>;

/// Attempts a best-effort cache write and returns `false` on disposable cache errors.
pub fn try_write_cache(cache: &dyn ScorerCachePort, batch: &CacheBatch) -> bool {
    match cache.put_cached_batch(batch) {
        Ok(()) => true,
        Err(_err) => false,
    }
}

fn read_cache_best_effort(
    cache: &dyn ScorerCachePort,
    key: &AbstractCacheKey,
) -> Option<CacheBatch> {
    cache.get_cached_batch(key).unwrap_or_default()
}

fn auth_state_for_breaker(breaker: &BreakerState, now_ms: u64) -> AuthorizationState {
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    if breaker.trip_origin == Some(TripOrigin::Auth) && !allow_request(breaker, now_i64) {
        AuthorizationState::AuthDenied
    } else {
        AuthorizationState::Authorized
    }
}

fn make_batch_key(req: &BatchRequest<'_>, mode: &str) -> AbstractCacheKey {
    build_noul_key(&KeyBuildParams {
        endpoint_key: &req.endpoint.canonical_identity(),
        model_pin: &req.endpoint.model_pin,
        policy_revision: req.privacy.policy_revision,
        scope_digest: req.scope_digest,
        catalog_fingerprint: req.catalog_fingerprint,
        mode,
        rendered_state: req.rendered_state,
        candidates: req.candidates,
    })
}

fn claim_if_needed(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    breaker: BreakerState,
) -> Result<ActiveLease, BatchRunError> {
    let now_ms = deps.clock.now_ms();
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    if breaker.retry_until_ms > now_i64 {
        return Err(BatchRunError::Skipped(SkipReason::RetryAfter));
    }
    match breaker.mode {
        BreakerMode::Closed => Ok(ActiveLease {
            owner: None,
            epoch: breaker.epoch,
            breaker,
        }),
        BreakerMode::Open | BreakerMode::HalfOpen(_) => {
            let owner = format!("op-{now_ms}-{}", breaker.epoch);
            let claimed = claim_probe(&breaker, req.breaker_params, &owner, now_i64)
                .ok_or(BatchRunError::Skipped(SkipReason::BreakerDenied))?;
            deps.store
                .save_breaker(&req.endpoint.canonical_identity(), &claimed)
                .map_err(BatchRunError::StoreError)?;
            Ok(ActiveLease {
                owner: Some(owner),
                epoch: claimed.epoch,
                breaker: claimed,
            })
        }
    }
}

fn completion_for_reduction(red: BatchReduction) -> CompletionOutcome {
    match red {
        BatchReduction::Complete | BatchReduction::PartialBatch => CompletionOutcome::Success,
        BatchReduction::PolicyDenied => CompletionOutcome::LocalPolicyDenied,
        BatchReduction::Auth => CompletionOutcome::Auth,
        BatchReduction::Transport => CompletionOutcome::Transport,
        BatchReduction::Unsupported | BatchReduction::BadResponse => CompletionOutcome::Parse,
    }
}

fn error_for_reduction(red: BatchReduction, detail: String) -> BatchRunError {
    match red {
        BatchReduction::PolicyDenied => BatchRunError::TransportPolicyDenied(detail),
        BatchReduction::Auth => BatchRunError::AuthFailed(detail),
        BatchReduction::Transport => BatchRunError::Transport(detail),
        BatchReduction::Unsupported => BatchRunError::BadResponse(format!("unsupported: {detail}")),
        BatchReduction::BadResponse => BatchRunError::BadResponse(detail),
        BatchReduction::Complete | BatchReduction::PartialBatch => {
            BatchRunError::BadResponse("unexpected reduction".into())
        }
    }
}

fn finish_valid_batch(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    mode: &'static str,
    key: &AbstractCacheKey,
    phase: PhaseState,
    partial: bool,
) -> BatchRunOutput {
    let valid_complete = !partial && batch_complete_and_valid(&phase.observations, key);
    let cache_ok = if valid_complete && req.invocation.cache_ttl_ms > 0 {
        try_write_cache(
            deps.cache,
            &CacheBatch {
                key: key.clone(),
                created_ms: deps.clock.now_ms(),
                ttl_ms: req.invocation.cache_ttl_ms,
                observations: phase.observations.clone(),
            },
        )
    } else {
        true
    };
    BatchRunOutput {
        mode,
        observations: phase.observations,
        from_cache: false,
        partial_batch: partial,
        cache_write_degraded: !cache_ok,
        batch_key_label: key.authorized_request_bodies.join("|"),
        posts_sent: phase.posts_sent,
    }
}

fn check_governor_and_cache(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    key: &AbstractCacheKey,
    breaker: &BreakerState,
) -> Result<Option<BatchRunOutput>, BatchRunError> {
    let now_ms = deps.clock.now_ms();
    let ledger = deps
        .store
        .load_ledger()
        .map_err(BatchRunError::StoreError)?;
    let auth_state = auth_state_for_breaker(breaker, now_ms);
    let cached = if auth_state == AuthorizationState::Authorized {
        read_cache_best_effort(deps.cache, key)
    } else {
        None
    };
    let grant_req = GrantRequest {
        scope: req.scope.clone(),
        now_ms,
        retry_until_ms: u64::try_from(breaker.retry_until_ms.max(0)).unwrap_or(0),
        breaker_allowed: allow_request(breaker, i64::try_from(now_ms).unwrap_or(i64::MAX)),
        deadline_ms: req.deadline_ms,
        durable_available: true,
        config: *req.invocation,
    };
    let decision = decide(&DecisionInputs {
        config: req.invocation,
        is_push: req.is_push,
        is_duplicate: false,
        stable_ack: false,
        empty_candidates: req.candidates.is_empty(),
        debounced: req.debounced,
        preflight_authorized: req.privacy.allow_current_request
            && req.privacy.allow_catalog_metadata,
        auth_state,
        owner_state: OwnerState::Idle,
        request_key: key,
        cached: cached.as_ref(),
        ledger: &ledger,
        grant_req: &grant_req,
    });
    match decision {
        GovernorDecision::ServeCache => Ok(cached.map(|batch| BatchRunOutput {
            mode: "noul",
            observations: batch.observations,
            from_cache: true,
            partial_batch: false,
            cache_write_degraded: false,
            batch_key_label: key.authorized_request_bodies.join("|"),
            posts_sent: 0,
        })),
        GovernorDecision::SkipLocal(SkipReason::AuthFailed) => Err(BatchRunError::AuthFailed(
            "auth-origin breaker denial".into(),
        )),
        GovernorDecision::SkipLocal(SkipReason::BreakerDenied)
            if grant_req.retry_until_ms > now_ms =>
        {
            Err(BatchRunError::Skipped(SkipReason::RetryAfter))
        }
        GovernorDecision::SkipLocal(reason) => Err(BatchRunError::Skipped(reason)),
        GovernorDecision::CallScorer { .. } => Ok(None),
    }
}

fn finalize_phase_outcome(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &ActiveLease,
    mode: &'static str,
    key: &AbstractCacheKey,
    phase: PhaseState,
) -> ScoringOutcome {
    let red = reduce_batch_outcomes(&phase.outcomes);
    finalize_breaker(
        deps,
        req,
        lease,
        completion_for_reduction(red),
        phase.embargoed,
    );
    match red {
        BatchReduction::Complete => Ok(finish_valid_batch(deps, req, mode, key, phase, false)),
        BatchReduction::PartialBatch => Ok(finish_valid_batch(deps, req, mode, key, phase, true)),
        other => Err(error_for_reduction(
            other,
            phase.first_detail.unwrap_or_default(),
        )),
    }
}

fn try_choice_fallback(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    prior_posts: u32,
) -> ScoringOutcome {
    let choice_key = make_batch_key(req, "choice");
    if let Some(batch) = read_cache_best_effort(deps.cache, &choice_key)
        && cache_is_fresh(&batch, deps.clock.now_ms(), req.invocation.cache_ttl_ms)
        && batch_complete_and_valid(&batch.observations, &choice_key)
    {
        finalize_breaker(deps, req, lease, CompletionOutcome::Success, false);
        return Ok(BatchRunOutput {
            mode: "choice",
            observations: batch.observations,
            from_cache: true,
            partial_batch: false,
            cache_write_degraded: false,
            batch_key_label: choice_key.authorized_request_bodies.join("|"),
            posts_sent: prior_posts,
        });
    }
    let mut choice_phase = run_phase(deps, req, lease, PhaseMode::Choice)?;
    choice_phase.posts_sent += prior_posts;
    finalize_phase_outcome(deps, req, lease, "choice", &choice_key, choice_phase)
}

/// Runs the unified scoring pipeline for push, pull search, and online eval.
pub fn run_scored_batch(deps: &ScoringDeps<'_>, req: &BatchRequest<'_>) -> ScoringOutcome {
    let noul_key = make_batch_key(req, "noul");
    let breaker = deps
        .store
        .load_breaker(&req.endpoint.canonical_identity())
        .map_err(BatchRunError::StoreError)?;
    if let Some(hit) = check_governor_and_cache(deps, req, &noul_key, &breaker)? {
        return Ok(hit);
    }
    let mut lease = claim_if_needed(deps, req, breaker)?;
    let noul_phase = run_phase(deps, req, &mut lease, PhaseMode::Noul)?;
    let red = reduce_batch_outcomes(&noul_phase.outcomes);
    if red == BatchReduction::Unsupported && !noul_phase.embargoed {
        return try_choice_fallback(deps, req, &mut lease, noul_phase.posts_sent);
    }
    finalize_phase_outcome(deps, req, &lease, "noul", &noul_key, noul_phase)
}
