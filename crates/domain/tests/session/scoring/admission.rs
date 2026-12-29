use super::{candidate_input, compact, require_applied, reserve_first, scored, setup_scoring};
use skill_issue_domain::DomainError;
use skill_issue_domain::activation::PolicyParams;
use skill_issue_domain::session::{
    ActiveCatalog, EventReceipt, ScoredTurn, ScoredTurnOutcome, SessionRef, TransitionOutcome,
    TurnReservation,
};

macro_rules! replay_case {
    ($test:ident, $prompt:literal, $digest:literal, $stamp:literal, $expected:expr) => {
        #[test]
        fn $test() -> Result<(), DomainError> {
            let (mut registry, target, _) = setup_scoring()?;
            let seq = reserve_first(&mut registry, &target)?;
            let expected = ($expected)(seq);

            let result = registry.reserve_turn(&target, $prompt, $digest, $stamp, $stamp);

            assert_eq!(result, expected);
            Ok(())
        }
    };
}

replay_case!(
    identical_live_replay_returns_original_sequence,
    "p1",
    "d1",
    1_500,
    Some
);
replay_case!(
    replay_with_different_digest_is_rejected,
    "p1",
    "changed",
    1_500,
    |_| None
);
replay_case!(
    replay_with_different_timestamp_is_rejected,
    "p1",
    "d1",
    1_501,
    |_| None
);
replay_case!(
    new_prompt_earlier_than_latest_is_rejected,
    "p2",
    "d2",
    1_499,
    |_| None
);
replay_case!(
    new_prompt_equal_to_latest_reserves_next_sequence,
    "p2",
    "d2",
    1_500,
    |seq| Some(seq + 1)
);
replay_case!(empty_prompt_id_is_rejected, "", "d2", 1_501, |_| None);
replay_case!(empty_request_digest_is_rejected, "p2", "", 1_501, |_| None);

fn advance_catalog(registry: &mut super::SessionRegistry) -> Result<(), DomainError> {
    let preimage = registry.catalog.clone();
    let next = ActiveCatalog {
        revision: 2,
        ..preimage.clone()
    };
    let result = registry.apply_catalog_updated(1, &preimage, next);
    require_applied(result, "fixture catalog update")
}

macro_rules! catalog_revision_case {
    ($test:ident, $revision:literal) => {
        #[test]
        fn $test() -> Result<(), DomainError> {
            let (mut registry, target, key) = setup_scoring()?;
            let seq = reserve_first(&mut registry, &target)?;
            advance_catalog(&mut registry)?;
            let inputs = [candidate_input(&key, super::eligible())];
            let turn = ScoredTurn {
                catalog_revision: $revision,
                ..scored(&inputs, 1_800)
            };

            let result = registry.apply_turn_scored(&target, "p1", seq, turn);

            assert_eq!(result, ScoredTurnOutcome::NoOp);
            Ok(())
        }
    };
}

catalog_revision_case!(scoring_rejects_stale_revision_matching_reservation, 1);
catalog_revision_case!(
    scoring_rejects_current_revision_different_from_reservation,
    2
);

#[test]
fn scoring_rejects_invalid_policy_thresholds() -> Result<(), DomainError> {
    let (mut registry, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut registry, &target)?;
    let inputs = [candidate_input(&key, super::eligible())];
    let turn = ScoredTurn {
        policy: PolicyParams {
            req_enter_bps: 10_001,
            ..PolicyParams::default()
        },
        ..scored(&inputs, 1_800)
    };

    let result = registry.apply_turn_scored(&target, "p1", seq, turn);

    assert_eq!(result, ScoredTurnOutcome::NoOp);
    Ok(())
}

#[test]
fn compaction_prunes_only_retired_generation_reservations() -> Result<(), DomainError> {
    let (mut registry, target, _) = setup_scoring()?;
    let other = SessionRef::try_root(target.key.harness.clone(), target.scope.clone(), "other")?;
    let started = registry.start_session(
        other.clone(),
        EventReceipt::Start {
            source_id: "other-start".into(),
        },
        1_000,
        1_000,
    )?;
    require_applied(started, "fixture other live session")?;
    reserve_first(&mut registry, &target)?;
    let other_seq = reserve_first(&mut registry, &other)?;
    let expected = TurnReservation {
        catalog_revision: 1,
        event_ts_ms: 1_500,
        turn_seq: other_seq,
        request_digest: "d1".into(),
        finalized: false,
    };

    compact(&mut registry, &target)?;

    assert_eq!(
        registry.reservations,
        [((other.key, 1, "p1".into()), expected)].into()
    );
    Ok(())
}

#[test]
fn compaction_rejects_wrong_expected_generation_even_with_matching_receipt()
-> Result<(), DomainError> {
    let (mut registry, target, _) = setup_scoring()?;
    let receipt = EventReceipt::Invalidate {
        generation: 2,
        source_id: "compact".into(),
    };

    let result = registry.compact_generation(&target, 2, receipt, 1_800, 1_800);

    assert_eq!(result, Ok(TransitionOutcome::NoOp));
    Ok(())
}

#[test]
fn current_scoring_rejects_an_observation_above_the_maximum_score() -> Result<(), DomainError> {
    let (mut registry, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut registry, &target)?;
    let inputs = [candidate_input(
        &key,
        super::ScoreObservation {
            score_bps: 10_001,
            ..super::eligible()
        },
    )];
    let turn = scored(&inputs, 1_800);

    let result = registry.apply_turn_scored(&target, "p1", seq, turn);

    assert_eq!(result, ScoredTurnOutcome::NoOp);
    Ok(())
}

#[test]
fn compaction_resets_latest_reserved_prompt_timestamp() -> Result<(), DomainError> {
    let (mut registry, target, _) = setup_scoring()?;
    reserve_first(&mut registry, &target)?;

    let current = compact(&mut registry, &target)?;
    let latest_prompt = registry.sessions[&current.key].latest_prompt_ts_ms;

    assert_eq!(latest_prompt, -1);
    Ok(())
}

#[test]
fn compaction_deactivates_an_eligible_binding() -> Result<(), DomainError> {
    let (mut registry, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut registry, &target)?;
    let inputs = [candidate_input(
        &key,
        super::ScoreObservation {
            score_bps: 4_000,
            ema_bps: 4_000,
            tier: skill_issue_domain::activation::Tier::Optional,
            eligible: true,
        },
    )];
    let turn = ScoredTurn {
        policy: PolicyParams {
            max_optional: 0,
            ..PolicyParams::default()
        },
        ..scored(&inputs, 1_700)
    };
    let result = registry.apply_turn_scored(&target, "p1", seq, turn);
    assert!(matches!(result, ScoredTurnOutcome::Applied(_)));

    let current = compact(&mut registry, &target)?;
    let status = &registry.sessions[&current.key].bindings[&key.slot_id()].status;

    assert_eq!(*status, super::BindingStatus::Deactivated);
    Ok(())
}
