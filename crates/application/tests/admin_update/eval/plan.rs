use super::*;
use skill_issue_application::admin::{ParityCaseResult, run_parity_case};
use skill_issue_application::ports::{ScorerChunkResult, ScorerWireOutcome};
use skill_issue_domain::governor::CachedObservation;

struct EvalFixture {
    store: crate::fixtures::memory_store::MemoryStore,
    cfg: StaticConfig,
    cache: MemoryCache,
    scorer: MockScorer,
    clock: FixedClock,
}

impl EvalFixture {
    fn new(records: usize) -> Result<Self, String> {
        let store = started_store(make_many_records(records), &root_session("eval-plan")?)?;
        let scope = skill_issue_domain::governor::OperationScope::OnlineEval {
            run_id: "eval-1".into(),
            case_id: "c1".into(),
        };
        let endpoint = crate::fixtures::memory_store::routes::FIRST;
        store.permit(endpoint, scope.clone(), 1, 1, 1_000);
        store.permit(endpoint, scope, 2, 2, 1_000);
        Ok(Self {
            store,
            cfg: StaticConfig::valid()?,
            cache: MemoryCache::default(),
            scorer: MockScorer::default(),
            clock: FixedClock::at(1_000),
        })
    }

    fn deps(&self) -> EvalDeps<'_> {
        EvalDeps {
            store: &self.store,
            cache: &self.cache,
            scorer: &self.scorer,
            config: &self.cfg,
            clock: &self.clock,
        }
    }
}

fn online_run(cases: Vec<ParityCaseRequest>) -> OnlineEvalRequest {
    OnlineEvalRequest {
        run_id: "eval-1".into(),
        project_root: PROJECT_ROOT.into(),
        cases,
    }
}

fn run_mutated(
    mutate: impl FnOnce(&mut OnlineEvalRequest),
) -> Result<(Result<(), ApplicationError>, usize), String> {
    let f = EvalFixture::new(0)?;
    let mut req = online_run(sample_cases());
    mutate(&mut req);
    let result = run_online_eval(&f.deps(), &req).map(|_| ());
    Ok((result, f.scorer.total_posts()))
}

#[test]
fn rejects_case_with_a_different_run_id() -> Result<(), String> {
    let (result, posts) = run_mutated(|req| req.cases[0].run_id = "another-run".into())?;

    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    assert_eq!(posts, 0);
    Ok(())
}

#[test]
fn rejects_case_in_a_different_project() -> Result<(), String> {
    let (result, posts) = run_mutated(|req| req.cases[0].project_root = "/another-project".into())?;

    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    assert_eq!(posts, 0);
    Ok(())
}

#[test]
fn rejects_duplicate_case_id_inside_a_run() -> Result<(), String> {
    let (result, posts) = run_mutated(|req| req.cases[1].case_id = req.cases[0].case_id.clone())?;

    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    assert_eq!(posts, 0);
    Ok(())
}

#[test]
fn parity_case_refuses_worst_case_cost_above_the_run_cap() -> Result<(), String> {
    let mut f = EvalFixture::new(16)?;
    f.cfg.global.invocation.max_posts_per_session = PostLimit::AtMost(nonzero(2));
    let case = sample_cases().remove(0);

    let result = run_parity_case(&f.deps(), &case);

    assert!(
        matches!(result, Err(ApplicationError::ScorerUnavailable { reason, .. })
        if reason == "invocation_budget")
    );
    assert_eq!(f.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn online_case_runs_after_matching_catalog_revision_preflight() -> Result<(), String> {
    let f = EvalFixture::new(1)?;
    f.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 9_000));
    let req = online_run(vec![sample_cases().remove(0)]);

    let result = run_online_eval(&f.deps(), &req).map_err(|e| e.to_string())?;

    let cached = f
        .cache
        .writes
        .borrow()
        .first()
        .map(|batch| batch.key.catalog_fingerprint.clone());
    assert_eq!(result.total_posts_sent, 1);
    assert_eq!(result.results[0].ranked_skill_ids, ["skill-000"]);
    assert_eq!(cached.as_deref(), Some("rev:1"));
    Ok(())
}

#[test]
fn online_choice_filters_failed_sentinels_and_ranks_margin_across_groups() -> Result<(), String> {
    let f = EvalFixture::new(16)?;
    f.scorer.set_noul(
        (0..16).collect(),
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    f.scorer.set_choice(
        0,
        (0..15).collect(),
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![
                CachedObservation {
                    handle: 0,
                    score_bps: 8_000,
                    group_id: 0,
                    none_bps: Some(7_500),
                },
                CachedObservation {
                    handle: 1,
                    score_bps: 7_000,
                    group_id: 0,
                    none_bps: Some(7_500),
                },
                CachedObservation {
                    handle: 2,
                    score_bps: 7_500,
                    group_id: 0,
                    none_bps: Some(7_500),
                },
            ],
        }),
    );
    f.scorer.set_choice(
        1,
        vec![15],
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: vec![CachedObservation {
                handle: 15,
                score_bps: 7_000,
                group_id: 1,
                none_bps: Some(500),
            }],
        }),
    );
    let req = online_run(vec![sample_cases().remove(0)]);

    let result = run_online_eval(&f.deps(), &req).map_err(|e| e.to_string())?;

    assert_eq!(
        result.results[0].ranked_skill_ids,
        ["skill-015", "skill-000"]
    );
    assert_eq!(result.total_posts_sent, 3);
    Ok(())
}

#[test]
fn stale_catalog_publish_during_large_eval_shortlist_fails_without_posting() -> Result<(), String> {
    // Arrange
    let f = EvalFixture::new(65)?;
    f.store.semantic_conflict(1);
    let req = online_run(vec![sample_cases().remove(0)]);

    // Act
    let result = run_online_eval(&f.deps(), &req);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    assert_eq!(f.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn baseline_case_ranks_only_keyword_matches_with_the_scorer_disabled() -> Result<(), String> {
    // Arrange
    let mut f = EvalFixture::new(3)?;
    f.cfg.global.scorer_enabled = false;
    let case = ParityCaseRequest {
        query: "skill-001".into(),
        arm: EvalArmMode::BaselineE1,
        ..sample_cases().remove(0)
    };

    // Act
    let output = run_parity_case(&f.deps(), &case);

    // Assert
    assert_eq!(
        output,
        Ok(ParityCaseResult {
            ranked_skill_ids: vec!["skill-001".into()],
            arm: EvalArmMode::BaselineE1,
            case_id: case.case_id,
            posts_sent: 0,
        })
    );
    assert_eq!(f.scorer.total_posts(), 0);
    Ok(())
}
