use super::{candidate_input, eligible, reserve_first, score_first_turn, scored, setup_scoring};
use skill_issue_domain::DomainError;
use skill_issue_domain::activation::Tier;
use skill_issue_domain::session::{
    BindingRecord, BindingStatus, ScoredTurnOutcome, SessionRef, SessionRegistry, SkillKey,
};

pub(super) fn reserve_second(
    registry: &mut SessionRegistry,
    target: &SessionRef,
) -> Result<u64, DomainError> {
    registry
        .reserve_turn(target, "p2", "d2", 1_700, 1_700)
        .ok_or(DomainError::EmptyField("second turn reservation"))
}

pub(super) fn restore_binding(
    registry: &mut SessionRegistry,
    target: &SessionRef,
    binding: BindingRecord,
) -> Result<(), DomainError> {
    let session = registry
        .sessions
        .get_mut(&target.key)
        .ok_or(DomainError::EmptyField("fixture session"))?;
    session.bindings.insert(binding.key.slot_id(), binding);
    Ok(())
}

pub(super) fn current_binding<'a>(
    registry: &'a SessionRegistry,
    target: &SessionRef,
    key: &SkillKey,
) -> &'a BindingRecord {
    &registry.sessions[&target.key].bindings[&key.slot_id()]
}

macro_rules! arm_case {
    ($name:ident, $bps:literal, $armed:literal) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, key) = setup_scoring()?;
            score_first_turn(&mut registry, &target, &key, 1_600)?;
            let seq = reserve_second(&mut registry, &target)?;
            let mut observation = eligible();
            observation.ema_bps = $bps;
            observation.tier = Tier::Optional;
            let inputs = [candidate_input(&key, observation)];

            // Act
            let result = registry.apply_turn_scored(&target, "p2", seq, scored(&inputs, 1_800));
            let armed = current_binding(&registry, &target, &key).reentry_armed;

            // Assert
            assert!(matches!(result, ScoredTurnOutcome::Applied(_)));
            assert_eq!(armed, $armed);
            Ok(())
        }
    };
}

arm_case!(recommendation_arms_reentry_below_required_exit, 4_999, true);
arm_case!(recommendation_does_not_arm_at_required_exit, 5_000, false);

macro_rules! eligibility_loss_case {
    ($name:ident, $eligible:literal, $tier:ident) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, key) = setup_scoring()?;
            let mut previous = BindingRecord::fresh(key.clone(), 1);
            previous.status = BindingStatus::Eligible;
            restore_binding(&mut registry, &target, previous)?;
            let seq = reserve_first(&mut registry, &target)?;
            let mut observation = eligible();
            observation.eligible = $eligible;
            observation.tier = Tier::$tier;
            let mut input = candidate_input(&key, observation);
            input.candidate.eligible_base = true;
            let inputs = [input];

            // Act
            let outcome = registry.apply_turn_scored(&target, "p1", seq, scored(&inputs, 1_600));
            let status = &current_binding(&registry, &target, &key).status;

            // Assert
            assert!(matches!(outcome, ScoredTurnOutcome::Applied(decision)
                if decision.required.is_empty() && decision.optional.is_empty()));
            assert_eq!(status, &BindingStatus::Fresh);
            Ok(())
        }
    };
}

eligibility_loss_case!(
    previously_eligible_skill_returns_to_fresh_below_tiers,
    true,
    None
);
eligibility_loss_case!(
    previously_eligible_skill_returns_to_fresh_after_hard_gate_failure,
    false,
    Required
);

#[test]
fn score_for_active_fingerprint_does_not_inherit_stale_delivery() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    let mut stale = BindingRecord::fresh(SkillKey::new("global", "rust", "v0"), 1);
    stale.status = BindingStatus::Delivered;
    restore_binding(&mut registry, &target, stale)?;
    let seq = reserve_first(&mut registry, &target)?;
    let inputs = [candidate_input(&key, eligible())];

    // Act
    let outcome = registry.apply_turn_scored(&target, "p1", seq, scored(&inputs, 1_600));
    let binding = current_binding(&registry, &target, &key);

    // Assert
    assert!(
        matches!(outcome, ScoredTurnOutcome::Applied(decision) if decision.required == [key.clone()])
    );
    assert_eq!(&binding.key, &key);
    Ok(())
}

macro_rules! stale_observation {
    ($name:ident, $fingerprint:literal, $floor:literal) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, key) = setup_scoring()?;
            let seq = reserve_first(&mut registry, &target)?;
            let mut restored = BindingRecord::fresh(SkillKey::new("global", "rust", $fingerprint), 1);
            restored.applied_seq_floor = $floor;
            restored.status = BindingStatus::Eligible;
            restore_binding(&mut registry, &target, restored)?;
            let inputs = [candidate_input(&key, eligible())];

            // Act
            let outcome = registry.apply_turn_scored(&target, "p1", seq, scored(&inputs, 1_600));

            // Assert
            assert!(matches!(outcome, ScoredTurnOutcome::Applied(decision)
                if decision.required.is_empty() && decision.optional.is_empty()));
            Ok(())
        }
    };
}

stale_observation!(stale_fingerprint_cannot_supply_live_eligibility, "v0", 1);
stale_observation!(
    observation_cannot_emit_using_a_newer_binding_sequence,
    "v1",
    2
);
