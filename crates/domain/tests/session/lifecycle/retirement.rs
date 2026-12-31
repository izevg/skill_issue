use super::started_registry;
use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    EventReceipt, NativeOriginKey, PRUNE_HORIZON_MS, PendingNativeOrigin, SESSION_RETIRE_TTL_MS,
    TerminalClass, TransitionOutcome,
};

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
            let (mut registry, target) = started_registry("s1")?;
            let expire_at = 1_000 + SESSION_RETIRE_TTL_MS;
            let event = $event;
            let before = registry.clone();

            let result = registry.retire_session(&target, event, expire_at, expire_at);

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
fn retirement_rejects_active_unexpired_or_pinned_sessions() -> Result<(), DomainError> {
    let (mut registry, target) = started_registry("s1")?;
    let too_early = 1_000 + SESSION_RETIRE_TTL_MS - 1;
    let active_res = registry.retire_session(&target, receipt(1, "early"), too_early, too_early);

    let expire_at = 1_000 + SESSION_RETIRE_TTL_MS;
    registry
        .sessions
        .get_mut(&target.key)
        .ok_or(DomainError::EmptyField("session"))?
        .pinned = true;
    let pinned_res = registry.retire_session(&target, receipt(1, "pinned"), expire_at, expire_at);

    assert_eq!(active_res, TransitionOutcome::NoOp);
    assert_eq!(pinned_res, TransitionOutcome::NoOp);
    assert!(registry.sessions.contains_key(&target.key));
    Ok(())
}

#[test]
fn retirement_rejects_event_at_replay_watermark() -> Result<(), DomainError> {
    let (mut registry, target) = started_registry("s1")?;
    let now = 1_000 + SESSION_RETIRE_TTL_MS + PRUNE_HORIZON_MS;
    registry.prune_before(now);

    let result = registry.retire_session(
        &target,
        receipt(1, "retire"),
        1_000 + SESSION_RETIRE_TTL_MS,
        now,
    );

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
        .reserve_turn(&target, "first", "digest", 1_500, 1_500)
        .ok_or(DomainError::EmptyField("retiring session reservation"))?;
    registry
        .reserve_turn(&other, "first", "digest", 1_500, 1_500)
        .ok_or(DomainError::EmptyField("remaining session reservation"))?;
    let other_reservation = (other.key.clone(), 1, "first".into());
    let removed_origin = NativeOriginKey {
        session: target.key.clone(),
        generation: 1,
        tool_id: "native-read".into(),
    };
    let kept_origin = NativeOriginKey {
        session: other.key,
        ..removed_origin.clone()
    };
    let terminal = PendingNativeOrigin {
        invocation_id: 9,
        terminal: Some(TerminalClass::FullSuccess),
    };
    registry.pending_native_origins.extend([
        (removed_origin, terminal.clone()),
        (kept_origin.clone(), terminal),
    ]);
    let expire_at = 1_500 + SESSION_RETIRE_TTL_MS;

    // Act
    let result = registry.retire_session(&target, receipt(1, "retire"), expire_at, expire_at);
    let reservation_keys = registry.reservations.into_keys().collect::<Vec<_>>();
    let origin_keys = registry
        .pending_native_origins
        .into_keys()
        .collect::<Vec<_>>();

    // Assert
    assert_eq!(result, TransitionOutcome::Applied);
    assert_eq!(registry.receipts, other_registry.receipts);
    assert_eq!(reservation_keys, [other_reservation]);
    assert_eq!(origin_keys, [kept_origin]);
    Ok(())
}
