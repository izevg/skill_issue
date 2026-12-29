use super::*;
use skill_issue_domain::breaker::CompletionOutcome;

#[test]
fn inflight_owner_skips_without_overwriting_active_turn() -> Result<(), String> {
    let h = PushHarness::new("s-inf", 1_000)?;
    h.store.inflight_owners.borrow_mut().insert(
        (h.sref.key.clone(), h.sref.generation),
        "other-owner".into(),
    );

    let out = h.send("p2", "optimize query", 1_000);

    assert_eq!(out, PushOutcome::Skipped(SkipReason::InFlight));
    assert_eq!(
        h.store.registry.borrow().sessions[&h.sref.key].last_applied_turn_seq,
        1
    );
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn partial_batch_preserves_focus_and_does_not_set_anchor() -> Result<(), String> {
    let h = PushHarness::with_records("s-part", 1_000, make_many_records(31))?;
    h.store.registry.borrow_mut().record_touch(
        &h.sref,
        TouchSet {
            strong: 0b1000,
            weak: 0,
        },
        900,
    );
    let original_focus = h.store.registry.borrow().snapshot_focus(&h.sref, 1_000);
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
        MockScorer::choice_single(0, 8_000, 1_000),
    );
    h.scorer.set_choice(
        1,
        (15..30).collect(),
        MockScorer::choice_single(15, 7_600, 1_000),
    );
    h.scorer.set_choice(
        2,
        vec![30],
        ScorerWireOutcome::ParseError("bad chunk".into()),
    );

    let out = h.send("p1", "skill description", 1_000);

    assert!(matches!(
        out,
        PushOutcome::Recommended(ref rec) if rec.partial_batch && rec.mode == "choice"
    ));
    assert!(h.store.anchors.borrow().get(&h.sref.key).is_none());
    assert_eq!(
        h.store.registry.borrow().snapshot_focus(&h.sref, 1_000),
        original_focus
    );
    Ok(())
}

#[test]
fn concurrent_touch_during_scoring_is_preserved_at_commit() -> Result<(), String> {
    let h = PushHarness::new("s-conc", 1_000)?;
    *h.store.on_reserve_hook.borrow_mut() = Some(TouchSet {
        strong: 0b1000,
        weak: 0,
    });

    let first = h.seed_scored_first_turn();
    h.clock.set(5_000);

    let second = h.send("p2", "ok", 5_000);

    assert!(matches!(first, PushOutcome::Recommended(_)));
    assert!(matches!(second, PushOutcome::Recommended(_)));
    assert_eq!(h.scorer.total_posts(), 2);
    Ok(())
}

#[test]
fn audit_does_not_start_choice_phase_that_cannot_fit_cap() -> Result<(), String> {
    let mut h = PushHarness::with_records("phase-cap", 1_000, make_many_records(31))?;
    h.cfg.global.invocation.max_posts_per_turn =
        skill_issue_domain::governor::PostLimit::AtMost(crate::fixtures::nonzero(2));
    h.scorer.set_noul(
        (0..31).collect(),
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );

    let outcome = h.send("p1", "skill description", 1_000);

    assert_eq!(outcome, PushOutcome::Skipped(SkipReason::Budget));
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

fn concurrent_choice(h: &PushHarness, first: ScorerWireOutcome, second: ScorerWireOutcome) {
    *h.scorer.start_initial_window.borrow_mut() = true;
    h.scorer.set_noul(
        (0..31).collect(),
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "unsupported".into(),
        },
    );
    h.scorer.set_choice(0, (0..15).collect(), first);
    h.scorer.set_choice(1, (15..30).collect(), second);
}

fn rate_limit() -> ScorerWireOutcome {
    ScorerWireOutcome::Http429 {
        retry_after_raw: Some("120".into()),
    }
}

#[test]
fn rate_limited_half_open_probe_finalizes_only_the_embargo() -> Result<(), String> {
    let h = PushHarness::new("rate-limited-probe", 62_000)?;
    let endpoint = h.endpoint()?;
    h.store.breakers.borrow_mut().insert(
        endpoint.canonical_identity().into(),
        BreakerState {
            mode: BreakerMode::Open,
            epoch: 1,
            consecutive_failures: 1,
            opened_at_ms: Some(1_000),
            open_until_ms: 61_000,
            retry_until_ms: 0,
            trip_origin: Some(TripOrigin::Transport),
        },
    );
    h.scorer.set_noul(vec![0], rate_limit());

    let outcome = h.send("p1", "optimize query", 62_000);

    let finalized = h.store.finalized.borrow();
    assert!(matches!(
        outcome,
        PushOutcome::Degraded {
            reason: "transport",
            ..
        }
    ));
    assert_eq!(finalized.len(), 1);
    assert!(finalized[0].fence.owner.is_some());
    assert_eq!(
        finalized[0].outcome,
        CompletionOutcome::Http429 {
            retry_after_ms: Some(120_000),
        }
    );
    Ok(())
}

fn auth_error() -> ScorerWireOutcome {
    ScorerWireOutcome::AuthError {
        status: 403,
        detail: "credential rejected".into(),
    }
}

#[test]
fn started_auth_reply_takes_precedence_over_immediate_fenced_embargo() -> Result<(), String> {
    let h = PushHarness::with_records("auth-429", 1_000, make_many_records(31))?;
    let ep = h.endpoint()?;
    concurrent_choice(&h, rate_limit(), auth_error());

    let outcome = h.send("p1", "skill description", 1_000);

    assert_eq!(
        outcome,
        PushOutcome::Degraded {
            reason: "auth",
            detail: "HTTP 403: credential rejected".into()
        }
    );
    assert_eq!(h.scorer.total_posts(), 3);
    assert_eq!(
        h.store.breakers.borrow()[ep.canonical_identity()].trip_origin,
        Some(TripOrigin::Auth)
    );
    assert_eq!(
        h.store.breakers.borrow()[ep.canonical_identity()].retry_until_ms,
        121_000
    );
    assert_eq!(
        h.store.finalized.borrow()[0]
            .permit
            .as_ref()
            .map(|permit| permit.id),
        Some(2)
    );
    assert_eq!(*h.cache.put_calls.borrow(), 0);
    Ok(())
}

#[test]
fn auth_before_rate_limit_trips_even_below_transport_failure_threshold() -> Result<(), String> {
    let mut h = PushHarness::with_records("auth-first", 1_000, make_many_records(31))?;
    let endpoint = h.endpoint()?;
    h.cfg.global.breaker.failure_threshold = 3;
    concurrent_choice(&h, auth_error(), rate_limit());

    let outcome = h.send("p1", "skill description", 1_000);

    assert!(matches!(
        outcome,
        PushOutcome::Degraded { reason: "auth", .. }
    ));
    let breaker = &h.store.breakers.borrow()[endpoint.canonical_identity()];
    assert_eq!(breaker.trip_origin, Some(TripOrigin::Auth));
    assert_eq!(breaker.retry_until_ms, 121_000);
    let finalizations = h.store.finalized.borrow();
    assert_eq!(finalizations.len(), 1);
    assert_eq!(
        finalizations[0]
            .paired_auth
            .as_ref()
            .map(|permit| permit.id),
        Some(2)
    );
    Ok(())
}

#[test]
fn rate_limit_detail_outranks_an_earlier_server_failure() -> Result<(), String> {
    let h = PushHarness::with_records("server-then-limit", 1_000, make_many_records(31))?;
    concurrent_choice(
        &h,
        ScorerWireOutcome::Http5xx {
            status: 503,
            detail: "busy".into(),
        },
        rate_limit(),
    );

    let outcome = h.send("p1", "skill description", 1_000);

    assert_eq!(
        outcome,
        PushOutcome::Degraded {
            reason: "transport",
            detail: "HTTP 429 rate limited".into()
        }
    );
    assert_eq!(h.scorer.total_posts(), 3);
    Ok(())
}

#[test]
fn rate_limit_detail_survives_a_later_timeout() -> Result<(), String> {
    let h = PushHarness::with_records("limit-then-timeout", 1_000, make_many_records(31))?;
    concurrent_choice(&h, rate_limit(), ScorerWireOutcome::Timeout);

    let outcome = h.send("p1", "skill description", 1_000);

    assert_eq!(
        outcome,
        PushOutcome::Degraded {
            reason: "transport",
            detail: "HTTP 429 rate limited".into()
        }
    );
    Ok(())
}

#[test]
fn equal_rank_drained_failure_keeps_the_first_detail() -> Result<(), String> {
    let h = PushHarness::with_records("tied-transport", 1_000, make_many_records(31))?;
    concurrent_choice(
        &h,
        ScorerWireOutcome::Timeout,
        ScorerWireOutcome::Transport("connection reset".into()),
    );

    let outcome = h.send("p1", "skill description", 1_000);

    assert_eq!(
        outcome,
        PushOutcome::Degraded {
            reason: "transport",
            detail: "scorer timeout".into()
        }
    );
    Ok(())
}
