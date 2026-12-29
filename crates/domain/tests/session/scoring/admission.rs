use super::{compact, require_applied, reserve_first, scored, setup_scoring};
use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    ActiveCatalog, EventReceipt, ScoredTurn, SessionRef, TransitionOutcome, TurnReservation,
};

macro_rules! replay_case {
    ($test:ident, $prompt:literal, $digest:literal, $stamp:literal, $expected:expr) => {
        #[test]
        fn $test() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, _) = setup_scoring()?;
            let seq = reserve_first(&mut registry, &target)?;
            let expected = ($expected)(seq);

            // Act
            let result = registry.reserve_turn(&target, $prompt, $digest, $stamp);

            // Assert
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
            // Arrange
            let (mut registry, target, key) = setup_scoring()?;
            let seq = reserve_first(&mut registry, &target)?;
            advance_catalog(&mut registry)?;
            let observations = [(key, super::eligible())];
            let turn = ScoredTurn {
                catalog_revision: $revision,
                ..scored(&observations, &[])
            };

            // Act
            let result = registry.apply_turn_scored(&target, "p1", seq, turn, 1_800);

            // Assert
            assert_eq!(result, TransitionOutcome::NoOp);
            Ok(())
        }
    };
}

catalog_revision_case!(scoring_rejects_stale_revision_matching_reservation, 1);
catalog_revision_case!(
    scoring_rejects_current_revision_different_from_reservation,
    2
);

macro_rules! threshold_case {
    ($test:ident, $threshold:literal, $expected:expr) => {
        #[test]
        fn $test() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, key) = setup_scoring()?;
            let seq = reserve_first(&mut registry, &target)?;
            let observations = [(key, super::eligible())];
            let turn = ScoredTurn {
                required_exit_bps: $threshold,
                ..scored(&observations, &[])
            };

            // Act
            let result = registry.apply_turn_scored(&target, "p1", seq, turn, 1_800);

            // Assert
            assert_eq!(result, $expected);
            Ok(())
        }
    };
}

threshold_case!(
    scoring_rejects_threshold_above_basis_point_range,
    10_001,
    TransitionOutcome::NoOp
);
threshold_case!(
    scoring_accepts_maximum_basis_point_threshold,
    10_000,
    TransitionOutcome::Applied
);

#[test]
fn compaction_prunes_only_retired_generation_reservations() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, _) = setup_scoring()?;
    let other = SessionRef::try_root(target.key.harness.clone(), target.scope.clone(), "other")?;
    let started = registry.start_session(
        other.clone(),
        EventReceipt::Start {
            source_id: "other-start".into(),
        },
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

    // Act
    compact(&mut registry, &target)?;

    // Assert
    assert_eq!(
        registry.reservations,
        [((other.key, 1, "p1".into()), expected)].into()
    );
    Ok(())
}

#[test]
fn compaction_rejects_wrong_expected_generation_even_with_matching_receipt()
-> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, _) = setup_scoring()?;
    let receipt = EventReceipt::Invalidate {
        generation: 2,
        source_id: "compact".into(),
    };

    // Act
    let result = registry.compact_generation(&target, 2, receipt, 1_800);

    // Assert
    assert_eq!(result, Ok(TransitionOutcome::NoOp));
    Ok(())
}

#[test]
fn current_scoring_rejects_an_observation_above_the_maximum_score() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut registry, &target)?;
    let observations = [(
        key,
        super::ScoreObservation {
            score_bps: 10_001,
            ..super::eligible()
        },
    )];
    let turn = scored(&observations, &[]);

    // Act
    let result = registry.apply_turn_scored(&target, "p1", seq, turn, 1_800);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn compaction_resets_latest_reserved_prompt_timestamp() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, _) = setup_scoring()?;
    reserve_first(&mut registry, &target)?;

    // Act
    let current = compact(&mut registry, &target)?;
    let latest_prompt = registry.sessions[&current.key].latest_prompt_ts_ms;

    // Assert
    assert_eq!(latest_prompt, -1);
    Ok(())
}

#[test]
fn compaction_deactivates_an_eligible_binding() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut registry, &target)?;
    let observations = [(key.clone(), super::eligible())];
    let scored = registry.apply_turn_scored(&target, "p1", seq, scored(&observations, &[]), 1_700);
    require_applied(scored, "fixture eligible binding")?;

    // Act
    let current = compact(&mut registry, &target)?;
    let status = &registry.sessions[&current.key].bindings[&key.slot_id()].status;

    // Assert
    assert_eq!(*status, super::BindingStatus::Deactivated);
    Ok(())
}
