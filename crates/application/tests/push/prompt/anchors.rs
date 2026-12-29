use super::*;
use skill_issue_application::ports::{ScorerChunkResult, StateStorePort};

fn set_complete(h: &PushHarness, score_bps: u16) {
    h.scorer.set_noul(
        (0..31).collect(),
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: (0..31)
                .map(|handle| CachedObservation {
                    handle,
                    score_bps,
                    group_id: 0,
                    none_bps: None,
                })
                .collect(),
        }),
    );
}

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

fn anchored(id: &str, profile: InvocationProfile) -> Result<PushHarness, String> {
    let mut h = PushHarness::with_records(id, 1_000, make_many_records(31))?;
    h.cfg.global.invocation.cache_ttl_ms = 0;
    h.cfg.global.invocation.profile = profile;
    set_complete(&h, 9_000);
    let first = h.send("p1", "refactor SQL schema", 1_000);
    matches!(first, PushOutcome::Recommended(ref result) if !result.partial_batch)
        .then_some(())
        .ok_or_else(|| format!("fixture did not establish an anchor: {first:?}"))?;
    h.clock.set(5_000);
    set_partial(&h);
    Ok(h)
}

#[test]
fn same_topic_partial_does_not_set_reset_pending() -> Result<(), String> {
    let h = anchored("partial-same", InvocationProfile::Adaptive)?;

    let outcome = h.send("p2", "refactor SQL schema", 5_000);
    let snapshot = h
        .store
        .load_session_snapshot(&h.sref, 5_000)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "missing session".to_string())?;

    assert!(matches!(outcome, PushOutcome::Recommended(ref result) if result.partial_batch));
    assert!(!snapshot.reset_pending);
    Ok(())
}

#[test]
fn drifted_partial_requests_ema_reset_on_the_next_complete_score() -> Result<(), String> {
    let mut h = anchored("partial-drift", InvocationProfile::Adaptive)?;
    h.cfg.global.ema_alpha_bps = 5_000;
    let partial = h.send("p2", "redesign typography palettes", 5_000);
    let pending = h
        .store
        .load_session_snapshot(&h.sref, 5_000)
        .map_err(|e| e.to_string())?
        .is_some_and(|snapshot| snapshot.reset_pending);
    h.clock.set(9_000);
    set_complete(&h, 4_000);

    let completed = h.send("p3", "redesign typography palettes", 9_000);
    let snapshot = h
        .store
        .load_session_snapshot(&h.sref, 9_000)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "missing session".to_string())?;

    assert!(matches!(partial, PushOutcome::Recommended(ref result) if result.partial_batch));
    assert!(matches!(completed, PushOutcome::Recommended(ref result) if !result.partial_batch));
    assert!(pending);
    assert!(!snapshot.reset_pending);
    assert_eq!(
        snapshot.bindings[0].score.map(|obs| obs.ema_bps),
        Some(4_000)
    );
    Ok(())
}

#[test]
fn complete_score_replaces_anchor_without_invalidation_or_reset_pending() -> Result<(), String> {
    let h = PushHarness::new("complete-anchor", 1_000)?;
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
    let h = anchored("partial-ack", InvocationProfile::EveryTurn)?;
    let previous = h.store.anchors.borrow().get(&h.sref.key).cloned();

    let outcome = h.send("p2", "ok", 5_000);

    assert!(matches!(outcome, PushOutcome::Recommended(ref result) if result.partial_batch));
    assert!(previous.is_some());
    assert_eq!(h.store.anchors.borrow().get(&h.sref.key), previous.as_ref());
    Ok(())
}

#[test]
fn choice_margin_below_optional_threshold_abstains() -> Result<(), String> {
    let h = PushHarness::new("choice-abstain", 1_000)?;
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

    assert!(matches!(outcome, PushOutcome::Recommended(ref result)
        if result.mode == "choice" && result.required_ids.is_empty() && result.optional_ids.is_empty()));
    Ok(())
}
