use super::ledger::{gateway_report, gateway_slot, stage};
use super::{native_slot, require_applied, setup_registry};
use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    BindingStatus, DeliveryChannel, EventReceipt, LoadStageOutcome, PendingSlot, SessionRef,
    SessionRegistry, SkillKey, TerminalPayload, TerminalReport, TransitionOutcome,
};

fn cli_slot() -> PendingSlot {
    PendingSlot {
        channel: DeliveryChannel::Cli,
        tool_id: None,
        ..native_slot(9, 5_000)
    }
}

fn cli_failure<'a>(target: &'a SessionRef, key: &'a SkillKey, reason: &str) -> TerminalReport<'a> {
    TerminalReport {
        target,
        key,
        invocation_id: 9,
        channel: DeliveryChannel::Cli,
        payload: TerminalPayload::Failed {
            reason: reason.into(),
        },
        native_witness: None,
        mcp_tool_id: None,
    }
}

#[test]
fn cli_completion_from_another_invocation_is_rejected() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&cli_slot())?;
    let report = TerminalReport {
        invocation_id: 10,
        ..cli_failure(&target, &key, "read failed")
    };

    // Act
    let actual = registry.apply_load_terminal(report, 2_000, 2_000);

    // Assert
    assert_eq!(actual, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn native_completion_cannot_close_a_cli_request() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&cli_slot())?;
    let report = TerminalReport {
        channel: DeliveryChannel::Native,
        ..cli_failure(&target, &key, "read failed")
    };

    // Act
    let actual = registry.apply_load_terminal(report, 2_000, 2_000);

    // Assert
    assert_eq!(actual, TransitionOutcome::NoOp);
    Ok(())
}

fn restored_pending<'a>(
    registry: &'a mut SessionRegistry,
    target: &SessionRef,
    key: &SkillKey,
) -> Result<&'a mut PendingSlot, DomainError> {
    let status = registry
        .sessions
        .get_mut(&target.key)
        .and_then(|session| session.bindings.get_mut(&key.slot_id()))
        .map(|entry| &mut entry.status);
    match status {
        Some(BindingStatus::LoadPending(slot)) => Ok(slot),
        _ => Err(DomainError::EmptyField("restored pending slot")),
    }
}

macro_rules! stale_slot_case {
    ($name:ident, $field:ident, $stale:expr) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, key) = stage(&cli_slot())?;
            restored_pending(&mut registry, &target, &key)?.$field = $stale;
            let report = cli_failure(&target, &key, "read failed");

            // Act
            let actual = registry.apply_load_terminal(report, 2_000, 2_000);

            // Assert
            assert_eq!(actual, TransitionOutcome::NoOp);
            Ok(())
        }
    };
}

stale_slot_case!(
    cli_report_rejects_pending_slot_from_prior_generation,
    generation,
    0
);
stale_slot_case!(
    cli_report_rejects_pending_slot_for_prior_fingerprint,
    version_hash,
    "v0".into()
);

#[test]
fn gateway_terminal_rejects_zero_receipt_timestamp() -> Result<(), DomainError> {
    // Arrange
    let (setup, target, key) = setup_registry()?;
    let mut registry = SessionRegistry::new(setup.catalog);
    let start = EventReceipt::Start {
        source_id: "epoch".into(),
    };
    let started = registry.start_session(target.clone(), start, 0, 0)?;
    require_applied(started, "fixture epoch start")?;
    let staged = registry.request_load(&target, &key, gateway_slot(), 0, 0);
    require_applied(staged, "fixture epoch request")?;
    let report = gateway_report(&target, &key, 0);

    // Act
    let actual = registry.apply_load_terminal(report, 0, 1);

    // Assert
    assert_eq!(actual, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn timeout_closes_gateway_slot_without_replaying_original_timestamp() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&gateway_slot())?;
    let report = TerminalReport {
        payload: TerminalPayload::TimedOut { sampled_ms: 5_001 },
        ..gateway_report(&target, &key, 1_500)
    };

    // Act
    let actual = registry.apply_load_terminal(report, 5_001, 5_001);

    // Assert
    assert_eq!(actual, TransitionOutcome::Applied);
    Ok(())
}

macro_rules! failure_case {
    ($name:ident, $reason:literal, $now:literal, $outcome:ident) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target, key) = stage(&cli_slot())?;
            let report = cli_failure(&target, &key, $reason);

            // Act
            let actual = registry.apply_load_terminal(report, $now, $now);

            // Assert
            assert_eq!(actual, TransitionOutcome::$outcome);
            Ok(())
        }
    };
}

failure_case!(terminal_failure_requires_a_nonempty_reason, "", 5_000, NoOp);
failure_case!(
    terminal_failure_at_the_deadline_is_accepted,
    "read failed",
    5_000,
    Applied
);
failure_case!(
    terminal_failure_past_the_deadline_is_rejected,
    "read failed",
    5_001,
    NoOp
);

#[test]
fn stale_binding_version_does_not_block_active_load_staging() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = stage(&cli_slot())?;
    let state = registry
        .sessions
        .get_mut(&target.key)
        .ok_or(DomainError::EmptyField("fixture state"))?;
    let binding = state
        .bindings
        .get_mut(&key.slot_id())
        .ok_or(DomainError::EmptyField("fixture binding"))?;
    binding.key.version_hash = "v0".into();
    let slot = PendingSlot {
        invocation_id: 10,
        ..cli_slot()
    };

    // Act
    let actual = registry.stage_load(&target, &key, slot, 2_000, 2_000);

    // Assert
    assert_eq!(actual, LoadStageOutcome::Staged);
    Ok(())
}
