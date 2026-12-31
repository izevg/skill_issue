use super::*;
use skill_issue_domain::breaker::CompletionOutcome;

#[test]
fn inflight_owner_skips_without_overwriting_active_turn() -> Result<(), String> {
    let h = PushHarness::new(1_000)?;
    h.store.allow_turn(&h.sref, "p2", 2, 1_000);
    h.store.owners.set(
        (h.sref.clone(), "p2".into()),
        skill_issue_application::ports::PromptOwnerOutcome::InFlight,
    );

    let out = h.send("p2", "optimize query", 1_000);

    assert_eq!(out, PushOutcome::Skipped(SkipReason::InFlight));
    assert!(h.store.scored_commits.borrow().is_empty());
    assert_eq!(h.store.claim_owner_calls.borrow()[0].turn_seq, 2);
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn partial_batch_preserves_focus_and_does_not_set_anchor() -> Result<(), String> {
    let h = PushHarness::with_records(1_000, make_many_records(31))?;
    let mut current = snapshot(&h.sref);
    current.focus = turns::focus(&h, 0b1000, 900);
    h.store.reserve("p1", 1, current);
    h.store.permit(FIRST, prompt(&h.sref, 1), 3, 2, 1_000);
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
    let commit = &h.store.scored_commits.borrow()[0];
    assert_eq!(commit.new_anchor, None);
    assert!(!commit.consume_focus);
    assert_eq!(commit.focus.as_ref().map(|f| f.strong()), Some(0b1000));
    Ok(())
}

#[test]
fn audit_does_not_start_choice_phase_that_cannot_fit_cap() -> Result<(), String> {
    use skill_issue_application::ports::PermitAdmission;
    let h = PushHarness::with_records(1_000, make_many_records(31))?;
    h.store.admissions.set(
        (FIRST.into(), prompt(&h.sref, 1), 3),
        Ok(PermitAdmission::Denied(SkipReason::Budget)),
    );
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
    let h = PushHarness::with_records(1_000, make_many_records(16))?;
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

    h.store.allow_turn(&h.sref, "p-choice", 1, 1_000);
    h.store.permit(FIRST, prompt(&h.sref, 1), 2, 2, 1_000);
    h.store.turn_result(
        &h.sref,
        "p-choice",
        1,
        vec![make_skill_record("skill-015", "Skill 15 description").key],
        "skill-015",
    );
    let outcome = h.send("p-choice", "skill description", 1_000);

    let rows = &h.store.scored_commits.borrow()[0].candidates;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].key.skill_id, "skill-000");
    assert_eq!(rows[0].observation.score_bps, 500);
    assert_eq!(rows[1].key.skill_id, "skill-015");
    assert_eq!(rows[1].observation.score_bps, 7300);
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
    let h = PushHarness::new(62_000)?;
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
        .set(endpoint.canonical_identity().into(), breaker.clone());
    h.store.completions.set(
        (FIRST.into(), 2),
        skill_issue_application::ports::FenceResult::Accepted(BreakerState::closed()),
    );
    h.store.probe_replies.set(
        (FIRST.into(), 62_000),
        Some(skill_issue_application::ports::ClaimedProbe {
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
        }),
    );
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
