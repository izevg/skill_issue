use skill_issue_domain::DomainError;
use skill_issue_domain::governor::{
    NativeOrigin, NativePromotionInput, ReadClass, Visibility, verify_native_promotion,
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
    reg.start_session(
        target.clone(),
        EventReceipt::Start {
            source_id: "st".to_string(),
        },
        1_000,
    )?;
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

fn promo_input(
    origin: NativeOrigin,
    retained: bool,
    slot_match: bool,
) -> NativePromotionInput<'static> {
    NativePromotionInput {
        syntax: ReadClass::FullReadCandidate("/root/rust/SKILL.md"),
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
        generation_matches: true,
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

#[test]
fn late_full_native_receipt_after_timeout_is_rejected_on_both_branches() -> Result<(), DomainError>
{
    // Arrange
    let (mut reg, target, key) = setup_registry()?;
    reg.request_load(&target, &key, native_slot(7, 2_000), 1_500);
    reg.apply_load_terminal(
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
    let pending_witness =
        verify_native_promotion(&promo_input(NativeOrigin::PendingLoad, true, true));
    let unsol_witness =
        verify_native_promotion(&promo_input(NativeOrigin::Unsolicited, false, false));

    // Act
    let late_pending = reg.apply_load_terminal(
        TerminalReport {
            target: &target,
            key: &key,
            invocation_id: 7,
            channel: DeliveryChannel::Native,
            payload: TerminalPayload::FullSuccess {
                digest: "sha256:ok".to_string(),
                bytes: 120,
                receipt_ts_ms: 1_900,
                whole_untransformed: true,
            },
            native_witness: pending_witness.as_ref(),
        },
        2_500,
    );
    let late_unsol = unsol_witness.as_ref().map_or(TransitionOutcome::NoOp, |w| {
        reg.apply_native_read(&target, &key, w, 1_900, 2_500)
    });

    // Assert
    assert_eq!(late_pending, TransitionOutcome::NoOp);
    assert_eq!(late_unsol, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn matched_pending_native_requires_witness_and_delivers_when_valid() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_registry()?;
    reg.request_load(&target, &key, native_slot(9, 5_000), 1_500);
    let witness = verify_native_promotion(&promo_input(NativeOrigin::PendingLoad, true, true));

    // Act
    let outcome = reg.apply_load_terminal(
        TerminalReport {
            target: &target,
            key: &key,
            invocation_id: 9,
            channel: DeliveryChannel::Native,
            payload: TerminalPayload::FullSuccess {
                digest: "sha256:ok".to_string(),
                bytes: 120,
                receipt_ts_ms: 2_000,
                whole_untransformed: true,
            },
            native_witness: witness.as_ref(),
        },
        2_000,
    );

    // Assert
    assert_eq!(outcome, TransitionOutcome::Applied);
    Ok(())
}

#[test]
fn pending_origin_retained_without_slot_match_is_rejected() {
    // Arrange
    let input = promo_input(NativeOrigin::PendingLoad, true, false);

    // Act
    let witness = verify_native_promotion(&input);

    // Assert
    assert_eq!(witness, None);
}

#[test]
fn pending_slot_match_without_retained_origin_is_rejected() {
    // Arrange
    let input = promo_input(NativeOrigin::PendingLoad, false, true);

    // Act
    let witness = verify_native_promotion(&input);

    // Assert
    assert_eq!(witness, None);
}
