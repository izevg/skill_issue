use skill_issue_application::ports::{IndexedSkillRecord, LexicalCandidateHit, ScorerWireOutcome};
use skill_issue_application::pull::{SearchDeps, SearchRequest, search_skills};
use skill_issue_application::{ApplicationError, scoring::key_builder::select_semantic_shortlist};
use skill_issue_domain::retrieval::LexicalEvidence;

use super::{PROJECT_ROOT, base_req};
use crate::fixtures::memory_store::routes::{FIRST, RetrievalMode, bound, search};
use crate::fixtures::mock_scorer::{MemoryCache, MockScorer};
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};
use crate::fixtures::{make_many_records, make_skill_record, root_session, started_store};

fn lexical_hit(record: IndexedSkillRecord, bm25: f64) -> LexicalCandidateHit {
    LexicalCandidateHit {
        record: (&record).into(),
        evidence: LexicalEvidence {
            bm25,
            ..LexicalEvidence::default()
        },
    }
}

#[test]
fn lexical_scoring_joins_hits_to_eligible_scoped_records() -> Result<(), String> {
    // Arrange
    let session = root_session("lexical-score")?;
    let record = make_skill_record("scoped", "Guide");
    let blocked = make_skill_record("other", "Guide");
    let store = started_store(vec![record.clone(), blocked.clone()], &session)?;
    store.lexical_hits(
        1,
        RetrievalMode::Semantic,
        vec![
            lexical_hit(record.clone(), -1.0),
            lexical_hit(blocked, -2.0),
        ],
    );

    // Act
    let scores = skill_issue_application::scoring::score_lexical_candidates(
        &store,
        PROJECT_ROOT,
        "scoped",
        &[record],
    )
    .map_err(|error| error.to_string())?;
    let hits: Vec<_> = scores
        .iter()
        .map(|entry| (entry.skill_id.as_str(), entry.has_raw_positive_hit))
        .collect();

    // Assert
    assert_eq!(hits, [("scoped", true)]);
    Ok(())
}

#[test]
fn online_hydration_rejects_reordered_payloads_at_the_requested_revision() -> Result<(), String> {
    // Arrange
    let session = root_session("hydrate-reordered")?;
    let records = make_many_records(2);
    let store = started_store(records.clone(), &session)?;
    let (a, b) = (&records[0], &records[1]);
    store
        .payloads
        .set((PROJECT_ROOT.into(), 1, a.key.clone()), b.clone());
    store
        .payloads
        .set((PROJECT_ROOT.into(), 1, b.key.clone()), a.clone());

    // Act
    let result = select_semantic_shortlist(
        &store,
        PROJECT_ROOT,
        "query",
        64,
        1,
        vec![a.into(), b.into()],
    );

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog winner changed".into()
        ))
    );
    Ok(())
}

#[test]
fn online_hydration_requires_the_same_version_of_the_selected_slot() -> Result<(), String> {
    // Arrange
    let session = root_session("hydrate-version")?;
    let winner = make_skill_record("shared", "Guide");
    let store = started_store(vec![winner.clone()], &session)?;
    let mut stale = winner.clone();
    stale.key.version_hash = "old-version".into();
    store
        .payloads
        .set((PROJECT_ROOT.into(), 1, winner.key.clone()), stale);

    // Act
    let result =
        select_semantic_shortlist(&store, PROJECT_ROOT, "query", 1, 1, vec![(&winner).into()]);

    // Assert
    assert_eq!(
        result,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog winner changed".into()
        ))
    );
    Ok(())
}

#[test]
fn online_hydration_keeps_effective_session_controls_over_catalog_defaults() -> Result<(), String> {
    // Arrange
    let session = root_session("hydrate-controls")?;
    let mut catalog = make_skill_record("shared", "Guide");
    catalog.pinned = false;
    catalog.muted = true;
    let store = started_store(vec![catalog.clone()], &session)?;
    let mut effective = catalog;
    effective.pinned = true;
    effective.muted = false;
    let projected = vec![(&effective).into()];

    // Act
    let actual = select_semantic_shortlist(&store, PROJECT_ROOT, "query", 1, 1, projected);

    // Assert
    assert_eq!(actual, Ok(vec![effective]));
    Ok(())
}

#[test]
fn bound_muted_65th_item_preserves_64_item_online_passthrough() -> Result<(), String> {
    // Arrange
    let sref = root_session("pull-muted-65")?;
    let mut records = make_many_records(64);
    let mut muted = make_skill_record("muted-65", "Muted 65th skill");
    muted.muted = true;
    records.push(muted);
    let store = started_store(records.clone(), &sref)?;
    store.session_route(&sref, 1, &records);
    store.permit(FIRST, bound(&sref, "op-muted-65"), 1, 1, 2_000);
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    scorer.set_noul((0..64).collect(), MockScorer::score_single(0, 8_600));
    let cfg = StaticConfig::valid()?;
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    // Act
    let res = search_skills(
        &deps,
        &base_req(Some(sref), "nomatchquery", "op-muted-65", 5),
    )
    .map_err(|e| e.to_string())?;

    // Assert
    assert_eq!(res.ranker, "systemone");
    assert_eq!(res.results.len(), 1);
    assert_eq!(res.results[0].skill_id, "skill-000");
    assert!(store.lexical_queries.borrow().is_empty());
    Ok(())
}

#[test]
fn workflow_only_65th_item_preserves_64_item_online_passthrough() -> Result<(), String> {
    // Arrange
    let sref = root_session("pull-wf-65")?;
    let mut records = make_many_records(64);
    let mut wf = make_skill_record("wf-65", "Workflow only 65th skill");
    wf.workflow_only = true;
    records.push(wf);
    let store = started_store(records, &sref)?;
    store.permit(FIRST, search("op-wf-65"), 1, 1, 2_000);
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    scorer.set_noul((0..64).collect(), MockScorer::score_single(0, 8_400));
    let cfg = StaticConfig::valid()?;
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    // Act
    let res = search_skills(&deps, &base_req(None, "nomatchquery", "op-wf-65", 5))
        .map_err(|e| e.to_string())?;

    // Assert
    assert_eq!(res.ranker, "systemone");
    assert_eq!(res.results.len(), 1);
    assert!(store.lexical_queries.borrow().is_empty());
    Ok(())
}

#[test]
fn offline_pull_skips_semantic_catalog_read_and_retains_blank_description() -> Result<(), String> {
    // Arrange
    let sref = root_session("pull-off-blank")?;
    let blank = make_skill_record("blank-skill", "");
    let normal = make_skill_record("normal-skill", "Normal description");
    let store = started_store(vec![normal.clone()], &sref)?;
    store.catalog_route(1, RetrievalMode::Pull, &[blank.clone(), normal]);
    store.lexical_hits(1, RetrievalMode::Pull, vec![lexical_hit(blank, -4.0)]);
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
    let req = SearchRequest {
        offline: true,
        ..base_req(None, "quartzite", "op-off-blank", 5)
    };

    // Act
    let res = search_skills(&deps, &req).map_err(|e| e.to_string())?;

    // Assert
    assert_eq!(res.ranker, "fts5");
    assert_eq!(res.degraded_reason, Some("scorer_disabled"));
    assert_eq!(res.results.len(), 1);
    assert_eq!(res.results[0].skill_id, "blank-skill");
    assert_eq!(*store.list_eligible_calls.borrow(), 0);
    assert_eq!(scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn outage_fallback_excludes_session_muted_and_workflow_only_while_keeping_blank_description()
-> Result<(), String> {
    // Arrange
    let sref = root_session("pull-fallback-elig")?;
    let mut muted = make_skill_record("muted-skill", "Muted desc");
    muted.muted = true;
    let mut wf = make_skill_record("wf-skill", "Workflow desc");
    wf.workflow_only = true;
    let blank = make_skill_record("blank-skill", "");
    let normal = make_skill_record("normal-skill", "Normal desc");
    let all = vec![muted.clone(), wf.clone(), blank.clone(), normal.clone()];
    let store = started_store(vec![normal], &sref)?;
    store.session_route(&sref, 1, &all);
    store.lexical_hits(
        1,
        RetrievalMode::Pull,
        vec![
            lexical_hit(muted, -9.0),
            lexical_hit(wf, -8.0),
            lexical_hit(blank, -4.0),
        ],
    );
    store.permit(FIRST, bound(&sref, "op-fb-elig"), 1, 1, 2_000);
    let (cache, scorer, clock) = (
        MemoryCache::default(),
        MockScorer::default(),
        FixedClock::at(2_000),
    );
    scorer.set_noul(vec![0], ScorerWireOutcome::Timeout);
    let cfg = StaticConfig::valid()?;
    let deps = SearchDeps {
        store: &store,
        cache: &cache,
        scorer: &scorer,
        config: &cfg,
        clock: &clock,
    };

    // Act
    let res = search_skills(&deps, &base_req(Some(sref), "quartzite", "op-fb-elig", 5))
        .map_err(|e| e.to_string())?;

    // Assert
    assert_eq!(res.ranker, "fts5");
    assert_eq!(res.degraded_reason, Some("transport"));
    assert_eq!(
        res.results
            .iter()
            .map(|h| h.skill_id.as_str())
            .collect::<Vec<_>>(),
        ["blank-skill"]
    );
    Ok(())
}

#[test]
fn stale_lexical_evidence_fails_large_search_without_posting() -> Result<(), String> {
    // Arrange
    let sref = root_session("pull-stale-lex")?;
    let store = started_store(make_many_records(65), &sref)?;
    store.semantic_conflict(1);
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

    // Act
    let res = search_skills(&deps, &base_req(None, "rollback", "op-stale-lex", 5));

    // Assert
    assert_eq!(
        res,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    assert_eq!(scorer.total_posts(), 0);
    Ok(())
}
