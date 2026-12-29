//! `doctor` health check and strictly-1-POST fenced synthetic preflight probe.

use skill_issue_domain::breaker::{
    BreakerMode, BreakerParams, BreakerState, CompletionOutcome, TripOrigin, allow_request,
};
use skill_issue_domain::governor::{
    CommittedPermit, GrantRequest, InvocationConfig, OperationScope, SkipReason,
};

mod wire;

use wire::classify_probe_wire;

use crate::ApplicationError;
use crate::ports::{
    BreakerFence, BreakerFinalizeRequest, ClaimProbeRequest, ClockPort, ConfigPort,
    DebitSessionFence, DoctorProbeRequest, FenceResult, GlobalConfig, PermitAdmission,
    PostDebitRequest, ProbeMode, ScorerWireOutcome, StateStorePort, SystemOneEndpointConfig,
    SystemOneScorerPort,
};
use crate::scoring::{load_scoped_config, validate_startup_config};

/// Injected ports required by `run_doctor`.
pub struct DoctorDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Single `/v1/systemone` wire transport.
    pub scorer: &'a dyn SystemOneScorerPort,
    /// Centralized config provider.
    pub config: &'a dyn ConfigPort,
    /// Clock source.
    pub clock: &'a dyn ClockPort,
}

/// Parameters controlling `doctor` execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorRequest {
    /// Canonical project root for effective limit reporting.
    pub project_root: String,
    /// Unique operation ID for the optional 1-POST probe.
    pub operation_id: String,
    /// Fail on warnings/degradations such as `noul_unsupported` or open breaker.
    pub strict: bool,
    /// Explicitly run a live synthetic probe (implied by `strict` or `probe_mode.is_some()`).
    pub probe_scorer: bool,
    /// Optional explicit primitive (`None` defaults to `ProbeMode::Noul` when probing).
    pub probe_mode: Option<ProbeMode>,
}

/// Result of the optional single-POST synthetic probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeStatus {
    /// Probe was not requested.
    NotRun,
    /// Probe skipped because local store health check failed.
    SkippedUnhealthyStore,
    /// Scorer disabled explicitly.
    SkippedDisabled,
    /// Probe succeeded.
    Ok(ProbeMode),
    /// Endpoint returned HTTP 400/404/405/415/422 for `noul` (NO 2nd POST sent!).
    NoulUnsupported {
        /// Observed HTTP status code.
        status: u16,
    },
    /// Probe degraded for a non-fatal reason.
    Degraded {
        /// Reason code (`choice_unsupported`, `invocation_budget`, `transport`, `breaker_open`, etc.).
        reason: &'static str,
        /// Human-readable diagnostic.
        detail: String,
    },
}

/// Structured report emitted by `run_doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    /// Central user config path (`~/.config/skill-issue/config.toml`).
    pub config_path: String,
    /// Effective model pin validated at startup.
    pub model_pin: String,
    /// Canonical `/v1/systemone` request URL.
    pub request_url: String,
    /// Effective invocation governor limits for the active scope.
    pub effective_invocation: InvocationConfig,
    /// True when SQLite WAL and FTS5 are healthy.
    pub store_healthy: bool,
    /// Total active indexed skills.
    pub indexed_skills: usize,
    /// Total validation diagnostics recorded.
    pub issue_count: usize,
    /// Synthetic probe status.
    pub probe_status: ProbeStatus,
    /// Physical POST count spent by `doctor` (strictly 0 or 1).
    pub posts_sent: u32,
}

/// A diagnostic report and any command failure produced by its single probe.
pub struct DoctorDiagnostic {
    pub report: DoctorReport,
    pub failure: Option<ApplicationError>,
}

struct ProbeCtx<'a> {
    endpoint: &'a SystemOneEndpointConfig,
    breaker_params: BreakerParams,
    fence: BreakerFence,
    permit: CommittedPermit,
    mode: ProbeMode,
    strict: bool,
}

fn probe_degraded_or_err(
    strict: bool,
    reason: &'static str,
    detail: &str,
) -> Result<ProbeStatus, ApplicationError> {
    if strict {
        Err(ApplicationError::ScorerUnavailable {
            reason: reason.into(),
            detail: detail.into(),
        })
    } else {
        Ok(ProbeStatus::Degraded {
            reason,
            detail: detail.into(),
        })
    }
}

fn finish_probe_wire(
    deps: &DoctorDeps<'_>,
    ctx: &ProbeCtx<'_>,
    wire: ScorerWireOutcome,
    claim: &mut OpenClaim,
) -> Result<ProbeStatus, ApplicationError> {
    let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    let (completion, result) = classify_probe_wire(
        wire,
        ctx.mode,
        ctx.strict,
        now_i64,
        ctx.breaker_params.cooldown_ms,
    );
    let finalized = deps
        .store
        .finalize_breaker_outcome(&BreakerFinalizeRequest {
            endpoint_key: ctx.endpoint.canonical_identity().to_string(),
            params: ctx.breaker_params,
            fence: ctx.fence.clone(),
            permit: Some(ctx.permit.clone()),
            after_embargo: None,
            paired_auth: None,
            outcome: completion,
            now_ms: now_i64,
        })?;
    claim.settled = true;
    if matches!(finalized, FenceResult::StaleFence) {
        return probe_degraded_or_err(ctx.strict, "stale_fence", "probe breaker fence invalidated");
    }
    result
}

struct OpenClaim {
    fence: BreakerFence,
    retry_until_ms: i64,
    settled: bool,
    /// The single absolute deadline used for admission and transport.
    deadline_ms: u64,
}

fn claim_probe_if_open(
    deps: &DoctorDeps<'_>,
    ep_key: &str,
    breaker: BreakerState,
    params: BreakerParams,
    cfg: &GlobalConfig,
    strict: bool,
) -> Result<Result<OpenClaim, ProbeStatus>, ApplicationError> {
    let now_ms = deps.clock.now_ms();
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    if breaker.trip_origin == Some(TripOrigin::Auth) && !allow_request(&breaker, now_i64) {
        return Err(ApplicationError::ScorerAuthFailed(
            "auth-origin breaker denial".into(),
        ));
    }
    let operation_deadline = now_ms.saturating_add(cfg.timeout_pull_ms);
    if breaker.mode == BreakerMode::Closed {
        return Ok(Ok(OpenClaim::new(&breaker, operation_deadline)));
    }
    let tok = format!("doctor-{now_ms}-{}", breaker.epoch);
    let claimed = deps.store.claim_breaker_probe(&ClaimProbeRequest {
        endpoint_key: ep_key.to_string(),
        params,
        owner: tok.clone(),
        now_ms: now_i64,
    })?;
    match claimed {
        Some(c) => Ok(Ok(OpenClaim::new(&c.breaker, operation_deadline))),
        None => {
            verify_auth_origin(deps, ep_key)?;
            probe_degraded_or_err(
                strict,
                "breaker_open",
                "circuit breaker denied doctor probe",
            )
            .map(Err)
        }
    }
}

impl OpenClaim {
    fn new(state: &BreakerState, operation_deadline: u64) -> Self {
        let fence = BreakerFence::capture(state);
        Self {
            deadline_ms: fence.deadline(operation_deadline),
            fence,
            retry_until_ms: state.retry_until_ms,
            settled: false,
        }
    }
}

fn admit_probe_post(
    deps: &DoctorDeps<'_>,
    ep_key: &str,
    cfg: &GlobalConfig,
    req: &DoctorRequest,
    claim: &OpenClaim,
) -> Result<Result<CommittedPermit, ProbeStatus>, ApplicationError> {
    let debit = deps
        .store
        .admit_and_consume_post_permit(&PostDebitRequest {
            endpoint_key: ep_key.to_string(),
            grant: GrantRequest {
                scope: OperationScope::DoctorProbe {
                    operation_id: req.operation_id.clone(),
                },
                now_ms: deps.clock.now_ms(),
                retry_until_ms: u64::try_from(claim.retry_until_ms.max(0)).unwrap_or(0),
                breaker_allowed: true,
                deadline_ms: claim.deadline_ms,
                durable_available: true,
                config: cfg.invocation,
            },
            fence: claim.fence.clone(),
            session_fence: DebitSessionFence::Unbound,
            required_posts: 1,
            debounce: None,
        })?;
    match debit {
        PermitAdmission::Admitted(permit) => Ok(Ok(permit)),
        PermitAdmission::AuthOrigin => Err(ApplicationError::ScorerAuthFailed(
            "auth-origin breaker denial".into(),
        )),
        PermitAdmission::Denied(SkipReason::Budget) => {
            probe_degraded_or_err(req.strict, "invocation_budget", "probe budget exhausted")
                .map(Err)
        }
        PermitAdmission::Denied(SkipReason::RetryAfter) => {
            probe_degraded_or_err(req.strict, "rate_limited", "HTTP 429 embargo active").map(Err)
        }
        PermitAdmission::Denied(_) | PermitAdmission::TransportOrigin => {
            probe_degraded_or_err(req.strict, "breaker_open", "probe denied by gate").map(Err)
        }
    }
}

fn run_single_probe(
    deps: &DoctorDeps<'_>,
    endpoint: &SystemOneEndpointConfig,
    cfg: &GlobalConfig,
    req: &DoctorRequest,
    posts_sent: &mut u32,
) -> Result<ProbeStatus, ApplicationError> {
    if !cfg.scorer_enabled {
        return Ok(ProbeStatus::SkippedDisabled);
    }
    let ep_key = endpoint.canonical_identity();
    let privacy = deps.config.load_endpoint_privacy(ep_key)?;
    if !privacy.allow_doctor_probe {
        return Err(ApplicationError::PrivacyPolicyBlocked(
            "doctor probe denied by endpoint privacy policy".into(),
        ));
    }
    let mut claim = match claim_probe_if_open(
        deps,
        ep_key,
        deps.store.load_breaker(ep_key)?,
        cfg.breaker,
        cfg,
        req.strict,
    )? {
        Ok(f) => f,
        Err(status) => return Ok(status),
    };
    let result = dispatch_probe(deps, endpoint, cfg, req, &mut claim, posts_sent);
    if claim.fence.owner.is_some() && !claim.settled {
        deps.store
            .finalize_breaker_outcome(&BreakerFinalizeRequest {
                endpoint_key: ep_key.to_string(),
                params: cfg.breaker,
                fence: claim.fence,
                permit: None,
                after_embargo: None,
                paired_auth: None,
                outcome: CompletionOutcome::LocalPolicyDenied,
                now_ms: i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX),
            })?;
    }
    result
}

fn dispatch_probe(
    deps: &DoctorDeps<'_>,
    endpoint: &SystemOneEndpointConfig,
    cfg: &GlobalConfig,
    req: &DoctorRequest,
    claim: &mut OpenClaim,
    posts_sent: &mut u32,
) -> Result<ProbeStatus, ApplicationError> {
    let ep_key = endpoint.canonical_identity();
    let privacy = deps.config.load_endpoint_privacy(ep_key)?;
    if !privacy.allow_doctor_probe || deps.config.load_endpoint_config()? != *endpoint {
        return Err(ApplicationError::PrivacyPolicyBlocked(
            "doctor probe authorization changed".into(),
        ));
    }
    let permit = match admit_probe_post(deps, ep_key, cfg, req, claim)? {
        Ok(permit) => permit,
        Err(status) => return Ok(status),
    };
    let mode = req.probe_mode.unwrap_or(ProbeMode::Noul);
    let wire = deps.scorer.probe_endpoint(&DoctorProbeRequest {
        endpoint: endpoint.clone(),
        mode,
        deadline_ms: claim.deadline_ms,
        permit: permit.clone(),
        fence: claim.fence.clone(),
        allow_auth: privacy.allow_auth,
    });
    *posts_sent = u32::from(!matches!(wire, ScorerWireOutcome::TransportPolicyDenied(_)));
    finish_probe_wire(
        deps,
        &ProbeCtx {
            endpoint,
            breaker_params: cfg.breaker,
            fence: claim.fence.clone(),
            permit,
            mode,
            strict: req.strict,
        },
        wire,
        claim,
    )
}

fn verify_auth_origin(deps: &DoctorDeps<'_>, endpoint_key: &str) -> Result<(), ApplicationError> {
    let breaker = deps.store.load_breaker(endpoint_key)?;
    let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    if breaker.trip_origin == Some(TripOrigin::Auth) && !allow_request(&breaker, now_i64) {
        return Err(ApplicationError::ScorerAuthFailed(
            "auth-origin breaker denial".into(),
        ));
    }
    Ok(())
}

fn dispatch_doctor_probe(
    deps: &DoctorDeps<'_>,
    endpoint: &SystemOneEndpointConfig,
    cfg: &GlobalConfig,
    req: &DoctorRequest,
    wal_and_fts_ok: bool,
    posts_sent: &mut u32,
) -> Result<ProbeStatus, ApplicationError> {
    let should_probe = req.probe_scorer || req.strict || req.probe_mode.is_some();
    if !wal_and_fts_ok {
        if req.strict && should_probe {
            return Err(ApplicationError::StoreCorrupt(
                "local WAL/FTS store unhealthy; probe aborted".into(),
            ));
        }
        return Ok(ProbeStatus::SkippedUnhealthyStore);
    }
    if !cfg.scorer_enabled {
        return Ok(ProbeStatus::SkippedDisabled);
    }
    if should_probe {
        run_single_probe(deps, endpoint, cfg, req, posts_sent)
    } else {
        verify_auth_origin(deps, endpoint.canonical_identity())?;
        Ok(ProbeStatus::NotRun)
    }
}

/// Validates mandatory config, checks durable store health, and runs at most 1 synthetic probe.
pub fn run_doctor(
    deps: &DoctorDeps<'_>,
    req: &DoctorRequest,
) -> Result<DoctorReport, ApplicationError> {
    let diagnostic = run_doctor_diagnostic(deps, req)?;
    diagnostic.failure.map_or(Ok(diagnostic.report), Err)
}

/// Keeps the diagnostic fields available when strict mode rejects a probe.
pub fn run_doctor_diagnostic(
    deps: &DoctorDeps<'_>,
    req: &DoctorRequest,
) -> Result<DoctorDiagnostic, ApplicationError> {
    let (_, endpoint) = validate_startup_config(deps.config)?;
    let cfg = load_scoped_config(deps.config, &req.project_root)?;
    let health = deps.store.health_check()?;
    let mut posts_sent = 0;
    let probe = dispatch_doctor_probe(
        deps,
        &endpoint,
        &cfg,
        req,
        health.wal_and_fts_ok,
        &mut posts_sent,
    );
    let (probe_status, failure) = match probe {
        Ok(status) => (status, None),
        Err(error) => (
            ProbeStatus::Degraded {
                reason: "probe_failed",
                detail: error.to_string(),
            },
            Some(error),
        ),
    };
    let report = DoctorReport {
        config_path: cfg.config_path,
        model_pin: endpoint.model_pin().to_string(),
        request_url: endpoint.request_url(),
        effective_invocation: cfg.invocation,
        store_healthy: health.wal_and_fts_ok,
        indexed_skills: health.indexed_skills,
        issue_count: health.issue_count,
        probe_status,
        posts_sent,
    };
    Ok(DoctorDiagnostic { report, failure })
}
