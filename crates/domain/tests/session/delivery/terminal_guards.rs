use super::{
    full_report, native_slot, pending_witness, promo_input, require_applied, setup_registry,
    unsolicited_witness,
};
use skill_issue_domain::DomainError;
use skill_issue_domain::governor::{NativeOrigin, verify_native_promotion};
use skill_issue_domain::session::{
    DeliveryChannel, NativeOriginKey, NativeReadReport, PRUNE_HORIZON_MS, SessionRef,
    SessionRegistry, SkillKey, TerminalClass, TerminalPayload, TransitionOutcome,
};

fn with_pending(
    channel: DeliveryChannel,
) -> Result<(SessionRegistry, SessionRef, SkillKey), DomainError> {
    let (mut registry, target, key) = setup_registry()?;
    let mut slot = native_slot(9, 5_000);
    slot.channel = channel;
    if channel == DeliveryChannel::Mcp {
        slot.tool_id = None;
    }
    let requested = registry.request_load(&target, &key, slot, 1_500, 1_500);
    require_applied(requested, "fixture pending request")?;
    Ok((registry, target, key))
}

#[test]
fn pending_slot_rejects_unsolicited_witness() -> Result<(), DomainError> {
    let (mut registry, target, key) = with_pending(DeliveryChannel::Native)?;
    let witness = unsolicited_witness(&target, &key)?;
    let report = full_report(&target, &key, 9, Some(&witness), 2_000);

    let result = registry.apply_load_terminal(report, 2_100, 2_100);

    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn pending_slot_rejects_witness_from_another_tool() -> Result<(), DomainError> {
    let (mut registry, target, key) = with_pending(DeliveryChannel::Native)?;
    let mut facts = promo_input(&target, &key, NativeOrigin::PendingLoad, true, true, 2_000);
    facts.tool_id = "another-tool";
    let witness =
        verify_native_promotion(&facts).ok_or(DomainError::EmptyField("verified tool receipt"))?;
    let report = full_report(&target, &key, 9, Some(&witness), 2_000);

    let result = registry.apply_load_terminal(report, 2_100, 2_100);

    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

fn mcp_report<'a>(
    target: &'a SessionRef,
    key: &'a SkillKey,
    receipt_ts_ms: i64,
) -> super::TerminalReport<'a> {
    super::TerminalReport {
        channel: DeliveryChannel::Mcp,
        ..full_report(target, key, 9, None, receipt_ts_ms)
    }
}

#[test]
fn terminal_load_rechecks_catalog_availability() -> Result<(), DomainError> {
    let (mut registry, target, key) = with_pending(DeliveryChannel::Mcp)?;
    registry
        .catalog
        .entries
        .get_mut(&key.slot_id())
        .ok_or(DomainError::EmptyField("catalog entry"))?
        .available = false;

    let result = registry.apply_load_terminal(mcp_report(&target, &key, 2_000), 2_100, 2_100);

    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn native_receipt_at_the_pruned_watermark_is_rejected() -> Result<(), DomainError> {
    let (mut registry, target, key) = setup_registry()?;
    let witness = unsolicited_witness(&target, &key)?;
    let now = PRUNE_HORIZON_MS + 2_000;
    registry.prune_before(now);

    let result = registry.apply_native_read(NativeReadReport {
        target: &target,
        key: &key,
        witness: &witness,
        receipt_ts_ms: 2_000,
        event_ts_ms: 2_100,
        now_ms: now,
    });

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
            let (mut registry, target, key) = with_pending(DeliveryChannel::Native)?;
            let retained = registry
                .pending_native_origins
                .get_mut(&retained_origin_key(&target))
                .ok_or(DomainError::EmptyField("retained native origin"))?;
            retained.$field = $value;
            let witness = pending_witness(&target, &key, 2_000)?;
            let report = full_report(&target, &key, 9, Some(&witness), 2_000);

            let result = registry.apply_load_terminal(report, 2_100, 2_100);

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
    let (mut registry, target, key) = setup_registry()?;
    let witness = unsolicited_witness(&target, &key)?;

    let result = registry.apply_native_read(NativeReadReport {
        target: &target,
        key: &key,
        witness: &witness,
        receipt_ts_ms: 2_000,
        event_ts_ms: 1_999,
        now_ms: 2_500,
    });

    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn mcp_terminal_at_the_watermark_is_rejected() -> Result<(), DomainError> {
    let (mut registry, target, key) = with_pending(DeliveryChannel::Mcp)?;
    let now = PRUNE_HORIZON_MS + 2_000;
    registry.prune_before(now);

    let result = registry.apply_load_terminal(mcp_report(&target, &key, 2_000), 2_000, now);

    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn mcp_terminal_enforces_trusted_now_and_deadline_boundaries() -> Result<(), DomainError> {
    let (mut registry, target, key) = with_pending(DeliveryChannel::Mcp)?;
    let future_receipt =
        registry.apply_load_terminal(mcp_report(&target, &key, 3_500), 2_100, 2_100);
    let exact_timeout_rejected = registry.apply_load_terminal(
        super::TerminalReport {
            target: &target,
            key: &key,
            invocation_id: 9,
            channel: DeliveryChannel::Mcp,
            payload: TerminalPayload::TimedOut { sampled_ms: 5_000 },
            mcp_tool_id: None,
            native_witness: None,
        },
        5_000,
        5_000,
    );
    let exact_boundary_receipt =
        registry.apply_load_terminal(mcp_report(&target, &key, 5_000), 5_000, 5_000);

    assert_eq!(future_receipt, TransitionOutcome::NoOp);
    assert_eq!(exact_timeout_rejected, TransitionOutcome::NoOp);
    assert_eq!(exact_boundary_receipt, TransitionOutcome::Applied);
    Ok(())
}

#[test]
fn native_receipt_rechecks_current_catalog_content() -> Result<(), DomainError> {
    let (mut registry, target, key) = setup_registry()?;
    let witness = unsolicited_witness(&target, &key)?;
    registry
        .catalog
        .entries
        .get_mut(&key.slot_id())
        .ok_or(DomainError::EmptyField("catalog entry"))?
        .digest = "changed".into();

    let result = registry.apply_native_read(NativeReadReport {
        target: &target,
        key: &key,
        witness: &witness,
        receipt_ts_ms: 2_000,
        event_ts_ms: 2_100,
        now_ms: 2_100,
    });

    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn pruned_gateway_request_rejects_the_cutoff_even_after_clock_rollback() -> Result<(), DomainError>
{
    let (mut registry, target, key) = setup_registry()?;
    let slot = super::PendingSlot {
        channel: DeliveryChannel::Mcp,
        tool_id: None,
        ..native_slot(9, 5_000)
    };
    registry.prune_before(PRUNE_HORIZON_MS + 1_500);

    let at_cutoff = registry.request_load(&target, &key, slot.clone(), 1_500, 1_501);
    let after_cutoff = registry.request_load(&target, &key, slot, 1_501, 1_501);

    assert_eq!(at_cutoff, TransitionOutcome::NoOp);
    assert_eq!(after_cutoff, TransitionOutcome::Applied);
    Ok(())
}
