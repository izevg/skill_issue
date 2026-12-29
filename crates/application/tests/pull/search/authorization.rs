use super::*;
use skill_issue_application::ports::ScorerWireOutcome;
use skill_issue_domain::breaker::{BreakerMode, BreakerState, TripOrigin};

#[test]
fn audit_bound_search_rejects_project_claim_different_from_live_session() -> Result<(), String> {
    let session = root_session("different-project")?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &session)?;
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    let mut cfg = StaticConfig::valid()?;
    cfg.endpoint = Err(ApplicationError::ScorerConfigInvalid(
        "config read first".into(),
    ));
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };
    let mut req = base_req(Some(session), "rust file io", "different-project", 5);
    req.project_root = "/different/project".into();

    let outcome = search_skills(&deps, &req);

    assert!(matches!(
        outcome,
        Err(ApplicationError::SessionBindingConflict(_))
    ));
    assert_eq!(scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn auth_origin_opening_at_admission_prevents_lexical_fallback() -> Result<(), String> {
    let session = root_session("auth-race")?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &session)?;
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    let cfg = StaticConfig::valid()?;
    let endpoint = cfg.endpoint.clone().map_err(|error| error.to_string())?;
    store.admission_breaker_override.borrow_mut().insert(
        endpoint.canonical_identity().into(),
        BreakerState {
            mode: BreakerMode::Open,
            epoch: 1,
            open_until_ms: 60_000,
            trip_origin: Some(TripOrigin::Auth),
            ..BreakerState::closed()
        },
    );
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    let outcome = search_skills(
        &deps,
        &base_req(Some(session), "rust file io", "auth-race", 5),
    );

    assert!(matches!(
        outcome,
        Err(ApplicationError::ScorerAuthFailed(_))
    ));
    assert_eq!(scorer.total_posts(), 0);
    assert!(store.lexical_queries.borrow().is_empty());
    Ok(())
}

#[test]
fn choice_pull_ranks_on_the_margin_above_each_group_sentinel() -> Result<(), String> {
    let session = root_session("sentinel-rank")?;
    let store = started_store(make_many_records(16), &session)?;
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    let cfg = StaticConfig::valid()?;
    scorer.set_noul(
        (0..16).collect(),
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    scorer.set_choice(
        0,
        (0..15).collect(),
        MockScorer::choice_single(0, 9_000, 8_500),
    );
    scorer.set_choice(
        1,
        vec![15],
        ScorerWireOutcome::Scores(skill_issue_application::ports::ScorerChunkResult {
            observations: vec![skill_issue_domain::governor::CachedObservation {
                handle: 15,
                score_bps: 7_800,
                group_id: 1,
                none_bps: Some(500),
            }],
        }),
    );
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };
    let request = base_req(Some(session), "skill description", "sentinel-rank", 5);

    let outcome = search_skills(&deps, &request).map_err(|error| error.to_string())?;

    assert_eq!(outcome.results[0].skill_id, "skill-015");
    assert_eq!(outcome.results[0].score_bps, 7_300);
    assert_eq!(
        outcome.results[0].tier,
        skill_issue_domain::activation::Tier::Required
    );
    assert_eq!(
        outcome.results[1].tier,
        skill_issue_domain::activation::Tier::None
    );
    Ok(())
}
