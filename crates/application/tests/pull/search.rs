use crate::fixtures::memory_store::routes::{FIRST, bound, search};
use skill_issue_application::ApplicationError;
use skill_issue_application::ports::PermitAdmission;
use skill_issue_application::pull::{SearchDeps, SearchRequest, search_skills};
use skill_issue_domain::governor::SkipReason;
use skill_issue_domain::session::SessionRef;

use crate::fixtures::mock_scorer::{MemoryCache, MockScorer};
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};
use crate::fixtures::{
    PROJECT_ROOT, make_many_records, make_skill_record, root_session, started_store,
};

mod authorization;
mod delivery;
mod eligibility;

fn base_req(session: Option<SessionRef>, query: &str, op: &str, limit: usize) -> SearchRequest {
    SearchRequest {
        query: query.into(),
        limit,
        include_delivered: true,
        offline: false,
        session,
        project_root: PROJECT_ROOT.into(),
        operation_id: op.into(),
        turn_seq: None,
    }
}

#[test]
fn budget_refusal_returns_invocation_budget_error() -> Result<(), String> {
    let sref = root_session("pull-1")?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &sref)?;
    let cfg = StaticConfig::valid()?;
    store.admissions.set(
        (FIRST.into(), search("op-2"), 1),
        Ok(PermitAdmission::Denied(SkipReason::Budget)),
    );
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    let res = search_skills(&deps, &base_req(None, "async rust", "op-2", 5));

    assert!(matches!(
        res,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "invocation_budget"
    ));
    assert_eq!(scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn invalid_limit_zero_and_over_max_rejected() -> Result<(), String> {
    let sref = root_session("pull-lim")?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &sref)?;
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    let cfg = StaticConfig::valid()?;
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    let zero_res = search_skills(&deps, &base_req(None, "rust", "op-0", 0));
    let over_res = search_skills(&deps, &base_req(None, "rust", "op-26", 26));

    assert!(matches!(zero_res, Err(ApplicationError::InvalidArgs(_))));
    assert!(matches!(over_res, Err(ApplicationError::InvalidArgs(_))));
    assert_eq!(scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn bound_search_rejects_stale_generation() -> Result<(), String> {
    let sref = root_session("pull-stale")?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &sref)?;
    let mut stale = sref;
    stale.generation = 99;
    store.snapshots.set(stale.clone(), None);
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    let cfg = StaticConfig::valid()?;
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    let res = search_skills(&deps, &base_req(Some(stale), "rust", "op-stale", 5));

    assert!(matches!(
        res,
        Err(ApplicationError::SessionBindingConflict(_))
    ));
    assert_eq!(scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn bound_search_never_mutates_session_delivery_or_ema() -> Result<(), String> {
    let sref = root_session("pull-2")?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &sref)?;
    store.permit(FIRST, bound(&sref, "op-s"), 1, 1, 2_000);
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    scorer.set_noul(vec![0], MockScorer::score_single(0, 8_900));
    let cfg = StaticConfig::valid()?;
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    let res = search_skills(
        &deps,
        &base_req(Some(sref.clone()), "rust file io", "op-s", 5),
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(res.ranker, "systemone");
    assert_eq!(res.results.len(), 1);
    assert!(store.scored_commits.borrow().is_empty());
    assert!(store.stage_calls.borrow().is_empty());
    Ok(())
}

fn run_single_rust_search(
    session_id: &str,
    op_id: &str,
    wire: skill_issue_application::ports::ScorerWireOutcome,
) -> Result<Result<skill_issue_application::pull::SearchResponse, ApplicationError>, String> {
    let sref = root_session(session_id)?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &sref)?;
    store.permit(FIRST, search(op_id), 1, 1, 2_000);
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    scorer.set_noul(vec![0], wire);
    let cfg = StaticConfig::valid()?;
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };
    Ok(search_skills(&deps, &base_req(None, "rust", op_id, 5)))
}

#[test]
fn auth_failure_does_not_fall_back_to_lexical() -> Result<(), String> {
    let res = run_single_rust_search(
        "pull-auth",
        "op-auth",
        skill_issue_application::ports::ScorerWireOutcome::AuthError {
            status: 401,
            detail: "bad key".into(),
        },
    )?;

    assert!(matches!(res, Err(ApplicationError::ScorerAuthFailed(_))));
    Ok(())
}

#[test]
fn partial_batch_search_surfaces_degraded_reason() -> Result<(), String> {
    let sref = root_session("pull-part")?;
    let store = started_store(make_many_records(31), &sref)?;
    store.permit(FIRST, search("op-part"), 1, 1, 2_000);
    store.permit(FIRST, search("op-part"), 3, 2, 2_000);
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    scorer.set_noul(
        (0..31).collect(),
        skill_issue_application::ports::ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    scorer.set_choice(
        0,
        (0..15).collect(),
        MockScorer::choice_single(0, 8_500, 1_000),
    );
    scorer.set_choice(
        1,
        (15..30).collect(),
        MockScorer::choice_single(15, 7_800, 1_000),
    );
    scorer.set_choice(
        2,
        vec![30],
        skill_issue_application::ports::ScorerWireOutcome::ParseError("bad chunk".into()),
    );
    let cfg = StaticConfig::valid()?;
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    let res = search_skills(&deps, &base_req(None, "skill description", "op-part", 5))
        .map_err(|e| e.to_string())?;

    assert_eq!(res.ranker, "systemone");
    assert_eq!(res.method, "choice");
    assert_eq!(res.degraded_reason, Some("partial_batch"));
    Ok(())
}

#[test]
fn empty_scores_chunk_returns_bad_response() -> Result<(), String> {
    let res = run_single_rust_search(
        "pull-empty-chunk",
        "op-empty-chunk",
        skill_issue_application::ports::ScorerWireOutcome::Scores(
            skill_issue_application::ports::ScorerChunkResult {
                observations: Vec::new(),
            },
        ),
    )?;

    assert!(matches!(
        res,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "bad_response"
    ));
    Ok(())
}

#[test]
fn search_rejects_missing_endpoint_even_when_scorer_disabled() -> Result<(), String> {
    let sref = root_session("pull-offline-missing")?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &sref)?;
    let mut cfg = StaticConfig::valid()?;
    cfg.global.scorer_enabled = false;
    cfg.endpoint = Err(ApplicationError::ScorerConfigInvalid("missing url".into()));
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    let res = search_skills(&deps, &base_req(None, "rust", "op-missing", 5));

    assert!(matches!(res, Err(ApplicationError::ScorerConfigInvalid(_))));
    assert_eq!(scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn search_429_overflow_surfaces_bounded_code_without_raw_header() -> Result<(), String> {
    let raw = "999999999999999999999999999999";
    let res = run_single_rust_search(
        "pull-429-ovf",
        "op-429-ovf",
        skill_issue_application::ports::ScorerWireOutcome::Http429 {
            retry_after_raw: Some(raw.into()),
        },
    )?
    .map_err(|e| e.to_string())?;

    assert_eq!(res.ranker, "fts5");
    assert_eq!(res.degraded_reason, Some("retry_after_overflow"));
    Ok(())
}
