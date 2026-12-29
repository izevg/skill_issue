use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{PermitAdmission, PostDebitRequest};
use skill_issue_application::pull::{SearchDeps, SearchRequest, search_skills};
use skill_issue_domain::governor::{GrantRequest, OperationScope, PostLimit};
use skill_issue_domain::session::SessionRef;

use crate::fixtures::memory_store::MemoryStore;
use crate::fixtures::mock_scorer::{MemoryCache, MockScorer};
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};
use crate::fixtures::{
    PROJECT_ROOT, make_many_records, make_skill_record, nonzero, root_session, started_store,
};

mod authorization;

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

fn spend_one_unbound_permit(store: &MemoryStore, cfg: &StaticConfig) -> Result<(), String> {
    let ep = cfg.endpoint.clone().map_err(|e| e.to_string())?;
    let admitted = skill_issue_application::ports::StateStorePort::admit_and_consume_post_permit(
        store,
        &PostDebitRequest {
            endpoint_key: ep.canonical_identity().to_string(),
            grant: GrantRequest {
                scope: OperationScope::UnboundSearch {
                    operation_id: "op-seed".into(),
                },
                now_ms: 1_000,
                retry_until_ms: 0,
                breaker_allowed: true,
                deadline_ms: 5_000,
                durable_available: true,
                config: cfg.global.invocation,
            },
            fence: skill_issue_application::ports::BreakerFence::capture(
                &skill_issue_domain::breaker::BreakerState::closed(),
            ),
            session_fence: skill_issue_application::ports::DebitSessionFence::Unbound,
            required_posts: 1,
            debounce: None,
        },
    )
    .map_err(|e| e.to_string())?;
    matches!(admitted, PermitAdmission::Admitted(_))
        .then_some(())
        .ok_or_else(|| format!("fixture permit was not admitted: {admitted:?}"))
}

#[test]
fn budget_refusal_returns_invocation_budget_error() -> Result<(), String> {
    let sref = root_session("pull-1")?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &sref)?;
    let mut cfg = StaticConfig::valid()?;
    cfg.global.invocation.max_posts_per_minute = PostLimit::AtMost(nonzero(1));
    spend_one_unbound_permit(&store, &cfg)?;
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
    let session = store.registry.borrow().sessions.get(&sref.key).cloned();
    assert!(session.is_some_and(|s| s.bindings.is_empty()));
    Ok(())
}

fn run_single_rust_search(
    session_id: &str,
    op_id: &str,
    wire: skill_issue_application::ports::ScorerWireOutcome,
) -> Result<Result<skill_issue_application::pull::SearchResponse, ApplicationError>, String> {
    let sref = root_session(session_id)?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &sref)?;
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
