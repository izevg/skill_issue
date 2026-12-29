use skill_issue_application::ApplicationError;
use skill_issue_application::admin::{
    EvalArmMode, EvalDeps, OnlineEvalRequest, ParityCaseRequest, ParityComparisonSummary,
    check_eval_budget_preflight, run_online_eval,
};
use skill_issue_domain::governor::PostLimit;

use crate::fixtures::mock_scorer::{MemoryCache, MockScorer};
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};
use crate::fixtures::{PROJECT_ROOT, make_many_records, nonzero, root_session, started_store};

mod plan;

fn sample_cases() -> Vec<ParityCaseRequest> {
    vec![
        ParityCaseRequest {
            run_id: "eval-1".into(),
            case_id: "c1".into(),
            project_root: PROJECT_ROOT.into(),
            query: "skill 0".into(),
            arm: EvalArmMode::FullE5,
            expected_skill_ids: vec!["skill-000".into()],
        },
        ParityCaseRequest {
            run_id: "eval-1".into(),
            case_id: "c2".into(),
            project_root: PROJECT_ROOT.into(),
            query: "skill 1".into(),
            arm: EvalArmMode::FullE5,
            expected_skill_ids: vec!["skill-001".into()],
        },
    ]
}

fn run_eval_with_cfg(
    session_id: &str,
    records: usize,
    cfg: &StaticConfig,
) -> Result<(Result<ParityComparisonSummary, ApplicationError>, usize), String> {
    let sref = root_session(session_id)?;
    let store = started_store(make_many_records(records), &sref)?;
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(1_000),
    );
    let deps = EvalDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: cfg,
        clock: &clock,
    };
    let res = run_online_eval(
        &deps,
        &OnlineEvalRequest {
            run_id: session_id.into(),
            project_root: PROJECT_ROOT.into(),
            cases: sample_cases()
                .into_iter()
                .map(|mut case| {
                    case.run_id = session_id.into();
                    case
                })
                .collect(),
        },
    );
    Ok((res, scorer.total_posts()))
}

#[test]
fn online_eval_preflight_fails_fast_when_cap_insufficient() {
    let res = check_eval_budget_preflight(PostLimit::AtMost(nonzero(3)), 2, 10);

    assert!(matches!(
        res,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "invocation_budget"
    ));
}

#[test]
fn online_eval_preflight_passes_when_cap_covers_worst_case() {
    let res = check_eval_budget_preflight(PostLimit::AtMost(nonzero(12)), 2, 64);

    assert_eq!(res, Ok(12));
}

#[test]
fn online_eval_preflight_blocks_before_first_case() -> Result<(), String> {
    let mut cfg = StaticConfig::valid()?;
    cfg.global.invocation.max_posts_per_session = PostLimit::AtMost(nonzero(3));

    let (res, posts) = run_eval_with_cfg("ev-1", 10, &cfg)?;

    assert!(matches!(
        res,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "invocation_budget"
    ));
    assert_eq!(posts, 0);
    Ok(())
}

#[test]
fn online_eval_scorer_disabled_sends_zero_posts() -> Result<(), String> {
    let mut cfg = StaticConfig::valid()?;
    cfg.global.scorer_enabled = false;

    let (res, posts) = run_eval_with_cfg("ev-off", 4, &cfg)?;

    assert!(matches!(
        res,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "scorer_disabled"
    ));
    assert_eq!(posts, 0);
    Ok(())
}

#[test]
fn audit_online_eval_preflight_counts_actual_case_candidates() -> Result<(), String> {
    let mut cfg = StaticConfig::valid()?;
    cfg.global.invocation.max_posts_per_session = PostLimit::AtMost(nonzero(4));
    cfg.global.shortlist_max = 15;

    let (outcome, posts) = run_eval_with_cfg("eval-1", 31, &cfg)?;

    assert!(matches!(
        outcome,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "invocation_budget"
    ));
    assert_eq!(posts, 0);
    Ok(())
}
