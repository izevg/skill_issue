use super::*;
use skill_issue_application::ports::BindingSnapshot;
use skill_issue_domain::{
    activation::Tier,
    session::{BindingStatus, FocusSnapshot, ScoreObservation},
};

pub(super) fn focus(h: &PushHarness, strong: u64, at: u32) -> Option<FocusSnapshot> {
    let mut reg = h.store.registry.borrow().clone();
    reg.record_touch(&h.sref, TouchSet { strong, weak: 0 }, at.into(), at.into());
    reg.snapshot_focus(&h.sref, at.into())
}

#[test]
fn weak_touch_is_not_used_at_pass_through_limit() -> Result<(), String> {
    // Arrange
    let h = PushHarness::with_records(1_000, make_many_records(64))?;
    let mut current = snapshot(&h.sref);
    current.weak_touch_mask = 4;
    h.store.reserve("p1", 1, current);
    h.scorer
        .set_noul((0..64).collect(), MockScorer::score_single(0, 8_000));

    // Act
    let output = h.send("p1", "review changes", 1_000);
    let commits = h.store.scored_commits.borrow();

    // Assert
    assert!(matches!(output, PushOutcome::Recommended(_)));
    assert_eq!(commits[0].used_weak_mask, 0);
    Ok(())
}

#[test]
fn scorer_response_with_only_unknown_handles_cannot_commit_candidates() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(1_000)?;
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(2, 8_000));

    // Act
    let output = h.send("p1", "optimize query", 1_000);

    // Assert
    assert_eq!(
        output,
        PushOutcome::Degraded {
            reason: "bad_response",
            detail: "empty scored candidate set".into()
        }
    );
    assert_eq!(h.store.scored_commits.borrow().len(), 0);
    Ok(())
}

#[test]
fn delivered_binding_is_excluded_from_automatic_recommendation() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(1_000)?;
    let mut current = snapshot(&h.sref);
    current.bindings.push(BindingSnapshot {
        key: make_skill_record("sql-opt", "SQL tuning").key,
        status: BindingStatus::Delivered,
        delivered_via: Some(skill_issue_domain::session::DeliveryChannel::Mcp),
        score: None,
        last_recommended_turn: None,
        reentry_armed: false,
    });
    h.store.reserve("p1", 1, current);

    // Act
    let output = h.send("p1", "optimize query", 1_000);

    // Assert
    assert_eq!(output, PushOutcome::Skipped(SkipReason::Empty));
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn no_longer_recommendable_hydrated_skill_cannot_become_required() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(1_000)?;
    let mut row = make_skill_record("sql-opt", "SQL tuning");
    row.recommendable = false;
    h.store
        .payloads
        .set(("/repo".into(), 1, row.key.clone()), row);
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 8_500));

    // Act
    let output = h.send("p1", "optimize query", 1_000);
    let commits = h.store.scored_commits.borrow();

    // Assert
    assert!(matches!(output, PushOutcome::Recommended(_)));
    assert_eq!(commits[0].candidates[0].observation.tier, Tier::None);
    assert!(!commits[0].candidates[0].observation.eligible);
    Ok(())
}

#[test]
fn complete_score_consumes_only_the_snapshotted_focus_bits() -> Result<(), String> {
    // Arrange
    let mut h = PushHarness::new(1_000)?;
    h.cfg.privacy.allow_read_signals = true;
    let mut current = snapshot(&h.sref);
    current.focus = focus(&h, 0b1000, 900);
    h.store.reserve("p1", 1, current.clone());
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 8_500));
    // Act
    let outcome = h.send("p1", "Tune query", 1_000);
    // Assert
    let commit = &h.store.scored_commits.borrow()[0];
    assert!(matches!(outcome, PushOutcome::Recommended(_)));
    assert_eq!(commit.focus, current.focus);
    assert_eq!(commit.used_strong_mask, 0b1000);
    assert_eq!(commit.used_weak_mask, 0);
    assert!(commit.consume_focus);
    Ok(())
}

#[test]
fn weak_touch_enriches_stage_one_query() -> Result<(), String> {
    // Arrange
    let h = PushHarness::with_records(1_000, make_many_records(65))?;
    let mut current = snapshot(&h.sref);
    current.weak_touch_mask = 4;
    h.store.reserve("p1", 1, current);
    h.seed_lexical_hits(65);
    h.scorer
        .set_noul((0..64).collect(), MockScorer::score_single(0, 8_000));
    // Act
    let outcome = h.send("p1", "review changes", 1_000);
    // Assert
    assert!(matches!(outcome, PushOutcome::Recommended(_)));
    assert_eq!(h.store.scored_commits.borrow()[0].used_weak_mask, 4);
    assert_eq!(*h.store.lexical_queries.borrow(), ["review changes sql"]);
    Ok(())
}

fn prior_score(reset_pending: bool) -> Result<PushHarness, String> {
    let mut h = PushHarness::new(5_000)?;
    h.cfg.global.ema_alpha_bps = 5_000;
    h.cfg.global.invocation.cache_ttl_ms = 0;
    let mut previous = h.anchored_snapshot(&["tune", "database", "query"]);
    previous.reset_pending = reset_pending;
    previous.bindings.push(BindingSnapshot {
        key: make_skill_record("sql-opt", "SQL tuning").key,
        status: BindingStatus::Recommended,
        delivered_via: None,
        score: Some(ScoreObservation {
            score_bps: 9_000,
            ema_bps: 9_000,
            tier: Tier::Required,
            eligible: true,
        }),
        last_recommended_turn: Some(1),
        reentry_armed: false,
    });
    h.store.allow_turn(&h.sref, "p2", 2, 5_000);
    h.store.reserve("p2", 2, previous);
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 4_000));
    Ok(h)
}

#[test]
fn same_topic_smooths_the_next_accepted_score() -> Result<(), String> {
    let h = prior_score(false)?;

    let second = h.send("p2", "tune database query", 5_000);

    let commit = &h.store.scored_commits.borrow()[0];
    assert!(matches!(second, PushOutcome::Recommended(_)));
    assert_eq!(commit.candidates[0].observation.ema_bps, 6_500);
    assert!(!commit.topic_reset);
    Ok(())
}

#[test]
fn unscored_drift_resets_ema_on_the_next_accepted_score() -> Result<(), String> {
    let h = prior_score(true)?;

    let resumed = h.send("p2", "tune database query", 5_000);

    let commit = &h.store.scored_commits.borrow()[0];
    assert!(matches!(resumed, PushOutcome::Recommended(_)));
    assert_eq!(commit.candidates[0].observation.ema_bps, 4_000);
    assert!(commit.topic_reset);
    assert!(!commit.reset_pending);
    assert!(commit.consume_focus);
    Ok(())
}

fn send_with_excluded_65th(
    excluded: skill_issue_application::ports::IndexedSkillRecord,
) -> Result<(PushOutcome, Vec<String>), String> {
    let mut records = make_many_records(64);
    records.push(excluded);
    let h = PushHarness::with_records(1_000, records)?;
    h.scorer
        .set_noul((0..64).collect(), MockScorer::score_single(0, 8_200));
    let outcome = h.send("p1", "review changes", 1_000);
    let queries = h.store.lexical_queries.borrow().clone();
    Ok((outcome, queries))
}

#[test]
fn muted_65th_item_preserves_64_item_push_passthrough_without_lexical_query() -> Result<(), String>
{
    // Arrange
    let mut muted = make_skill_record("muted-65", "Muted 65th skill");
    muted.muted = true;

    // Act
    let (outcome, queries) = send_with_excluded_65th(muted)?;

    // Assert
    assert!(matches!(outcome, PushOutcome::Recommended(_)));
    assert!(queries.is_empty());
    Ok(())
}

#[test]
fn workflow_only_65th_item_preserves_64_item_push_passthrough_without_lexical_query()
-> Result<(), String> {
    // Arrange
    let mut wf = make_skill_record("wf-65", "Workflow 65th skill");
    wf.workflow_only = true;

    // Act
    let (outcome, queries) = send_with_excluded_65th(wf)?;

    // Assert
    assert!(matches!(outcome, PushOutcome::Recommended(_)));
    assert!(queries.is_empty());
    Ok(())
}

#[test]
fn stale_catalog_publish_during_large_push_shortlist_degrades_with_stale_fence()
-> Result<(), String> {
    // Arrange
    let h = PushHarness::with_records(1_000, make_many_records(65))?;
    h.store.semantic_conflict(1);

    // Act
    let outcome = h.send("p1", "review changes", 1_000);

    // Assert
    assert!(matches!(
        outcome,
        PushOutcome::Degraded {
            reason: "stale_fence",
            ..
        }
    ));
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}
