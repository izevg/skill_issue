use super::{full_report, native_slot, pending_witness, require_applied, setup_registry};
use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    BindingStatus, DeliveryChannel, EventReceipt, LoadStageOutcome, PendingSlot, SessionRef,
    SessionRegistry, SkillKey, TerminalReport, TransitionOutcome,
};

pub(super) fn gateway_slot() -> PendingSlot {
    PendingSlot {
        channel: DeliveryChannel::Mcp,
        ..native_slot(9, 5_000)
    }
}

pub(super) fn stage(
    slot: &PendingSlot,
) -> Result<(SessionRegistry, SessionRef, SkillKey), DomainError> {
    let (mut registry, target, key) = setup_registry()?;
    let result = registry.request_load(&target, &key, slot.clone(), 1_500, 1_500);
    require_applied(result, "fixture staged load")?;
    Ok((registry, target, key))
}

macro_rules! replay_case {
    ($name:ident, $initial:expr, $retry:expr, $event:literal, $now:literal, $expected:ident) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let initial = $initial;
            let (mut registry, target, key) = stage(&initial)?;
            let retry = ($retry)(initial);

            // Act
            let actual = registry.stage_load(&target, &key, retry, $event, $now);

            // Assert
            assert_eq!(actual, LoadStageOutcome::$expected);
            Ok(())
        }
    };
}

replay_case!(
    identical_gateway_replay_is_open_at_deadline,
    gateway_slot(),
    std::convert::identity,
    1_500,
    5_000,
    OpenRequest
);
replay_case!(
    gateway_replay_after_deadline_is_duplicate,
    gateway_slot(),
    std::convert::identity,
    1_500,
    5_001,
    DuplicateReceipt
);
replay_case!(
    gateway_replay_cannot_extend_deadline,
    gateway_slot(),
    |slot| PendingSlot {
        deadline_ms: 6_000,
        ..slot
    },
    1_500,
    4_000,
    DuplicateReceipt
);
replay_case!(
    gateway_replay_cannot_change_authenticated_stamp,
    gateway_slot(),
    std::convert::identity,
    1_501,
    1_501,
    DuplicateReceipt
);
replay_case!(
    bound_mcp_replay_lacks_gateway_origin,
    PendingSlot {
        tool_id: None,
        ..gateway_slot()
    },
    std::convert::identity,
    1_500,
    1_500,
    DuplicateReceipt
);
replay_case!(
    native_replay_cannot_open_a_gateway_slot,
    native_slot(9, 5_000),
    std::convert::identity,
    1_500,
    1_500,
    DuplicateReceipt
);
replay_case!(
    another_invocation_cannot_replace_pending_load,
    gateway_slot(),
    |slot| PendingSlot {
        invocation_id: 10,
        ..slot
    },
    1_500,
    1_500,
    PendingConflict
);

pub(super) fn gateway_report<'a>(
    target: &'a SessionRef,
    key: &'a SkillKey,
    stamp: i64,
) -> TerminalReport<'a> {
    TerminalReport {
        channel: DeliveryChannel::Mcp,
        mcp_tool_id: Some("tool-1"),
        ..full_report(target, key, 9, None, stamp)
    }
}

#[test]
fn gateway_completion_records_delivery_channel_and_time() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&gateway_slot())?;
    let report = gateway_report(&target, &key, 1_500);

    // Act
    let outcome = registry.apply_load_terminal(report, 1_500, 2_000);
    let binding = &registry.sessions[&target.key].bindings[&key.slot_id()];
    let delivery = (
        &binding.status,
        binding.delivered_via,
        binding.delivered_at_ms,
    );

    // Assert
    assert_eq!(
        (outcome, delivery),
        (
            TransitionOutcome::Applied,
            (
                &BindingStatus::Delivered,
                Some(DeliveryChannel::Mcp),
                Some(1_500)
            )
        ),
    );
    Ok(())
}

#[test]
fn new_request_for_delivered_skill_returns_already_delivered() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&gateway_slot())?;
    let delivered =
        registry.apply_load_terminal(gateway_report(&target, &key, 1_500), 1_500, 2_000);
    require_applied(delivered, "fixture completed gateway load")?;
    let retry = PendingSlot {
        invocation_id: 10,
        ..gateway_slot()
    };

    // Act
    let actual = registry.stage_load(&target, &key, retry, 2_000, 2_000);

    // Assert
    assert_eq!(actual, LoadStageOutcome::AlreadyDelivered);
    Ok(())
}

macro_rules! rejected_gateway {
    ($name:ident, $field:ident, $value:expr, $stamp:literal, $event:literal) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, key) = stage(&gateway_slot())?;
            let report = TerminalReport {
                $field: $value,
                ..gateway_report(&target, &key, $stamp)
            };

            // Act
            let actual = registry.apply_load_terminal(report, $event, 2_000);

            // Assert
            assert_eq!(actual, TransitionOutcome::NoOp);
            Ok(())
        }
    };
}

rejected_gateway!(
    gateway_completion_rejects_another_tool,
    mcp_tool_id,
    Some("tool-other"),
    1_500,
    1_500
);
rejected_gateway!(
    gateway_completion_requires_original_event_stamp,
    mcp_tool_id,
    Some("tool-1"),
    1_500,
    1_501
);
rejected_gateway!(
    gateway_completion_rejects_receipt_before_request,
    mcp_tool_id,
    Some("tool-1"),
    1_499,
    1_500
);

#[test]
fn bound_mcp_completion_cannot_predate_its_request() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&PendingSlot {
        tool_id: None,
        ..gateway_slot()
    })?;
    let report = TerminalReport {
        mcp_tool_id: None,
        ..gateway_report(&target, &key, 1_500)
    };

    // Act
    let actual = registry.apply_load_terminal(report, 1_499, 2_000);

    // Assert
    assert_eq!(actual, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn mcp_completion_requires_a_request_from_the_current_generation() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&gateway_slot())?;
    registry.receipts.remove(&(
        target.key.clone(),
        EventReceipt::RequestLoad {
            invocation_id: 9,
            generation: 1,
        },
    ));
    registry.receipts.insert(
        (
            target.key.clone(),
            EventReceipt::RequestLoad {
                invocation_id: 9,
                generation: 0,
            },
        ),
        1_500,
    );
    let report = gateway_report(&target, &key, 1_500);

    // Act
    let actual = registry.apply_load_terminal(report, 1_500, 2_000);

    // Assert
    assert_eq!(actual, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn mcp_completion_requires_request_after_replay_watermark() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&PendingSlot {
        tool_id: None,
        ..gateway_slot()
    })?;
    let state = registry
        .sessions
        .get_mut(&target.key)
        .ok_or(DomainError::EmptyField("fixture state"))?;
    state.watermark_ms = 1_500;
    let report = TerminalReport {
        mcp_tool_id: None,
        ..gateway_report(&target, &key, 1_600)
    };

    // Act
    let actual = registry.apply_load_terminal(report, 1_600, 2_000);

    // Assert
    assert_eq!(actual, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn native_terminal_cannot_precede_its_verified_receipt() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&native_slot(9, 5_000))?;
    let witness = pending_witness(&target, &key, 2_000)?;
    let report = full_report(&target, &key, 9, Some(&witness), 2_000);

    // Act
    let actual = registry.apply_load_terminal(report, 1_999, 2_100);

    // Assert
    assert_eq!(actual, TransitionOutcome::NoOp);
    Ok(())
}
