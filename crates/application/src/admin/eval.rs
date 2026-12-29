//! Parity and online evaluation DTOs and budget-gated single-turn runner.

use skill_issue_domain::governor::{OperationScope, PostLimit, SkipReason, worst_case_posts};
use skill_issue_domain::retrieval::baseline_keyword_rank;

use crate::ApplicationError;
use crate::ports::IndexedSkillRecord;
use crate::scoring::{
    BatchRequest, BatchRunError, ScoringDeps, build_scored_candidates, load_scoped_config,
    pack_approved_state, record_to_shortlist, run_scored_batch, scope_digest_unbound,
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
        BatchRunError::Skipped(reason) => ApplicationError::ScorerUnavailable {
            reason: format!("{reason:?}"),
            detail: "online eval skipped by governor".into(),
        },
        BatchRunError::StoreError(e) => e,
    }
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
    let endpoint = deps.config.load_endpoint_config()?;
    let cfg = load_scoped_config(deps.config, &req.project_root)?;
    let privacy = deps
        .config
        .load_endpoint_privacy(&endpoint.canonical_identity())?;
    let state = pack_approved_state(
        &req.query,
        None,
        &[],
        (false, 0),
        &privacy.extra_secrets,
        cfg.state_max_chars,
    )
    .map_err(|_| ApplicationError::PrivacyPolicyBlocked("privacy_policy_blocked".into()))?;
    let candidates = build_scored_candidates(&eligible);
    let sdeps = ScoringDeps {
        store: deps.store,
        cache: deps.cache,
        scorer: deps.scorer,
        clock: deps.clock,
    };
    let catalog_fp = format!("rev:{}", deps.store.load_registry()?.catalog.revision);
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
