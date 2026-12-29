//! `doctor` health check and strictly-1-POST fenced synthetic preflight probe.

use skill_issue_domain::breaker::{
    BreakerMode, BreakerParams, BreakerState, CompletionOutcome, TripOrigin, allow_request,
    parse_retry_after,
};
use skill_issue_domain::governor::{GrantRequest, InvocationConfig, OperationScope, SkipReason};

use crate::ApplicationError;
use crate::ports::{
    BreakerFence, BreakerFinalizeRequest, ClaimProbeRequest, ClockPort, ConfigPort,
    DoctorProbeRequest, FenceResult, GlobalConfig, PermitAdmission, PostDebitRequest, ProbeFence,
    ProbeMode, ScorerWireOutcome, StateStorePort, SystemOneEndpointConfig, SystemOneScorerPort,
};
use crate::scoring::load_scoped_config;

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

struct ProbeCtx<'a> {
    endpoint: &'a SystemOneEndpointConfig,
    breaker_params: BreakerParams,
    owner: Option<&'a str>,
    epoch: u64,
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

fn classify_probe_wire(
    wire: ScorerWireOutcome,
    mode: ProbeMode,
    strict: bool,
    now_i64: i64,
    cooldown_ms: i64,
) -> (CompletionOutcome, Result<ProbeStatus, ApplicationError>) {
    match wire {
        ScorerWireOutcome::Scores(_) => (CompletionOutcome::Success, Ok(ProbeStatus::Ok(mode))),
        ScorerWireOutcome::Unsupported { status, .. } if mode == ProbeMode::Noul => {
            let res = if strict {
                Err(ApplicationError::ScorerUnavailable {
                    reason: "noul_unsupported".into(),
                    detail: format!("HTTP {status}: noul primitive unsupported"),
                })
            } else {
                Ok(ProbeStatus::NoulUnsupported { status })
            };
            (CompletionOutcome::Parse, res)
        }
        ScorerWireOutcome::Unsupported { status, detail } => (
            CompletionOutcome::Parse,
            probe_degraded_or_err(
                strict,
                "choice_unsupported",
                &format!("HTTP {status}: {detail}"),
            ),
        ),
        ScorerWireOutcome::AuthError { status, detail } => (
            CompletionOutcome::Auth,
            Err(ApplicationError::ScorerAuthFailed(format!(
                "HTTP {status}: {detail}"
            ))),
        ),
        ScorerWireOutcome::TransportPolicyDenied(detail) => (
            CompletionOutcome::LocalPolicyDenied,
            Err(ApplicationError::ScorerTransportPolicyDenied(detail)),
        ),
        ScorerWireOutcome::Http429 { retry_after_raw } => {
            let delta = retry_after_raw
                .as_deref()
                .map(|h| parse_retry_after(h, now_i64, cooldown_ms).0);
            (
                CompletionOutcome::Http429 {
                    retry_after_ms: delta,
                },
                probe_degraded_or_err(strict, "rate_limited", "HTTP 429 during doctor probe"),
            )
        }
        other => classify_transient_probe_wire(other, strict),
    }
}

fn classify_transient_probe_wire(
    wire: ScorerWireOutcome,
    strict: bool,
) -> (CompletionOutcome, Result<ProbeStatus, ApplicationError>) {
    match wire {
        ScorerWireOutcome::Timeout => (
            CompletionOutcome::Timeout,
            probe_degraded_or_err(strict, "transport", "doctor probe timed out"),
        ),
        ScorerWireOutcome::Http5xx { status, detail } => (
            CompletionOutcome::Http5xx,
            probe_degraded_or_err(strict, "transport", &format!("HTTP {status}: {detail}")),
        ),
        ScorerWireOutcome::Transport(detail) => (
            CompletionOutcome::Transport,
            probe_degraded_or_err(strict, "transport", &detail),
        ),
        ScorerWireOutcome::ParseError(detail) => (
            CompletionOutcome::Parse,
            probe_degraded_or_err(strict, "bad_response", &detail),
        ),
        _ => (
            CompletionOutcome::Parse,
            probe_degraded_or_err(strict, "bad_response", "unexpected probe outcome"),
        ),
    }
}

fn finish_probe_wire(
    deps: &DoctorDeps<'_>,
    ctx: &ProbeCtx<'_>,
    wire: ScorerWireOutcome,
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
            fence: BreakerFence {
                owner: ctx.owner.map(str::to_string),
                epoch: ctx.epoch,
            },
            outcome: completion,
            now_ms: now_i64,
        })?;
    if matches!(finalized, FenceResult::StaleFence) {
        return probe_degraded_or_err(ctx.strict, "stale_fence", "probe breaker fence invalidated");
    }
    result
}

struct OpenClaim {
    epoch: u64,
    owner: Option<String>,
    retry_until_ms: i64,
}

fn claim_probe_if_open(
    deps: &DoctorDeps<'_>,
    ep_key: &str,
    breaker: BreakerState,
    params: BreakerParams,
    now_ms: u64,
    strict: bool,
) -> Result<Result<OpenClaim, ProbeStatus>, ApplicationError> {
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    if breaker.trip_origin == Some(TripOrigin::Auth) && !allow_request(&breaker, now_i64) {
        return Err(ApplicationError::ScorerAuthFailed(
            "auth-origin breaker denial".into(),
        ));
    }
    if !matches!(breaker.mode, BreakerMode::Open | BreakerMode::HalfOpen(_)) {
        return Ok(Ok(OpenClaim {
            epoch: breaker.epoch,
            owner: None,
            retry_until_ms: breaker.retry_until_ms,
        }));
    }
    let tok = format!("doctor-{now_ms}-{}", breaker.epoch);
    let claimed = deps.store.claim_breaker_probe(&ClaimProbeRequest {
        endpoint_key: ep_key.to_string(),
        params,
        owner: tok.clone(),
        now_ms: now_i64,
    })?;
    match claimed {
        Some(c) => Ok(Ok(OpenClaim {
            epoch: c.epoch,
            owner: Some(tok),
            retry_until_ms: c.breaker.retry_until_ms,
        })),
        None => probe_degraded_or_err(
            strict,
            "breaker_open",
            "circuit breaker denied doctor probe",
        )
        .map(Err),
    }
}

fn admit_probe_post(
    deps: &DoctorDeps<'_>,
    ep_key: &str,
    cfg: &GlobalConfig,
    req: &DoctorRequest,
    fence: (u64, Option<&str>, i64),
    now_ms: u64,
) -> Result<Result<(), ProbeStatus>, ApplicationError> {
    let (epoch, owner, retry_until_i64) = fence;
    let debit = deps
        .store
        .admit_and_consume_post_permit(&PostDebitRequest {
            endpoint_key: ep_key.to_string(),
            grant: GrantRequest {
                scope: OperationScope::DoctorProbe {
                    operation_id: req.operation_id.clone(),
                },
                now_ms,
                retry_until_ms: u64::try_from(retry_until_i64.max(0)).unwrap_or(0),
                breaker_allowed: true,
                deadline_ms: now_ms.saturating_add(cfg.timeout_pull_ms),
                durable_available: true,
                config: cfg.invocation,
            },
            probe_fence: owner.map(|o| ProbeFence {
                owner: o.to_string(),
                epoch,
            }),
        })?;
    match debit {
        PermitAdmission::Admitted(_) => Ok(Ok(())),
        PermitAdmission::Denied(SkipReason::Budget) => {
            probe_degraded_or_err(req.strict, "invocation_budget", "probe budget exhausted")
                .map(Err)
        }
        PermitAdmission::Denied(SkipReason::RetryAfter) => {
            probe_degraded_or_err(req.strict, "rate_limited", "HTTP 429 embargo active").map(Err)
        }
        PermitAdmission::Denied(_) => {
            probe_degraded_or_err(req.strict, "breaker_open", "probe denied by gate").map(Err)
        }
    }
}

fn run_single_probe(
    deps: &DoctorDeps<'_>,
    endpoint: &SystemOneEndpointConfig,
    cfg: &GlobalConfig,
    req: &DoctorRequest,
) -> Result<(ProbeStatus, u32), ApplicationError> {
    if !cfg.scorer_enabled {
        return Ok((ProbeStatus::SkippedDisabled, 0));
    }
    let ep_key = endpoint.canonical_identity();
    let privacy = deps.config.load_endpoint_privacy(ep_key)?;
    if !privacy.allow_doctor_probe {
        return Err(ApplicationError::PrivacyPolicyBlocked(
            "doctor probe denied by endpoint privacy policy".into(),
        ));
    }
    let now_ms = deps.clock.now_ms();
    let claim = match claim_probe_if_open(
        deps,
        ep_key,
        deps.store.load_breaker(ep_key)?,
        cfg.breaker,
        now_ms,
        req.strict,
    )? {
        Ok(f) => f,
        Err(status) => return Ok((status, 0)),
    };
    let (epoch, owner, retry_until_ms) = (claim.epoch, claim.owner, claim.retry_until_ms);
    if let Err(status) = admit_probe_post(
        deps,
        ep_key,
        cfg,
        req,
        (epoch, owner.as_deref(), retry_until_ms),
        now_ms,
    )? {
        return Ok((status, 0));
    }
    let mode = req.probe_mode.unwrap_or(ProbeMode::Noul);
    let wire = deps.scorer.probe_endpoint(&DoctorProbeRequest {
        endpoint: endpoint.clone(),
        mode,
        deadline_ms: now_ms.saturating_add(cfg.timeout_pull_ms),
        allow_auth: privacy.allow_auth,
    });
    let status = finish_probe_wire(
        deps,
        &ProbeCtx {
            endpoint,
            breaker_params: cfg.breaker,
            owner: owner.as_deref(),
            epoch,
            mode,
            strict: req.strict,
        },
        wire,
    )?;
    Ok((status, 1))
}

fn check_stored_auth_denial(
    deps: &DoctorDeps<'_>,
    endpoint: &SystemOneEndpointConfig,
) -> Result<(), ApplicationError> {
    let breaker = deps.store.load_breaker(endpoint.canonical_identity())?;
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
) -> Result<(ProbeStatus, u32), ApplicationError> {
    let should_probe = req.probe_scorer || req.strict || req.probe_mode.is_some();
    if !wal_and_fts_ok {
        if req.strict && should_probe {
            return Err(ApplicationError::StoreCorrupt(
                "local WAL/FTS store unhealthy; probe aborted".into(),
            ));
        }
        return Ok((ProbeStatus::SkippedUnhealthyStore, 0));
    }
    if should_probe {
        run_single_probe(deps, endpoint, cfg, req)
    } else {
        check_stored_auth_denial(deps, endpoint)?;
        Ok((ProbeStatus::NotRun, 0))
    }
}

/// Validates mandatory config, checks durable store health, and runs at most 1 synthetic probe.
pub fn run_doctor(
    deps: &DoctorDeps<'_>,
    req: &DoctorRequest,
) -> Result<DoctorReport, ApplicationError> {
    let endpoint = deps.config.load_endpoint_config()?;
    let cfg = load_scoped_config(deps.config, &req.project_root)?;
    let health = deps.store.health_check()?;
    let (probe_status, posts_sent) =
        dispatch_doctor_probe(deps, &endpoint, &cfg, req, health.wal_and_fts_ok)?;
    let request_url = endpoint.request_url();
    Ok(DoctorReport {
        config_path: cfg.config_path,
        model_pin: endpoint.model_pin().to_string(),
        request_url,
        effective_invocation: cfg.invocation,
        store_healthy: health.wal_and_fts_ok,
        indexed_skills: health.indexed_skills,
        issue_count: health.issue_count,
        probe_status,
        posts_sent,
    })
}
