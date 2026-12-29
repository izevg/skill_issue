use super::{
    full_report, native_slot, pending_witness, promo_input, require_applied, setup_registry,
    unsolicited_witness,
};
use skill_issue_domain::DomainError;
use skill_issue_domain::governor::{NativeOrigin, verify_native_promotion};
use skill_issue_domain::session::{
    DeliveryChannel, NativeOriginKey, PRUNE_HORIZON_MS, SessionRef, SessionRegistry, SkillKey,
    TerminalClass, TransitionOutcome,
};

fn with_pending(
    channel: DeliveryChannel,
) -> Result<(SessionRegistry, SessionRef, SkillKey), DomainError> {
    let (mut registry, target, key) = setup_registry()?;
    let slot = super::PendingSlot {
        channel,
        ..native_slot(9, 5_000)
    };
    let requested = registry.request_load(&target, &key, slot, 1_500);
    require_applied(requested, "fixture pending request")?;
    Ok((registry, target, key))
}

#[test]
fn pending_slot_rejects_unsolicited_witness() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = with_pending(DeliveryChannel::Native)?;
    let witness = unsolicited_witness(&target, &key)?;
    let report = full_report(&target, &key, 9, Some(&witness), 2_000);

    // Act
    let result = registry.apply_load_terminal(report, 2_100);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn pending_slot_rejects_witness_from_another_tool() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = with_pending(DeliveryChannel::Native)?;
    let mut facts = promo_input(&target, &key, NativeOrigin::PendingLoad, true, true, 2_000);
    facts.tool_id = "another-tool";
    let witness =
        verify_native_promotion(&facts).ok_or(DomainError::EmptyField("verified tool receipt"))?;
    let report = full_report(&target, &key, 9, Some(&witness), 2_000);

    // Act
    let result = registry.apply_load_terminal(report, 2_100);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

fn mcp_report<'a>(target: &'a SessionRef, key: &'a SkillKey) -> super::TerminalReport<'a> {
    super::TerminalReport {
        channel: DeliveryChannel::Mcp,
        ..full_report(target, key, 9, None, 2_000)
    }
}

#[test]
fn terminal_load_rechecks_catalog_availability() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = with_pending(DeliveryChannel::Mcp)?;
    registry
        .catalog
        .entries
        .get_mut(&key.slot_id())
        .ok_or(DomainError::EmptyField("catalog entry"))?
        .available = false;
    let report = mcp_report(&target, &key);

    // Act
    let result = registry.apply_load_terminal(report, 2_100);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn native_receipt_at_the_pruned_watermark_is_rejected() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_registry()?;
    let witness = unsolicited_witness(&target, &key)?;
    registry.prune_before(PRUNE_HORIZON_MS + 2_000);

    // Act
    let result = registry.apply_native_read(&target, &key, &witness, 2_000, 2_100);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

fn retained_origin_key(target: &SessionRef) -> NativeOriginKey {
    NativeOriginKey {
        session: target.key.clone(),
        generation: target.generation,
        tool_id: "tool-1".into(),
    }
}

macro_rules! retained_origin_case {
    ($test:ident, $field:ident, $value:expr) => {
        #[test]
        fn $test() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, key) = with_pending(DeliveryChannel::Native)?;
            let retained = registry
                .pending_native_origins
                .get_mut(&retained_origin_key(&target))
                .ok_or(DomainError::EmptyField("retained native origin"))?;
            retained.$field = $value;
            let witness = pending_witness(&target, &key, 2_000)?;
            let report = full_report(&target, &key, 9, Some(&witness), 2_000);

            // Act
            let result = registry.apply_load_terminal(report, 2_100);

            // Assert
            assert_eq!(result, TransitionOutcome::NoOp);
            Ok(())
        }
    };
}

retained_origin_case!(
    pending_origin_cannot_complete_a_different_invocation,
    invocation_id,
    10
);
retained_origin_case!(
    closed_retained_origin_cannot_complete_pending_load,
    terminal,
    Some(TerminalClass::TimedOut)
);

#[test]
fn native_receipt_cannot_be_newer_than_the_terminal_event() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_registry()?;
    let witness = unsolicited_witness(&target, &key)?;

    // Act
    let result = registry.apply_native_read(&target, &key, &witness, 2_000, 1_999);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn mcp_terminal_at_the_watermark_is_rejected() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = with_pending(DeliveryChannel::Mcp)?;
    registry.prune_before(PRUNE_HORIZON_MS + 2_000);
    let report = mcp_report(&target, &key);

    // Act
    let result = registry.apply_load_terminal(report, 2_000);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn mcp_terminal_does_not_require_a_native_witness() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = with_pending(DeliveryChannel::Mcp)?;
    let report = mcp_report(&target, &key);

    // Act
    let result = registry.apply_load_terminal(report, 2_100);

    // Assert
    assert_eq!(result, TransitionOutcome::Applied);
    Ok(())
}

#[test]
fn native_receipt_rechecks_current_catalog_content() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_registry()?;
    let witness = unsolicited_witness(&target, &key)?;
    registry
        .catalog
        .entries
        .get_mut(&key.slot_id())
        .ok_or(DomainError::EmptyField("catalog entry"))?
        .digest = "changed".into();

    // Act
    let result = registry.apply_native_read(&target, &key, &witness, 2_000, 2_100);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}
