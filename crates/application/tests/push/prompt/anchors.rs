use super::*;

mod acknowledgments;

fn set_partial(h: &PushHarness) {
    h.scorer.set_noul(
        (0..31).collect(),
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    h.scorer.set_choice(
        0,
        (0..15).collect(),
        MockScorer::choice_single(0, 8_500, 500),
    );
    h.scorer.set_choice(
        1,
        (15..30).collect(),
        MockScorer::choice_single(15, 8_500, 500),
    );
    h.scorer.set_choice(
        2,
        vec![30],
        ScorerWireOutcome::ParseError("bad group".into()),
    );
}

fn anchored(profile: InvocationProfile) -> Result<PushHarness, String> {
    let mut h = PushHarness::with_records(5_000, make_many_records(31))?;
    h.cfg.global.invocation.cache_ttl_ms = 0;
    h.cfg.global.invocation.profile = profile;
    h.store.allow_turn(&h.sref, "p2", 2, 5_000);
    h.store.permit(FIRST, prompt(&h.sref, 2), 3, 4, 5_000);
    h.store
        .reserve("p2", 2, h.anchored_snapshot(&["refactor", "sql", "schema"]));
    set_partial(&h);
    Ok(h)
}

#[test]
fn same_topic_partial_invalidates_without_setting_reset_pending() -> Result<(), String> {
    let h = anchored(InvocationProfile::Adaptive)?;

    let outcome = h.send("p2", "refactor SQL schema", 5_000);

    let commits = h.store.scored_commits.borrow();
    assert!(matches!(outcome, PushOutcome::Recommended(ref result) if result.partial_batch));
    assert_eq!(commits.len(), 1);
    assert!(commits[0].invalidate_anchor);
    assert_eq!(commits[0].new_anchor, None);
    assert!(!commits[0].reset_pending);
    Ok(())
}

#[test]
fn same_topic_wire_failure_invalidates_anchor_without_resetting_scores() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(5_000)?;
    h.store.allow_turn(&h.sref, "p2", 2, 5_000);
    h.store
        .reserve("p2", 2, h.anchored_snapshot(&["tune", "query"]));
    h.scorer.set_noul(
        vec![0],
        ScorerWireOutcome::ParseError("invalid scores".into()),
    );

    // Act
    let result = h.send("p2", "Tune query", 5_000);
    let commits = h.store.skipped_commits.borrow();

    // Assert
    assert_eq!(
        result,
        PushOutcome::Degraded {
            reason: "bad_response",
            detail: "invalid scores".into()
        }
    );
    assert_eq!(commits.len(), 1);
    assert!(commits[0].invalidate_anchor);
    assert!(!commits[0].reset_pending);
    Ok(())
}

#[test]
fn drifted_partial_requests_ema_reset_on_the_next_complete_score() -> Result<(), String> {
    let h = anchored(InvocationProfile::Adaptive)?;

    let partial = h.send("p2", "redesign typography palettes", 5_000);

    let commits = h.store.scored_commits.borrow();
    assert!(matches!(partial, PushOutcome::Recommended(ref result) if result.partial_batch));
    assert_eq!(commits.len(), 1);
    assert!(commits[0].topic_reset);
    assert!(commits[0].reset_pending);
    assert!(commits[0].invalidate_anchor);
    assert!(!commits[0].consume_focus);
    Ok(())
}

#[test]
fn complete_score_replaces_anchor_without_invalidation_or_reset_pending() -> Result<(), String> {
    let h = PushHarness::new(1_000)?;
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 8_000));

    let outcome = h.send("p1", "refactor SQL schema", 1_000);

    let commits = h.store.scored_commits.borrow();
    assert!(matches!(outcome, PushOutcome::Recommended(ref result) if !result.partial_batch));
    assert_eq!(commits.len(), 1);
    assert!(commits[0].new_anchor.is_some());
    assert!(!commits[0].invalidate_anchor);
    assert!(!commits[0].reset_pending);
    Ok(())
}

#[test]
fn partial_ack_preserves_the_existing_anchor() -> Result<(), String> {
    let h = anchored(InvocationProfile::EveryTurn)?;

    let outcome = h.send("p2", "ok", 5_000);

    assert!(matches!(outcome, PushOutcome::Recommended(ref result) if result.partial_batch));
    let commits = h.store.scored_commits.borrow();
    assert_eq!(commits.len(), 1);
    assert!(!commits[0].invalidate_anchor);
    assert_eq!(commits[0].new_anchor, None);
    Ok(())
}

#[test]
fn choice_margin_below_optional_threshold_abstains() -> Result<(), String> {
    let h = PushHarness::new(1_000)?;
    h.scorer.set_noul(
        vec![0],
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    h.scorer
        .set_choice(0, vec![0], MockScorer::choice_single(0, 8_000, 7_500));

    let outcome = h.send("p1", "optimize SQL", 1_000);

    let scored = &h.store.scored_commits.borrow()[0].candidates[0];
    assert_eq!(scored.observation.score_bps, 500);
    assert_eq!(
        scored.observation.tier,
        skill_issue_domain::activation::Tier::None
    );
    assert!(matches!(outcome, PushOutcome::Recommended(ref result)
        if result.mode == "choice" && result.required_ids.is_empty() && result.optional_ids.is_empty()));
    Ok(())
}

#[test]
fn topic_drift_stays_isolated_from_phase2_concepts_and_morphology() -> Result<(), String> {
    // Arrange: anchor has surface tokens ["refactor", "sql", "schema"].
    let mut h = PushHarness::new(5_000)?;
    h.cfg.global.invocation.cache_ttl_ms = 0;
    h.store.allow_turn(&h.sref, "p2", 2, 5_000);
    h.store
        .reserve("p2", 2, h.anchored_snapshot(&["refactor", "sql", "schema"]));
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 8_000));

    // Act: "tune database query" shares Phase 2 database/SQL concepts with the anchor
    // but zero surface tokens, so isolated surface drift is 10_000 bps >= 7_000 bps.
    let outcome = h.send("p2", "tune database query", 5_000);

    // Assert
    let commits = h.store.scored_commits.borrow();
    assert!(matches!(outcome, PushOutcome::Recommended(_)));
    assert_eq!(commits.len(), 1);
    assert!(commits[0].topic_reset);
    Ok(())
}

#[test]
fn weak_touch_tags_preserve_raw_query_exact_skill_id_equality_in_stage1() -> Result<(), String> {
    // Arrange: 65 eligible records (> 64 cutoff) where weak touch tag "sql" is appended to fts.
    use skill_issue_application::ports::RetrievalSkill;
    use skill_issue_application::scoring::key_builder::{
        DualStage1Query, select_semantic_shortlist_dual,
    };
    use skill_issue_domain::retrieval::RetrievalArmConfig;

    let mut records = make_many_records(65);
    records[0] = make_skill_record("pdf-extract", "Extract text from PDF files");
    let h = PushHarness::with_records(5_000, records.clone())?;
    let retrieval: Vec<RetrievalSkill> = records.iter().map(RetrievalSkill::from).collect();

    // Act: dual query keeps raw = "pdf-extract" while fts carries weak tag "sql".
    let selected = select_semantic_shortlist_dual(
        &h.store,
        "/repo",
        DualStage1Query {
            raw: "pdf-extract",
            fts: "pdf-extract sql",
            pull_scope: false,
            arms: RetrievalArmConfig::phase2_default(),
        },
        64,
        1,
        retrieval,
    )
    .map_err(|err| err.to_string())?;

    // Assert: exact skill_id match against raw prompt survives weak tag enrichment.
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].key.skill_id, "pdf-extract");
    Ok(())
}
