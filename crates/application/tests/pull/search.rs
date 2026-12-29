use skill_issue_application::ApplicationError;
use skill_issue_application::pull::{SearchDeps, SearchRequest, search_skills};
use skill_issue_domain::governor::{CommittedPermit, OperationScope, PostLimit};

use crate::fixtures::memory_store::MemoryCache;
use crate::fixtures::mock_scorer::MockScorer;
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};
use crate::fixtures::{PROJECT_ROOT, make_skill_record, nonzero, root_session, started_store};

#[test]
fn budget_refusal_returns_invocation_budget_error() -> Result<(), String> {
    let sref = root_session("pull-1")?;
    let store = started_store(vec![make_skill_record("rust-io", "Rust IO")], &sref)?;
    store.ledger.borrow_mut().permits.push(CommittedPermit {
        id: 1,
        scope: OperationScope::UnboundSearch {
            operation_id: "op-1".into(),
        },
        charged_ms: 1_000,
        consumed: true,
    });
    let mut cfg = StaticConfig::valid()?;
    cfg.global.invocation.max_posts_per_minute = PostLimit::AtMost(nonzero(1));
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

    let res = search_skills(
        &deps,
        &SearchRequest {
            query: "async rust".into(),
            limit: 5,
            include_delivered: true,
            offline: false,
            session: None,
            project_root: PROJECT_ROOT.into(),
            operation_id: "op-2".into(),
            turn_seq: None,
        },
    );

    assert!(matches!(
        res,
        Err(ApplicationError::ScorerUnavailable { reason, .. }) if reason == "invocation_budget"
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
    scorer
        .noul_queue
        .borrow_mut()
        .push_back(MockScorer::score_single(0, 8_900));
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
        &SearchRequest {
            query: "rust file io".into(),
            limit: 5,
            include_delivered: true,
            offline: false,
            session: Some(sref.clone()),
            project_root: PROJECT_ROOT.into(),
            operation_id: "op-search".into(),
            turn_seq: None,
        },
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(res.ranker, "systemone");
    assert_eq!(res.results.len(), 1);
    let session = store.registry.borrow().sessions.get(&sref.key).cloned();
    assert!(session.is_some_and(|s| s.bindings.is_empty()));
    Ok(())
}
