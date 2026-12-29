//! Shared `/v1/systemone` execution engine enforcing privacy, auth, cache, breaker, and fallback.

use skill_issue_domain::breaker::{
    BatchReduction, BreakerMode, BreakerParams, BreakerState, CompletionOutcome,
    reduce_batch_outcomes,
};
use skill_issue_domain::governor::{
    AbstractCacheKey, CacheBatch, CachedObservation, InvocationConfig, InvocationProfile,
    OperationScope, SkipReason, batch_complete_and_valid, cache_is_fresh,
};

use super::key_builder::{ApprovedJudgeState, KeyBuildParams, build_mode_key};
use super::observe_telemetry;
use super::phase::{ActiveLease, PhaseMode, PhaseState, finalize_breaker, run_phase};
use crate::ApplicationError;
use crate::ports::{
    BreakerFence, ClaimProbeRequest, ClockPort, ConfigPort, DebitSessionFence,
    EndpointPrivacyPolicy, RuntimeTelemetry, ScoredCandidateItem, ScorerCachePort, StateStorePort,
    SystemOneEndpointConfig, SystemOneScorerPort,
};

mod authorization;
pub(super) use authorization::authorize_batch;
use authorization::load_checked_breaker;

/// Shared port dependencies injected into the scoring engine.
pub struct ScoringDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Disposable `scores.sqlite3` cache.
    pub cache: &'a dyn ScorerCachePort,
    /// Single `/v1/systemone` wire transport.
    pub scorer: &'a dyn SystemOneScorerPort,
    /// Config port for per-POST privacy reauthorization.
    pub config: &'a dyn ConfigPort,
    /// Injected clock source.
    pub clock: &'a dyn ClockPort,
}

/// Complete specification of one logical scoring batch.
pub struct BatchRequest<'a> {
    /// Validated endpoint config.
    pub endpoint: &'a SystemOneEndpointConfig,
    /// Endpoint privacy policy snapshot captured at preflight.
    pub privacy: &'a EndpointPrivacyPolicy,
    /// Effective governor limits.
    pub invocation: &'a InvocationConfig,
    /// Circuit breaker tuning parameters.
    pub breaker_params: BreakerParams,
    /// Authenticated caller scope for permit accounting.
    pub scope: OperationScope,
    /// Verified session/generation/owner fence rechecked inside SQLite debit transaction (`B04`).
    pub session_fence: DebitSessionFence,
    /// Scope digest partitioning `scores.sqlite3`.
    pub scope_digest: &'a str,
    /// Scoped catalog fingerprint.
    pub catalog_fingerprint: &'a str,
    /// Pre-redacted and budgeted judge state.
    pub rendered_state: &'a ApprovedJudgeState,
    /// Ordered redacted opaque-handle candidates.
    pub candidates: &'a [ScoredCandidateItem],
    /// Inclusive operation deadline in milliseconds.
    pub deadline_ms: u64,
    /// Verified push session for first-admission debounce accounting.
    pub debounce_session: Option<&'a skill_issue_domain::session::SessionRef>,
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
    /// True ONLY when every authorized shortlisted candidate has a valid observation (`M12`).
    pub complete_coverage: bool,
    /// True when a best-effort cache write failed after fenced acceptance.
    pub cache_write_degraded: bool,
    /// Physical POST count emitted during this run.
    pub posts_sent: u32,
}

/// Result of preflight authorization, cache lookup, and debounce classification (`M04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightOutcome {
    /// Served directly from validated fresh cache with zero live ownership or debit.
    Cached(BatchRunOutput),
    /// Authorized and uncached; caller may acquire live-send ownership and invoke live scoring.
    Ready {
        /// Breaker state observed during authorization.
        breaker: BreakerState,
        /// Primary `noul` cache key for the live batch.
        noul_key: Box<AbstractCacheKey>,
    },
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
    /// Half-open lease or epoch fence rejected the completion.
    StaleFence,
    /// Durable state store failure preventing safe permit debit or commit.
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

fn read_valid_cache(
    cache: &dyn ScorerCachePort,
    key: &AbstractCacheKey,
    now_ms: u64,
    ttl_ms: u64,
) -> Option<CacheBatch> {
    if ttl_ms == 0 {
        return None;
    }
    let found = cache.get_cached_batch(key).unwrap_or_default()?;
    (found.key == *key
        && cache_is_fresh(&found, now_ms, ttl_ms)
        && batch_complete_and_valid(&found.observations, key))
    .then_some(found)
}

fn make_batch_key(req: &BatchRequest<'_>, mode: &str) -> AbstractCacheKey {
    build_mode_key(&KeyBuildParams {
        endpoint_key: req.endpoint.canonical_identity(),
        model_pin: req.endpoint.model_pin(),
        policy_revision: req.privacy.policy_revision,
        scope_digest: req.scope_digest,
        catalog_fingerprint: req.catalog_fingerprint,
        mode,
        rendered_state: req.rendered_state,
        candidates: req.candidates,
    })
}

fn check_debounce(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    key: &AbstractCacheKey,
) -> Result<(), BatchRunError> {
    let session = req.debounce_session.filter(|_| {
        req.invocation.profile == InvocationProfile::Adaptive && req.invocation.debounce_ms > 0
    });
    let Some(session) = session else {
        return Ok(());
    };
    let expected_digest = deps.cache.batch_key_digest(key);
    let matched = deps
        .store
        .load_debounce_mark(session)
        .map_err(BatchRunError::StoreError)?
        .is_some_and(|mark| {
            mark.generation == session.generation
                && mark.batch_digest == expected_digest
                && deps.clock.now_ms().saturating_sub(mark.admitted_ms) < req.invocation.debounce_ms
        });
    if matched {
        return Err(BatchRunError::Skipped(SkipReason::Debounced));
    }
    Ok(())
}

fn claim_if_needed(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    breaker: &BreakerState,
) -> Result<ActiveLease, BatchRunError> {
    let now_ms = deps.clock.now_ms();
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    if breaker.retry_until_ms > now_i64 {
        return Err(BatchRunError::Skipped(SkipReason::RetryAfter));
    }
    match breaker.mode {
        BreakerMode::Closed => Ok(ActiveLease {
            fence: BreakerFence::capture(breaker),
            last_permit: None,
            embargo_permit: None,
            auth_finalized: false,
            retry_until_ms: breaker.retry_until_ms,
        }),
        BreakerMode::Open | BreakerMode::HalfOpen(_) => {
            let owner = format!("op-{now_ms}-{}", breaker.epoch);
            let endpoint_key = req.endpoint.canonical_identity();
            let claimed = deps
                .store
                .claim_breaker_probe(&ClaimProbeRequest {
                    endpoint_key: endpoint_key.to_string(),
                    params: req.breaker_params,
                    owner: owner.clone(),
                    now_ms: now_i64,
                })
                .map_err(BatchRunError::StoreError)?;
            let Some(claimed) = claimed else {
                load_checked_breaker(deps, endpoint_key, now_i64, None)?;
                return Err(BatchRunError::Skipped(SkipReason::BreakerDenied));
            };
            Ok(ActiveLease {
                fence: BreakerFence::capture(&claimed.breaker),
                last_permit: None,
                embargo_permit: None,
                auth_finalized: false,
                retry_until_ms: claimed.breaker.retry_until_ms,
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

fn finalize_phase_outcome(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    mode: &'static str,
    key: &AbstractCacheKey,
    phase: PhaseState,
) -> ScoringOutcome {
    let red = reduce_batch_outcomes(&phase.outcomes);
    if red == BatchReduction::Auth {
        lease.last_permit = phase.auth_permit.clone();
    }
    if (red == BatchReduction::Auth && !lease.auth_finalized) || !phase.embargoed {
        finalize_breaker(
            deps,
            req.endpoint.canonical_identity(),
            req.breaker_params,
            lease,
            completion_for_reduction(red),
        )?;
        lease.fence.owner = None;
    }
    match red {
        BatchReduction::Complete => Ok(finish_valid_batch(deps, req, mode, key, phase, false)),
        BatchReduction::PartialBatch => Ok(finish_valid_batch(deps, req, mode, key, phase, true)),
        other => Err(error_for_reduction(
            other,
            phase
                .detail
                .map(|(_, _, detail)| detail)
                .unwrap_or_default(),
        )),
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
    let complete_coverage = !partial && batch_complete_and_valid(&phase.observations, key);
    let cache_ok = if complete_coverage && req.invocation.cache_ttl_ms > 0 {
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
        partial_batch: partial || !complete_coverage,
        complete_coverage,
        cache_write_degraded: !cache_ok,
        posts_sent: phase.posts_sent,
    }
}

fn try_choice_fallback(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    prior_posts: u32,
) -> ScoringOutcome {
    authorize_batch(deps, req, Some(&lease.fence))?;
    let choice_key = make_batch_key(req, "choice");
    let cached = read_valid_cache(
        deps.cache,
        &choice_key,
        deps.clock.now_ms(),
        req.invocation.cache_ttl_ms,
    );
    record_cache_lookup(deps, req, cached.is_some());
    if let Some(batch) = cached {
        if lease.fence.owner.is_some() {
            finalize_breaker(
                deps,
                req.endpoint.canonical_identity(),
                req.breaker_params,
                lease,
                CompletionOutcome::LocalPolicyDenied,
            )?;
        }
        return Ok(BatchRunOutput {
            mode: "choice",
            observations: batch.observations,
            from_cache: true,
            partial_batch: false,
            complete_coverage: true,
            cache_write_degraded: false,
            posts_sent: prior_posts,
        });
    }
    let mut choice_phase = run_phase(deps, req, lease, PhaseMode::Choice, None)?;
    choice_phase.posts_sent += prior_posts;
    finalize_phase_outcome(deps, req, lease, "choice", &choice_key, choice_phase)
}

fn serve_cached_noul(
    deps: &ScoringDeps<'_>,
    key: &AbstractCacheKey,
    now_ms: u64,
    ttl_ms: u64,
) -> Option<BatchRunOutput> {
    let batch = read_valid_cache(deps.cache, key, now_ms, ttl_ms)?;
    Some(BatchRunOutput {
        mode: "noul",
        observations: batch.observations,
        from_cache: true,
        partial_batch: false,
        complete_coverage: true,
        cache_write_degraded: false,
        posts_sent: 0,
    })
}

fn should_fallback_choice(phase: &PhaseState) -> bool {
    reduce_batch_outcomes(&phase.outcomes) == BatchReduction::Unsupported
}

/// Runs authorization, cache lookup, and debounce check BEFORE acquiring live-send ownership (`M04`).
pub fn preflight_and_check_cache(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
) -> Result<PreflightOutcome, BatchRunError> {
    if req.candidates.is_empty() {
        return Err(BatchRunError::Skipped(SkipReason::Empty));
    }
    let breaker = authorize_batch(deps, req, None)?;
    let now_ms = deps.clock.now_ms();
    let noul_key = make_batch_key(req, "noul");
    let cached = serve_cached_noul(deps, &noul_key, now_ms, req.invocation.cache_ttl_ms);
    record_cache_lookup(deps, req, cached.is_some());
    if let Some(hit) = cached {
        return Ok(PreflightOutcome::Cached(hit));
    }
    check_debounce(deps, req, &noul_key)?;
    Ok(PreflightOutcome::Ready {
        breaker,
        noul_key: Box::new(noul_key),
    })
}

fn record_cache_lookup(deps: &ScoringDeps<'_>, req: &BatchRequest<'_>, hit: bool) {
    if req.invocation.cache_ttl_ms != 0 {
        observe_telemetry(deps, req, RuntimeTelemetry::CacheLookup { hit });
    }
}

/// Executes live `/v1/systemone` scoring after preflight, cache miss, and optional live-owner claim.
pub fn run_live_scored_batch(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    breaker: &BreakerState,
    noul_key: &AbstractCacheKey,
) -> ScoringOutcome {
    let mut lease = claim_if_needed(deps, req, breaker)?;
    let result = run_live_batch(deps, req, &mut lease, noul_key);
    if result.is_err() {
        release_failed_probe(deps, req, &mut lease)?;
    }
    result
}

/// Runs the unified scoring pipeline for push, pull search, and online eval.
pub fn run_scored_batch(deps: &ScoringDeps<'_>, req: &BatchRequest<'_>) -> ScoringOutcome {
    match preflight_and_check_cache(deps, req)? {
        PreflightOutcome::Cached(hit) => Ok(hit),
        PreflightOutcome::Ready { breaker, noul_key } => {
            run_live_scored_batch(deps, req, &breaker, &noul_key)
        }
    }
}

fn release_failed_probe(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
) -> Result<(), BatchRunError> {
    if lease.fence.owner.is_none() || lease.embargo_permit.is_some() {
        return Ok(());
    }
    lease.last_permit = None;
    finalize_breaker(
        deps,
        req.endpoint.canonical_identity(),
        req.breaker_params,
        lease,
        CompletionOutcome::LocalPolicyDenied,
    )
    .or_else(|error| match error {
        BatchRunError::StaleFence => Ok(()),
        other => Err(other),
    })
}

fn run_live_batch(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    noul_key: &AbstractCacheKey,
) -> ScoringOutcome {
    let phase = run_phase(deps, req, lease, PhaseMode::Noul, Some(noul_key))?;
    if should_fallback_choice(&phase) {
        return try_choice_fallback(deps, req, lease, phase.posts_sent);
    }
    finalize_phase_outcome(deps, req, lease, "noul", noul_key, phase)
}
