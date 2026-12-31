use super::observations::{current_binding, reserve_second, restore_binding};
use super::{candidate_input, eligible, reserve_first, score_first_turn, scored, setup_scoring};
use skill_issue_domain::DomainError;
use skill_issue_domain::activation::{PolicyParams, Tier};
use skill_issue_domain::session::{
    BindingReason, BindingRecord, BindingStatus, CatalogEntry, ScoredTurn, ScoredTurnOutcome,
    SkillKey,
};

#[test]
fn optional_recommendation_records_the_optional_match_reason() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut registry, &target)?;
    let mut observation = eligible();
    observation.ema_bps = 4_000;
    observation.tier = Tier::Optional;
    let inputs = [candidate_input(&key, observation)];

    // Act
    let outcome = registry.apply_turn_scored(&target, "p1", seq, scored(&inputs, 1_600));
    let reason = current_binding(&registry, &target, &key).last_reason;

    // Assert
    assert!(matches!(outcome, ScoredTurnOutcome::Applied(decision) if decision.optional == [key]));
    assert_eq!(reason, Some(BindingReason::OptionalMatch));
    Ok(())
}

#[test]
fn unshippable_frame_records_abstention_for_eligible_skill() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut registry, &target)?;
    let inputs = [candidate_input(&key, eligible())];
    let turn = ScoredTurn {
        policy: PolicyParams {
            max_recommendation_tokens: 0,
            ..PolicyParams::default()
        },
        ..scored(&inputs, 1_600)
    };

    // Act
    registry.apply_turn_scored(&target, "p1", seq, turn);
    let reason = current_binding(&registry, &target, &key).last_reason;

    // Assert
    assert_eq!(reason, Some(BindingReason::Abstain));
    Ok(())
}

#[test]
fn ranked_out_candidate_records_conflict_from_emitted_side() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    let rival = SkillKey::new("global", "rival", "v1");
    registry.catalog.entries.insert(
        rival.slot_id(),
        CatalogEntry::global(rival.clone(), "sha256:rival", 100, true),
    );
    let seq = reserve_first(&mut registry, &target)?;
    let mut winner = candidate_input(&key, eligible());
    winner.candidate.ema_bps = 9_000;
    winner.candidate.conflicts_with = vec![rival.slot_id()];
    let inputs = [winner, candidate_input(&rival, eligible())];
    let turn = ScoredTurn {
        policy: PolicyParams {
            max_optional: 0,
            ..PolicyParams::default()
        },
        ..scored(&inputs, 1_600)
    };

    // Act
    registry.apply_turn_scored(&target, "p1", seq, turn);
    let reason = current_binding(&registry, &target, &rival).last_reason;

    // Assert
    assert_eq!(reason, Some(BindingReason::ConflictSuppressed));
    Ok(())
}

#[test]
fn live_recommendation_records_cooldown_suppression() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    score_first_turn(&mut registry, &target, &key, 1_600)?;
    let seq = reserve_second(&mut registry, &target)?;
    let inputs = [candidate_input(&key, eligible())];

    // Act
    registry.apply_turn_scored(&target, "p2", seq, scored(&inputs, 1_800));
    let reason = current_binding(&registry, &target, &key).last_reason;

    // Assert
    assert_eq!(reason, Some(BindingReason::CooldownSuppressed));
    Ok(())
}

macro_rules! abstention_case {
    ($name:ident, $eligible:literal, $tier:ident) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, key) = setup_scoring()?;
            score_first_turn(&mut registry, &target, &key, 1_600)?;
            let seq = reserve_second(&mut registry, &target)?;
            let mut observation = eligible();
            observation.eligible = $eligible;
            observation.tier = Tier::$tier;
            let inputs = [candidate_input(&key, observation)];

            // Act
            registry.apply_turn_scored(&target, "p2", seq, scored(&inputs, 1_800));
            let reason = current_binding(&registry, &target, &key).last_reason;

            // Assert
            assert_eq!(reason, Some(BindingReason::Abstain));
            Ok(())
        }
    };
}

abstention_case!(
    ineligible_observation_abstains_instead_of_recording_cooldown,
    false,
    Required
);
abstention_case!(
    tierless_observation_abstains_instead_of_recording_cooldown,
    true,
    None
);

#[test]
fn ineligible_observation_is_not_counted_as_a_suppressed_match() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    score_first_turn(&mut registry, &target, &key, 1_600)?;
    let seq = reserve_second(&mut registry, &target)?;
    let mut observation = eligible();
    observation.eligible = false;
    let inputs = [candidate_input(&key, observation)];

    // Act
    let (_, suppressed) =
        registry.apply_turn_scored_with_suppressions(&target, "p2", seq, scored(&inputs, 1_800));

    // Assert
    assert_eq!(suppressed, 0);
    Ok(())
}

#[test]
fn scorer_preserves_the_delivered_binding_reason() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    let mut binding = BindingRecord::fresh(key.clone(), 1);
    binding.status = BindingStatus::Delivered;
    binding.last_reason = Some(BindingReason::Delivered);
    restore_binding(&mut registry, &target, binding)?;
    let seq = reserve_first(&mut registry, &target)?;
    let inputs = [candidate_input(&key, eligible())];

    // Act
    registry.apply_turn_scored(&target, "p1", seq, scored(&inputs, 1_600));
    let reason = current_binding(&registry, &target, &key).last_reason;

    // Assert
    assert_eq!(reason, Some(BindingReason::Delivered));
    Ok(())
}
