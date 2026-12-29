use super::started_registry;
use skill_issue_domain::DomainError;
use skill_issue_domain::session::{EventReceipt, PRUNE_HORIZON_MS, TransitionOutcome};

fn receipt(generation: u64, source: &str) -> EventReceipt {
    EventReceipt::Retire {
        generation,
        source_id: source.into(),
    }
}

macro_rules! rejected_retirement {
    ($test:ident, $event:expr) => {
        #[test]
        fn $test() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target) = started_registry("s1")?;
            let event = $event;
            let before = registry.clone();

            // Act
            let result = registry.retire_session(&target, event, 2_000);

            // Assert
            assert_eq!((result, registry), (TransitionOutcome::NoOp, before));
            Ok(())
        }
    };
}

rejected_retirement!(
    retire_rejects_other_receipt_variant,
    EventReceipt::Invalidate {
        generation: 1,
        source_id: "test".into()
    }
);
rejected_retirement!(
    retire_rejects_receipt_for_wrong_generation,
    receipt(2, "retire")
);
rejected_retirement!(retire_rejects_empty_source_id, receipt(1, ""));

#[test]
fn retirement_rejects_event_at_replay_watermark() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("s1")?;
    registry.prune_before(PRUNE_HORIZON_MS + 2_000);

    // Act
    let result = registry.retire_session(&target, receipt(1, "retire"), 2_000);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn retirement_removes_only_retired_session_records() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("s1")?;
    let (other_registry, other) = started_registry("s2")?;
    registry.sessions.extend(other_registry.sessions);
    registry.receipts.extend(other_registry.receipts.clone());
    registry
        .reserve_turn(&target, "first", "digest", 1_500)
        .ok_or(DomainError::EmptyField("retiring session reservation"))?;
    registry
        .reserve_turn(&other, "first", "digest", 1_500)
        .ok_or(DomainError::EmptyField("remaining session reservation"))?;
    let other_reservation = (other.key.clone(), 1, "first".into());

    // Act
    let result = registry.retire_session(&target, receipt(1, "retire"), 2_000);
    let reservation_keys = registry.reservations.into_keys().collect::<Vec<_>>();

    // Assert
    assert_eq!(result, TransitionOutcome::Applied);
    assert_eq!(registry.receipts, other_registry.receipts);
    assert_eq!(reservation_keys, [other_reservation]);
    Ok(())
}
