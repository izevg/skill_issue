use super::*;

use std::cell::RefCell;

use skill_issue_application::ports::{ScorerChunkResult, StateStorePort};

use crate::fixtures::mock_scorer::NoulCallback;

#[test]
fn audit_busy_prompt_with_different_id_cannot_start_second_batch() -> Result<(), String> {
    use skill_issue_application::ports::PromptOwnerOutcome;

    let h = PushHarness::new("single-flight", 1_000)?;
    h.store
        .claim_owner_queue
        .borrow_mut()
        .extend([PromptOwnerOutcome::Claimed, PromptOwnerOutcome::InFlight]);
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 7_500));
    let overlapping = RefCell::new(None);
    let before_reply = |_: &skill_issue_application::ports::NoulChunkRequest| {
        h.clock.set(1_001);
        *overlapping.borrow_mut() = Some(h.send("p2", "other task", 1_001));
        *h.store.force_stale_commit.borrow_mut() = true;
    };
    let scorer = NoulCallback {
        scorer: &h.scorer,
        before_reply: &before_reply,
    };
    let deps = PushDeps {
        store: &h.store,
        cache: &h.cache,
        scorer: &scorer,
        config: &h.cfg,
        clock: &h.clock,
    };

    let first = handle_user_prompt(
        &deps,
        &prompt_req(h.sref.clone(), "p1", "Tune query", 1_000),
    );

    assert_eq!(
        *overlapping.borrow(),
        Some(PushOutcome::Skipped(SkipReason::InFlight))
    );
    assert!(matches!(
        first,
        PushOutcome::Degraded {
            reason: "stale_fence",
            ..
        }
    ));
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn audit_partial_substantive_turn_invalidates_previous_anchor() -> Result<(), String> {
    let mut h = PushHarness::with_records("anchor-partial", 1_000, make_many_records(31))?;
    h.cfg.global.invocation.cache_ttl_ms = 0;
    h.scorer.set_noul(
        (0..31).collect(),
        ScorerWireOutcome::Scores(ScorerChunkResult {
            observations: (0..31)
                .map(|handle| CachedObservation {
                    handle,
                    score_bps: 500,
                    group_id: 0,
                    none_bps: None,
                })
                .collect(),
        }),
    );
    let first = h.send("p1", "original topic", 1_000);
    h.clock.set(5_000);
    h.scorer.set_noul(
        (0..31).collect(),
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    h.scorer
        .set_choice(0, (0..15).collect(), MockScorer::choice_single(0, 800, 100));
    h.scorer.set_choice(
        1,
        (15..30).collect(),
        MockScorer::choice_single(15, 800, 100),
    );
    h.scorer.set_choice(
        2,
        vec![30],
        ScorerWireOutcome::ParseError("bad group".into()),
    );
    let partial = h.send("p2", "original topic", 5_000);
    h.clock.set(10_000);

    let ack = h.send("p3", "ok", 10_000);

    assert!(matches!(first, PushOutcome::Recommended(ref out) if !out.partial_batch));
    assert!(matches!(partial, PushOutcome::Recommended(ref out) if out.partial_batch));
    assert_ne!(ack, PushOutcome::Skipped(SkipReason::StableAck));
    Ok(())
}

#[test]
fn complete_score_consumes_only_the_snapshotted_focus_bits() -> Result<(), String> {
    let mut h = PushHarness::new("focus-complete", 1_000)?;
    h.cfg.privacy.allow_read_signals = true;
    h.store.registry.borrow_mut().record_touch(
        &h.sref,
        TouchSet {
            strong: 0b1000,
            weak: 0,
        },
        900,
        900,
    );
    *h.store.on_reserve_hook.borrow_mut() = Some(TouchSet {
        strong: 0b10000,
        weak: 0,
    });
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 8_500));

    let outcome = h.send("p1", "Tune query", 1_000);

    let focus = h.store.registry.borrow().snapshot_focus(&h.sref, 1_000);
    assert!(matches!(outcome, PushOutcome::Recommended(_)));
    assert_eq!(
        focus
            .as_ref()
            .map(skill_issue_domain::session::FocusSnapshot::strong),
        Some(0b10000)
    );
    Ok(())
}

#[test]
fn weak_touch_enriches_stage_one_query() -> Result<(), String> {
    let h = PushHarness::with_records("weak-focus", 1_000, make_many_records(65))?;
    let touch = skill_issue_domain::governor::map_workspace_path("migrations/readme.lock");
    h.store
        .record_workspace_touch(&h.sref, "tool-id", touch, 900)
        .map_err(|e| e.to_string())?;
    h.seed_lexical_hits(65);
    h.scorer
        .set_noul((0..64).collect(), MockScorer::score_single(0, 8_000));

    let outcome = h.send("p1", "review changes", 1_000);

    assert!(matches!(outcome, PushOutcome::Recommended(_)));
    assert_eq!(touch.strong, 0);
    assert_ne!(touch.weak, 0);
    assert_eq!(*h.store.lexical_queries.borrow(), ["review changes sql"]);
    Ok(())
}

#[test]
fn timeout_marks_debounce_at_admission() -> Result<(), String> {
    let h = PushHarness::new("timeout-debounce", 1_000)?;
    h.scorer.set_noul(vec![0], ScorerWireOutcome::Timeout);
    let first = h.send("p1", "Tune query", 1_000);
    h.clock.set(1_001);

    let repeated = h.send("p2", "Tune query", 1_001);

    assert!(matches!(
        first,
        PushOutcome::Degraded {
            reason: "transport",
            ..
        }
    ));
    assert_eq!(repeated, PushOutcome::Skipped(SkipReason::Debounced));
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn session_post_ceiling_survives_a_scorer_endpoint_switch() -> Result<(), String> {
    use skill_issue_application::ports::PermitAdmission;
    use skill_issue_domain::governor::PostLimit;

    let mut h = PushHarness::new("session-cap-endpoint-switch", 1_000)?;
    h.cfg.global.invocation.max_posts_per_session = PostLimit::AtMost(crate::fixtures::nonzero(1));
    h.cfg.global.invocation.max_posts_per_minute = PostLimit::AtMost(crate::fixtures::nonzero(1));
    let first = h.seed_scored_first_turn();
    h.cfg.endpoint = SystemOneEndpointConfig::validate_new(
        "https://other.example",
        crate::fixtures::MODEL_PIN,
        None,
    );
    h.store
        .admit_queue
        .borrow_mut()
        .push_back(Ok(PermitAdmission::Denied(SkipReason::Budget)));
    h.clock.set(2_000);

    let switched = h.send("p2", "write migrations", 2_000);

    assert!(matches!(first, PushOutcome::Recommended(_)));
    assert_eq!(switched, PushOutcome::Skipped(SkipReason::Budget));
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn same_topic_smooths_the_next_accepted_score() -> Result<(), String> {
    let mut h = PushHarness::new("ema-same-topic", 1_000)?;
    h.cfg.global.ema_alpha_bps = 5_000;
    h.cfg.global.invocation.cache_ttl_ms = 0;
    let topic = "tune database query";
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 9_000));
    let first = h.send("p1", topic, 1_000);
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 4_000));
    h.clock.set(5_000);

    let second = h.send("p2", topic, 5_000);

    let snapshot = h
        .store
        .load_session_snapshot(&h.sref, 5_000)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "missing session".to_string())?;
    assert!(matches!(first, PushOutcome::Recommended(_)));
    assert!(matches!(second, PushOutcome::Recommended(_)));
    assert_eq!(
        snapshot.bindings[0].score.map(|score| score.ema_bps),
        Some(6_500)
    );
    Ok(())
}

#[test]
fn unscored_drift_resets_ema_on_the_next_accepted_score() -> Result<(), String> {
    let mut h = PushHarness::new("ema-reset-pending", 1_000)?;
    h.cfg.global.ema_alpha_bps = 5_000;
    h.cfg.global.invocation.cache_ttl_ms = 0;
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 9_000));
    let first = h.send("p1", "tune database query", 1_000);
    h.scorer
        .set_noul(vec![0], ScorerWireOutcome::ParseError("bad group".into()));
    h.clock.set(3_000);
    let drift = h.send("p2", "rename typography palettes", 3_000);
    let pending = h
        .store
        .load_session_snapshot(&h.sref, 3_000)
        .map_err(|e| e.to_string())?
        .is_some_and(|snapshot| snapshot.reset_pending);
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 4_000));
    h.clock.set(5_000);

    let resumed = h.send("p3", "tune database query", 5_000);

    let snapshot = h
        .store
        .load_session_snapshot(&h.sref, 5_000)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "missing session".to_string())?;
    assert!(matches!(first, PushOutcome::Recommended(_)));
    assert!(matches!(
        drift,
        PushOutcome::Degraded {
            reason: "bad_response",
            ..
        }
    ));
    assert!(matches!(resumed, PushOutcome::Recommended(_)));
    assert!(pending);
    assert_eq!(
        snapshot.bindings[0].score.map(|score| score.ema_bps),
        Some(4_000)
    );
    assert!(!snapshot.reset_pending);
    Ok(())
}
