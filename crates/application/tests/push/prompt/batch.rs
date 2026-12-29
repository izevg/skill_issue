use super::*;
use skill_issue_domain::breaker::CompletionOutcome;

#[test]
fn inflight_owner_skips_without_overwriting_active_turn() -> Result<(), String> {
    let h = PushHarness::new("s-inf", 1_000)?;
    h.store
        .claim_owner_queue
        .borrow_mut()
        .push_back(skill_issue_application::ports::PromptOwnerOutcome::InFlight);

    let out = h.send("p2", "optimize query", 1_000);

    assert_eq!(out, PushOutcome::Skipped(SkipReason::InFlight));
    assert_eq!(
        h.store.registry.borrow().sessions[&h.sref.key].last_applied_turn_seq,
        0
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

    let follow_up = h.send("p2", "ok", 5_000);

    assert_eq!(
        (
            matches!(first, PushOutcome::Recommended(_)),
            matches!(follow_up, PushOutcome::Recommended(_)),
            h.scorer.total_posts(),
        ),
        (true, true, 2)
    );
    Ok(())
}

#[test]
fn audit_does_not_start_choice_phase_that_cannot_fit_cap() -> Result<(), String> {
    use skill_issue_application::ports::PermitAdmission;
    use skill_issue_domain::governor::{CommittedPermit, OperationScope};

    let mut h = PushHarness::with_records("phase-cap", 1_000, make_many_records(31))?;
    h.cfg.global.invocation.max_posts_per_turn =
        skill_issue_domain::governor::PostLimit::AtMost(crate::fixtures::nonzero(2));
    h.store.admit_queue.borrow_mut().extend([
        Ok(PermitAdmission::Admitted(CommittedPermit {
            id: 1,
            scope: OperationScope::PromptTurn {
                session_id: h.sref.key.canonical_session_id(),
                turn_seq: 1,
            },
            charged_ms: 1_000,
            consumed: true,
        })),
        Ok(PermitAdmission::Denied(SkipReason::Budget)),
    ]);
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

#[test]
fn choice_push_uses_each_groups_own_sentinel_margin() -> Result<(), String> {
    let h = PushHarness::with_records("choice-two-groups", 1_000, make_many_records(16))?;
    h.scorer.set_noul(
        (0..16).collect(),
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    h.scorer.set_choice(
        0,
        (0..15).collect(),
        MockScorer::choice_single(0, 9_000, 8_500),
    );
    h.scorer.set_choice(
        1,
        vec![15],
        ScorerWireOutcome::Scores(skill_issue_application::ports::ScorerChunkResult {
            observations: vec![CachedObservation {
                handle: 15,
                score_bps: 7_800,
                group_id: 1,
                none_bps: Some(500),
            }],
        }),
    );

    let outcome = h.send("p-choice", "skill description", 1_000);

    assert!(matches!(
        outcome,
        PushOutcome::Recommended(ref rec)
            if rec.mode == "choice"
                && rec.required_ids == ["skill-015"]
                && rec.optional_ids.is_empty()
    ));
    Ok(())
}

#[test]
fn rate_limited_half_open_probe_finalizes_only_the_embargo() -> Result<(), String> {
    let h = PushHarness::new("rate-limited-probe", 62_000)?;
    let endpoint = h.endpoint()?;
    let breaker = BreakerState {
        mode: BreakerMode::Open,
        epoch: 1,
        consecutive_failures: 1,
        opened_at_ms: Some(1_000),
        open_until_ms: 61_000,
        retry_until_ms: 0,
        trip_origin: Some(TripOrigin::Transport),
    };
    h.store
        .breakers
        .borrow_mut()
        .insert(endpoint.canonical_identity().into(), breaker.clone());
    h.store.claim_probe_queue.borrow_mut().push_back(Some(
        skill_issue_application::ports::ClaimedProbe {
            epoch: 2,
            breaker: BreakerState {
                mode: BreakerMode::HalfOpen(skill_issue_domain::breaker::ProbeLease {
                    owner: "probe-owner".into(),
                    epoch: 2,
                    lease_until_ms: 72_000,
                }),
                epoch: 2,
                ..breaker
            },
            owner: "probe-owner".into(),
        },
    ));
    h.scorer.set_noul(
        vec![0],
        ScorerWireOutcome::Http429 {
            retry_after_raw: Some("120".into()),
        },
    );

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
