mod terminal_guards;

use super::{compact, require_applied};
use skill_issue_domain::DomainError;
use skill_issue_domain::governor::{
    NativeOrigin, NativePromotionInput, VerifiedNativeReadWitness, Visibility,
    classify_shell_command, verify_native_promotion,
};
use skill_issue_domain::session::{
    ActiveCatalog, CatalogEntry, DeliveryChannel, EventReceipt, HarnessNamespace, PendingSlot,
    ScopeKey, SessionRef, SessionRegistry, SkillKey, TerminalPayload, TerminalReport,
    TransitionOutcome,
};

fn setup_registry() -> Result<(SessionRegistry, SessionRef, SkillKey), DomainError> {
    let key = SkillKey::new("global", "rust", "v1");
    let mut catalog = ActiveCatalog {
        revision: 1,
        ..ActiveCatalog::default()
    };
    catalog.entries.insert(
        key.slot_id(),
        CatalogEntry {
            key: key.clone(),
            digest: "sha256:ok".to_string(),
            bytes: 120,
            available: true,
        },
    );
    let mut reg = SessionRegistry::new(catalog);
    let target = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/repo", "wt-main"),
        "s1",
    )?;
    let outcome = reg.start_session(
        target.clone(),
        EventReceipt::Start {
            source_id: "st".to_string(),
        },
        1_000,
    )?;
    require_applied(outcome, "fixture session start")?;
    Ok((reg, target, key))
}

fn native_slot(inv: u64, deadline_ms: i64) -> PendingSlot {
    PendingSlot {
        invocation_id: inv,
        channel: DeliveryChannel::Native,
        version_hash: "v1".to_string(),
        generation: 1,
        expected_bytes: 120,
        expected_digest: "sha256:ok".to_string(),
        deadline_ms,
        whole_file: true,
        tool_id: Some("tool-1".to_string()),
    }
}

fn promo_input<'a>(
    session: &'a SessionRef,
    key: &'a SkillKey,
    origin: NativeOrigin,
    retained: bool,
    slot_match: bool,
    receipt_ts_ms: i64,
) -> NativePromotionInput<'a> {
    NativePromotionInput {
        syntax: classify_shell_command("cat /root/rust/SKILL.md", Some(true), Visibility::Complete),
        origin,
        pending_origin_retained: retained,
        pending_slot_matches: slot_match,
        canonical_path: "/root/rust/SKILL.md",
        expected_path: "/root/rust/SKILL.md",
        file_handle: 42,
        expected_handle: 42,
        root_id: "global",
        expected_root_id: "global",
        catalog_version: "v1",
        expected_catalog_version: "v1",
        utf8_bytes: 120,
        expected_utf8_bytes: 120,
        digest: "sha256:ok",
        expected_digest: "sha256:ok",
        visible: Visibility::Complete,
        session,
        scoped_skill_key: key,
        receipt_ts_ms,
        tool_id: "tool-1",
    }
}

#[test]
fn request_load_rejects_stale_fingerprint_without_creating_binding() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, _) = setup_registry()?;
    let stale_key = SkillKey::new("global", "rust", "v0-stale");
    let mut slot = native_slot(1, 5_000);
    slot.version_hash = "v0-stale".to_string();

    // Act
    let out = reg.request_load(&target, &stale_key, slot, 1_500);

    // Assert
    assert_eq!(out, TransitionOutcome::NoOp);
    assert!(
        reg.sessions
            .get(&target.key)
            .is_some_and(|s| s.bindings.is_empty())
    );
    Ok(())
}

fn full_report<'a>(
    target: &'a SessionRef,
    key: &'a SkillKey,
    invocation_id: u64,
    witness: Option<&'a VerifiedNativeReadWitness>,
    receipt_ts_ms: i64,
) -> TerminalReport<'a> {
    TerminalReport {
        target,
        key,
        invocation_id,
        channel: DeliveryChannel::Native,
        payload: TerminalPayload::FullSuccess {
            digest: "sha256:ok".into(),
            bytes: 120,
            receipt_ts_ms,
            whole_untransformed: true,
        },
        native_witness: witness,
    }
}

fn timed_out_registry() -> Result<(SessionRegistry, SessionRef, SkillKey), DomainError> {
    let (mut registry, target, key) = setup_registry()?;
    let requested = registry.request_load(&target, &key, native_slot(7, 2_000), 1_500);
    require_applied(requested, "fixture pending request")?;
    let timeout = registry.apply_load_terminal(
        TerminalReport {
            target: &target,
            key: &key,
            invocation_id: 7,
            channel: DeliveryChannel::Native,
            payload: TerminalPayload::TimedOut { sampled_ms: 2_001 },
            native_witness: None,
        },
        2_001,
    );
    require_applied(timeout, "fixture pending timeout")?;
    Ok((registry, target, key))
}

fn pending_witness(
    target: &SessionRef,
    key: &SkillKey,
    receipt_ts_ms: i64,
) -> Result<VerifiedNativeReadWitness, DomainError> {
    verify_native_promotion(&promo_input(
        target,
        key,
        NativeOrigin::PendingLoad,
        true,
        true,
        receipt_ts_ms,
    ))
    .ok_or(DomainError::EmptyField("pending witness"))
}

#[test]
fn late_pending_native_receipt_after_timeout_is_rejected() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = timed_out_registry()?;
    let witness = pending_witness(&target, &key, 1_900)?;
    let report = full_report(&target, &key, 7, Some(&witness), 1_900);

    // Act
    let result = reg.apply_load_terminal(report, 2_500);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn timed_out_pending_origin_cannot_be_reinterpreted_as_unsolicited() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = timed_out_registry()?;
    let witness = unsolicited_witness(&target, &key)?;

    // Act
    let result = reg.apply_native_read(&target, &key, &witness, 2_000, 2_500);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

fn unsolicited_witness(
    target: &SessionRef,
    key: &SkillKey,
) -> Result<VerifiedNativeReadWitness, DomainError> {
    verify_native_promotion(&promo_input(
        target,
        key,
        NativeOrigin::Unsolicited,
        false,
        false,
        2_000,
    ))
    .ok_or(DomainError::EmptyField("unsolicited witness"))
}

#[test]
fn current_unsolicited_native_witness_establishes_delivery() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_registry()?;
    let witness = unsolicited_witness(&target, &key)?;

    // Act
    let result = reg.apply_native_read(&target, &key, &witness, 2_000, 2_500);

    // Assert
    assert_eq!(result, TransitionOutcome::Applied);
    Ok(())
}

#[test]
fn previous_generation_unsolicited_witness_is_rejected() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_registry()?;
    let witness = unsolicited_witness(&target, &key)?;
    let current = compact(&mut reg, &target)?;

    // Act
    let result = reg.apply_native_read(&current, &key, &witness, 2_000, 2_500);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn previous_generation_pending_witness_is_rejected_with_current_slot() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_registry()?;
    let witness = pending_witness(&target, &key, 2_000)?;
    let current = compact(&mut reg, &target)?;
    let slot = PendingSlot {
        generation: 2,
        ..native_slot(9, 5_000)
    };
    let requested = reg.request_load(&current, &key, slot, 1_900);
    require_applied(requested, "fixture pending request in current generation")?;
    let report = full_report(&current, &key, 9, Some(&witness), 2_000);

    // Act
    let result = reg.apply_load_terminal(report, 2_100);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn matched_pending_native_requires_witness_and_delivers_when_valid() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_registry()?;
    let requested = reg.request_load(&target, &key, native_slot(9, 5_000), 1_500);
    require_applied(requested, "fixture pending request")?;
    let witness = pending_witness(&target, &key, 2_000)?;
    let report = full_report(&target, &key, 9, Some(&witness), 2_000);

    // Act
    let outcome = reg.apply_load_terminal(report, 2_000);

    // Assert
    assert_eq!(outcome, TransitionOutcome::Applied);
    Ok(())
}

#[test]
fn pending_origin_retained_without_slot_match_is_rejected() -> Result<(), DomainError> {
    // Arrange
    let (_, target, key) = setup_registry()?;
    let input = promo_input(&target, &key, NativeOrigin::PendingLoad, true, false, 2_000);

    // Act
    let witness = verify_native_promotion(&input);

    // Assert
    assert_eq!(witness, None);
    Ok(())
}

#[test]
fn pending_slot_match_without_retained_origin_is_rejected() -> Result<(), DomainError> {
    // Arrange
    let (_, target, key) = setup_registry()?;
    let input = promo_input(&target, &key, NativeOrigin::PendingLoad, false, true, 2_000);

    // Act
    let witness = verify_native_promotion(&input);

    // Assert
    assert_eq!(witness, None);
    Ok(())
}

#[test]
fn unsolicited_read_rejects_a_replaced_receipt_timestamp() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_registry()?;
    let witness = unsolicited_witness(&target, &key)?;

    // Act
    let result = registry.apply_native_read(&target, &key, &witness, 2_001, 2_500);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}
