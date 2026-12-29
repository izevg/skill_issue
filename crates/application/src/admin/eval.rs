//! Parity and online evaluation DTOs, run-level preflight, and budget-gated runner.

use skill_issue_domain::governor::{OperationScope, PostLimit, SkipReason, worst_case_posts};
use skill_issue_domain::retrieval::baseline_keyword_rank;

use crate::ApplicationError;
use crate::ports::IndexedSkillRecord;
use crate::scoring::{
    BatchRequest, BatchRunError, ScoringDeps, load_scoped_config, pack_approved_state,
    record_to_shortlist, redact_and_build_candidates, run_scored_batch, scope_digest_unbound,
};

pub use crate::scoring::ScorerRuntimeDeps as EvalDeps;

/// Evaluation arm selector matching `parity-protocol.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalArmMode {
    /// Offline `E1` baseline keyword arm (spends 0 HTTP POSTs).
    BaselineE1,
    /// Full online `E5` semantic arm via `/v1/systemone`.
    FullE5,
}

/// Single parity evaluation case input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParityCaseRequest {
    /// Evaluation run identifier scoping `OperationScope::OnlineEval`.
    pub run_id: String,
    /// Unique case identifier.
    pub case_id: String,
    /// Canonical project root.
    pub project_root: String,
    /// Query / prompt text evaluated for this case.
    pub query: String,
    /// Selected arm (`BaselineE1` vs `FullE5`).
    pub arm: EvalArmMode,
    /// Expected winning skill IDs.
    pub expected_skill_ids: Vec<String>,
}

/// Locked run-level online evaluation request checked before case 0 runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnlineEvalRequest {
    /// Run identifier.
    pub run_id: String,
    /// Canonical project root for tightening-only cap resolution.
    pub project_root: String,
    /// Locked ordered evaluation cases.
    pub cases: Vec<ParityCaseRequest>,
}

/// Result produced for a single parity case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParityCaseResult {
    /// Case identifier.
    pub case_id: String,
    /// Arm evaluated.
    pub arm: EvalArmMode,
    /// Ranked skill IDs emitted.
    pub ranked_skill_ids: Vec<String>,
    /// Physical POSTs consumed by this case.
    pub posts_sent: u32,
}

/// Summary comparing baseline and full evaluation arms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParityComparisonSummary {
    /// Run identifier.
    pub run_id: String,
    /// Total cases executed.
    pub total_cases: usize,
    /// Total physical POSTs spent across online cases.
    pub total_posts_sent: u32,
    /// Count of cases where budget refused admission.
    pub budget_refusals: usize,
    /// Per-case evaluation results.
    pub results: Vec<ParityCaseResult>,
}

/// Preflight check ensuring `max_posts_per_session` covers a locked online eval run.
pub fn check_eval_budget_preflight(
    max_posts_per_session: PostLimit,
    case_count: usize,
    max_candidates_per_case: usize,
) -> Result<usize, ApplicationError> {
    let required = case_count.saturating_mul(worst_case_posts(max_candidates_per_case));
    match max_posts_per_session {
        PostLimit::Unlimited => Ok(required),
        PostLimit::AtMost(cap) if required <= usize::try_from(cap.get()).unwrap_or(usize::MAX) => {
            Ok(required)
        }
        PostLimit::AtMost(cap) => Err(ApplicationError::ScorerUnavailable {
            reason: "invocation_budget".into(),
            detail: format!(
                "online eval requires up to {required} POSTs but max_posts_per_session is {}",
                cap.get()
            ),
        }),
    }
}

fn run_baseline_case(req: &ParityCaseRequest, eligible: &[IndexedSkillRecord]) -> ParityCaseResult {
    let mut ranked: Vec<(u32, String)> = eligible
        .iter()
        .map(|rec| {
            let cand = record_to_shortlist(rec);
            (
                baseline_keyword_rank(&req.query, &cand),
                rec.key.skill_id.clone(),
            )
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ParityCaseResult {
        case_id: req.case_id.clone(),
        arm: EvalArmMode::BaselineE1,
        ranked_skill_ids: ranked.into_iter().map(|(_, id)| id).collect(),
        posts_sent: 0,
    }
}

fn map_eval_err(err: BatchRunError) -> ApplicationError {
    match err {
        BatchRunError::Skipped(SkipReason::Budget) => ApplicationError::ScorerUnavailable {
            reason: "invocation_budget".into(),
            detail: "online eval budget exhausted".into(),
        },
        BatchRunError::AuthFailed(detail) => ApplicationError::ScorerAuthFailed(detail),
        BatchRunError::TransportPolicyDenied(detail) => {
            ApplicationError::ScorerTransportPolicyDenied(detail)
        }
        BatchRunError::Transport(detail) | BatchRunError::BadResponse(detail) => {
            ApplicationError::ScorerUnavailable {
                reason: "eval_scorer_failed".into(),
                detail,
            }
        }
        BatchRunError::StaleFence => ApplicationError::ScorerUnavailable {
            reason: "stale_fence".into(),
            detail: "breaker fence invalidated during eval".into(),
        },
        BatchRunError::Skipped(reason) => ApplicationError::ScorerUnavailable {
            reason: format!("{reason:?}"),
            detail: "online eval skipped by governor".into(),
        },
        BatchRunError::StoreError(e) => e,
    }
}

fn check_online_eval_enabled(
    deps: &EvalDeps<'_>,
    req: &ParityCaseRequest,
) -> Result<
    (
        crate::ports::GlobalConfig,
        crate::ports::SystemOneEndpointConfig,
    ),
    ApplicationError,
> {
    let cfg = load_scoped_config(deps.config, &req.project_root)?;
    if !cfg.scorer_enabled {
        return Err(ApplicationError::ScorerUnavailable {
            reason: "scorer_disabled".into(),
            detail: "online eval requires scorer_enabled = true".into(),
        });
    }
    let endpoint = deps.config.load_endpoint_config()?;
    Ok((cfg, endpoint))
}

/// Evaluates one parity case through either offline `BaselineE1` or budget-gated `FullE5`.
pub fn run_parity_case(
    deps: &EvalDeps<'_>,
    req: &ParityCaseRequest,
) -> Result<ParityCaseResult, ApplicationError> {
    let eligible = deps.store.list_eligible_skills(&req.project_root)?;
    if req.arm == EvalArmMode::BaselineE1 {
        return Ok(run_baseline_case(req, &eligible));
    }
    let (cfg, endpoint) = check_online_eval_enabled(deps, req)?;
    let privacy = deps
        .config
        .load_endpoint_privacy(endpoint.canonical_identity())?;
    let candidates = redact_and_build_candidates(&eligible, &privacy)?;
    let state = pack_approved_state(&req.query, None, &[], 0, &privacy, cfg.state_max_chars)
        .map_err(|_| ApplicationError::PrivacyPolicyBlocked("privacy_policy_blocked".into()))?;
    let sdeps = ScoringDeps {
        store: deps.store,
        cache: deps.cache,
        scorer: deps.scorer,
        config: deps.config,
        clock: deps.clock,
    };
    let catalog_fp = format!("rev:{}", deps.store.health_check()?.catalog_revision);
    let out = run_scored_batch(
        &sdeps,
        &BatchRequest {
            endpoint: &endpoint,
            privacy: &privacy,
            invocation: &cfg.invocation,
            breaker_params: cfg.breaker,
            scope: OperationScope::OnlineEval {
                run_id: req.run_id.clone(),
                case_id: req.case_id.clone(),
            },
            is_push: false,
            scope_digest: scope_digest_unbound(),
            catalog_fingerprint: &catalog_fp,
            rendered_state: &state,
            candidates: &candidates,
            deadline_ms: deps.clock.now_ms().saturating_add(cfg.timeout_pull_ms),
            debounced: false,
        },
    )
    .map_err(map_eval_err)?;
    let mut ranked: Vec<(u16, String)> = out
        .observations
        .into_iter()
        .filter_map(|obs| {
            let rec = eligible.get(usize::try_from(obs.handle).unwrap_or(usize::MAX))?;
            Some((obs.score_bps, rec.key.skill_id.clone()))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    Ok(ParityCaseResult {
        case_id: req.case_id.clone(),
        arm: EvalArmMode::FullE5,
        ranked_skill_ids: ranked.into_iter().map(|(_, id)| id).collect(),
        posts_sent: out.posts_sent,
    })
}

fn preflight_online_eval(
    deps: &EvalDeps<'_>,
    req: &OnlineEvalRequest,
) -> Result<(), ApplicationError> {
    let cfg = load_scoped_config(deps.config, &req.project_root)?;
    let online_count = req
        .cases
        .iter()
        .filter(|c| c.arm == EvalArmMode::FullE5)
        .count();
    if online_count == 0 {
        return Ok(());
    }
    if !cfg.scorer_enabled {
        return Err(ApplicationError::ScorerUnavailable {
            reason: "scorer_disabled".into(),
            detail: "online eval blocked because scorer_enabled = false".into(),
        });
    }
    let max_cands = deps
        .store
        .list_eligible_skills(&req.project_root)?
        .len()
        .min(cfg.shortlist_max);
    let _required = check_eval_budget_preflight(
        cfg.invocation.max_posts_per_session,
        online_count,
        max_cands,
    )?;
    Ok(())
}

/// Run-level entry point checking `scorer_enabled` and aggregate run cap BEFORE case 0 executes.
pub fn run_online_eval(
    deps: &EvalDeps<'_>,
    req: &OnlineEvalRequest,
) -> Result<ParityComparisonSummary, ApplicationError> {
    preflight_online_eval(deps, req)?;
    let mut results = Vec::with_capacity(req.cases.len());
    let mut total_posts_sent = 0_u32;
    for case in &req.cases {
        match run_parity_case(deps, case) {
            Ok(res) => {
                total_posts_sent = total_posts_sent.saturating_add(res.posts_sent);
                results.push(res);
            }
            Err(ApplicationError::ScorerUnavailable { ref reason, .. })
                if reason == "invocation_budget" =>
            {
                return Err(ApplicationError::ScorerUnavailable {
                    reason: "invocation_budget".into(),
                    detail: format!("online eval aborted at case {}", case.case_id),
                });
            }
            Err(err) => return Err(err),
        }
    }
    Ok(ParityComparisonSummary {
        run_id: req.run_id.clone(),
        total_cases: results.len(),
        total_posts_sent,
        budget_refusals: 0,
        results,
    })
}
