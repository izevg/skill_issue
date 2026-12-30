//! Parity and online evaluation DTOs, run-level preflight, and budget-gated runner.

use skill_issue_domain::governor::{OperationScope, PostLimit, SkipReason, worst_case_posts};
use skill_issue_domain::retrieval::baseline_keyword_rank;

use crate::ApplicationError;
use crate::ports::{
    DebitSessionFence, EndpointPrivacyPolicy, GlobalConfig, IndexedSkillRecord, RetrievalSkill,
    ScoredCandidateItem, SystemOneEndpointConfig,
};
use crate::scoring::key_builder::{is_semantic_eligible, select_semantic_shortlist};
use crate::scoring::{
    ApprovedJudgeState, BatchRequest, BatchRunError, ScoringDeps, load_scoped_config,
    pack_approved_state, record_to_shortlist, redact_and_build_candidates, resolve_scored_handles,
    run_scored_batch, scope_digest_unbound, validate_startup_config,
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
    check_run_cap(
        max_posts_per_session,
        case_count.saturating_mul(worst_case_posts(max_candidates_per_case)),
    )
}

fn check_run_cap(cap: PostLimit, required: usize) -> Result<usize, ApplicationError> {
    match cap {
        PostLimit::Unlimited => Ok(required),
        PostLimit::AtMost(cap) if required <= usize::try_from(cap.get()).unwrap_or(usize::MAX) => {
            Ok(required)
        }
        PostLimit::AtMost(cap) => Err(ApplicationError::ScorerUnavailable {
            reason: "invocation_budget".into(),
            detail: format!(
                "online eval requires up to {required} POSTs but the effective cap is {}",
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

struct OnlineCasePlan<'a> {
    request: &'a ParityCaseRequest,
    selected: Vec<IndexedSkillRecord>,
    candidates: Vec<ScoredCandidateItem>,
    state: ApprovedJudgeState,
}

struct OnlinePlanContext {
    cfg: GlobalConfig,
    endpoint: SystemOneEndpointConfig,
    privacy: EndpointPrivacyPolicy,
    catalog_rev: u64,
    catalog_fp: String,
}

enum EvalCasePlan<'a> {
    Baseline(ParityCaseResult),
    Online(OnlineCasePlan<'a>),
}

struct EvalRunPlan<'a> {
    context: Option<OnlinePlanContext>,
    cases: Vec<EvalCasePlan<'a>>,
}

fn online_context(
    deps: &EvalDeps<'_>,
    project: &str,
) -> Result<OnlinePlanContext, ApplicationError> {
    let (_, endpoint) = validate_startup_config(deps.config)?;
    let cfg = load_scoped_config(deps.config, project)?;
    if !cfg.scorer_enabled {
        return Err(ApplicationError::ScorerUnavailable {
            reason: "scorer_disabled".into(),
            detail: "online eval requires scorer_enabled = true".into(),
        });
    }
    let privacy = deps
        .config
        .load_endpoint_privacy(endpoint.canonical_identity())?;
    let catalog_rev = deps.store.health_check()?.catalog_revision;
    let catalog_fp = format!("rev:{catalog_rev}");
    Ok(OnlinePlanContext {
        cfg,
        endpoint,
        privacy,
        catalog_rev,
        catalog_fp,
    })
}

fn plan_case<'a>(
    deps: &EvalDeps<'_>,
    req: &'a ParityCaseRequest,
    catalog: &EvalCatalog,
    context: Option<&OnlinePlanContext>,
) -> Result<EvalCasePlan<'a>, ApplicationError> {
    let Some(context) = context.filter(|_| req.arm == EvalArmMode::FullE5) else {
        return Ok(EvalCasePlan::Baseline(run_baseline_case(
            req,
            &catalog.baseline,
        )));
    };
    let semantic_eligible: Vec<RetrievalSkill> = catalog
        .online
        .iter()
        .filter(|rec| is_semantic_eligible(rec))
        .cloned()
        .collect();
    let selected = select_semantic_shortlist(
        deps.store,
        &req.project_root,
        &req.query,
        context.cfg.shortlist_max,
        context.catalog_rev,
        semantic_eligible,
    )?;
    let candidates = redact_and_build_candidates(&selected, &context.privacy)?;
    check_eval_budget_preflight(
        context.cfg.invocation.max_posts_per_turn,
        1,
        candidates.len(),
    )?;
    let state = pack_approved_state(
        &req.query,
        None,
        &[],
        0,
        &context.privacy,
        context.cfg.state_max_chars,
    )
    .map_err(|_| ApplicationError::PrivacyPolicyBlocked("privacy_policy_blocked".into()))?;
    Ok(EvalCasePlan::Online(OnlineCasePlan {
        request: req,
        selected,
        candidates,
        state,
    }))
}

fn execute_online_case(
    deps: &EvalDeps<'_>,
    context: &OnlinePlanContext,
    plan: OnlineCasePlan<'_>,
) -> Result<ParityCaseResult, ApplicationError> {
    let req = plan.request;
    if plan.candidates.is_empty() {
        return Ok(ParityCaseResult {
            case_id: req.case_id.clone(),
            arm: EvalArmMode::FullE5,
            ranked_skill_ids: Vec::new(),
            posts_sent: 0,
        });
    }
    let sdeps = ScoringDeps {
        store: deps.store,
        cache: deps.cache,
        scorer: deps.scorer,
        config: deps.config,
        clock: deps.clock,
    };
    let out = run_scored_batch(
        &sdeps,
        &BatchRequest {
            endpoint: &context.endpoint,
            privacy: &context.privacy,
            invocation: &context.cfg.invocation,
            breaker_params: context.cfg.breaker,
            scope: OperationScope::OnlineEval {
                run_id: req.run_id.clone(),
                case_id: req.case_id.clone(),
            },
            session_fence: DebitSessionFence::Unbound,
            scope_digest: scope_digest_unbound(),
            catalog_fingerprint: &context.catalog_fp,
            rendered_state: &plan.state,
            candidates: &plan.candidates,
            deadline_ms: deps
                .clock
                .now_ms()
                .saturating_add(context.cfg.timeout_pull_ms),
            debounce_session: None,
        },
    )
    .map_err(map_eval_err)?;
    let pairs = resolve_scored_handles(out.mode, &out.observations)?;
    let mut ranked: Vec<(u16, String)> = pairs
        .into_iter()
        .filter_map(|(handle, margin)| {
            let rec = plan
                .selected
                .get(usize::try_from(handle).unwrap_or(usize::MAX))?;
            Some((margin, rec.key.skill_id.clone()))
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

struct EvalCatalog {
    online: Vec<RetrievalSkill>,
    baseline: Vec<IndexedSkillRecord>,
}

fn load_eval_catalog(
    deps: &EvalDeps<'_>,
    project: &str,
    context: Option<&OnlinePlanContext>,
    needs_baseline: bool,
) -> Result<EvalCatalog, ApplicationError> {
    let online = match context {
        Some(ctx) => deps
            .store
            .list_eligible_skills_at_revision(project, ctx.catalog_rev)?,
        None => Vec::new(),
    };
    // E1 examines all names, descriptions and keywords. Mixed runs are fenced
    // again by verify_run_plan before any online scoring.
    let baseline = if needs_baseline {
        deps.store.list_eligible_skills(project)?
    } else {
        Vec::new()
    };
    Ok(EvalCatalog { online, baseline })
}

fn plan_run<'a>(
    deps: &EvalDeps<'_>,
    run_id: &str,
    project: &str,
    requests: &'a [ParityCaseRequest],
) -> Result<EvalRunPlan<'a>, ApplicationError> {
    validate_startup_config(deps.config)?;
    let mut ids = std::collections::BTreeSet::new();
    if requests.iter().any(|case| {
        case.run_id != run_id || case.project_root != project || !ids.insert(case.case_id.as_str())
    }) {
        return Err(ApplicationError::InvalidArgs(
            "evaluation cases must share the locked run and project and have unique IDs".into(),
        ));
    }
    let context = requests
        .iter()
        .any(|case| case.arm == EvalArmMode::FullE5)
        .then(|| online_context(deps, project))
        .transpose()?;
    let baseline = requests
        .iter()
        .any(|case| case.arm == EvalArmMode::BaselineE1);
    let eligible = load_eval_catalog(deps, project, context.as_ref(), baseline)?;
    let cases = requests
        .iter()
        .map(|case| plan_case(deps, case, &eligible, context.as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(online) = &context {
        verify_run_plan(deps, online, &cases)?;
    }
    Ok(EvalRunPlan { context, cases })
}

fn verify_run_plan(
    deps: &EvalDeps<'_>,
    online: &OnlinePlanContext,
    cases: &[EvalCasePlan<'_>],
) -> Result<(), ApplicationError> {
    let required = cases
        .iter()
        .map(|case| match case {
            EvalCasePlan::Baseline(_) => 0,
            EvalCasePlan::Online(case) => worst_case_posts(case.candidates.len()),
        })
        .fold(0_usize, usize::saturating_add);
    check_run_cap(online.cfg.invocation.max_posts_per_session, required)?;
    let current = format!("rev:{}", deps.store.health_check()?.catalog_revision);
    (current == online.catalog_fp)
        .then_some(())
        .ok_or_else(|| ApplicationError::FingerprintMismatch("online evaluation catalog".into()))
}

impl EvalRunPlan<'_> {
    fn execute(self, deps: &EvalDeps<'_>) -> Result<Vec<ParityCaseResult>, ApplicationError> {
        self.cases
            .into_iter()
            .map(|case| match case {
                EvalCasePlan::Baseline(output) => Ok(output),
                EvalCasePlan::Online(case) => execute_online_case(
                    deps,
                    self.context.as_ref().ok_or_else(|| {
                        ApplicationError::InvalidArgs("missing online eval context".into())
                    })?,
                    case,
                ),
            })
            .collect()
    }
}

/// Evaluates a single case using the same locked preflight as a multi-case run.
pub fn run_parity_case(
    deps: &EvalDeps<'_>,
    req: &ParityCaseRequest,
) -> Result<ParityCaseResult, ApplicationError> {
    plan_run(
        deps,
        &req.run_id,
        &req.project_root,
        std::slice::from_ref(req),
    )?
    .execute(deps)?
    .pop()
    .ok_or_else(|| ApplicationError::InvalidArgs("missing parity case".into()))
}

/// Validates the exact selected workload for every case before dispatching the first POST.
pub fn run_online_eval(
    deps: &EvalDeps<'_>,
    req: &OnlineEvalRequest,
) -> Result<ParityComparisonSummary, ApplicationError> {
    let results = plan_run(deps, &req.run_id, &req.project_root, &req.cases)?.execute(deps)?;
    let total_posts_sent = results
        .iter()
        .map(|case| case.posts_sent)
        .fold(0, u32::saturating_add);
    Ok(ParityComparisonSummary {
        run_id: req.run_id.clone(),
        total_cases: results.len(),
        total_posts_sent,
        budget_refusals: 0,
        results,
    })
}
