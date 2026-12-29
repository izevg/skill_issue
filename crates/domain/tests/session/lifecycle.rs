mod retirement;

use super::require_applied;
use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    ActiveCatalog, CatalogEntry, EventReceipt, HarnessNamespace, PRUNE_HORIZON_MS, ScopeKey,
    SessionRef, SessionRegistry, SessionState, SkillKey, TransitionOutcome,
};

fn root_ref(host_id: &str) -> Result<SessionRef, DomainError> {
    SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/repo", "wt-main"),
        host_id,
    )
}

fn catalog_with(version: &str, rev: u64) -> ActiveCatalog {
    let key = SkillKey::new("global", "rust", version);
    let mut cat = ActiveCatalog {
        revision: rev,
        ..ActiveCatalog::default()
    };
    cat.entries.insert(
        key.slot_id(),
        CatalogEntry {
            key,
            digest: "sha256:abc".to_string(),
            bytes: 120,
            available: true,
        },
    );
    cat
}

fn started_registry(host_id: &str) -> Result<(SessionRegistry, SessionRef), DomainError> {
    let mut reg = SessionRegistry::new(catalog_with("v1", 1));
    let target = root_ref(host_id)?;
    let outcome = reg.start_session(
        target.clone(),
        EventReceipt::Start {
            source_id: "st-1".to_string(),
        },
        1_000,
    )?;
    require_applied(outcome, "fixture session start")?;
    Ok((reg, target))
}

#[test]
fn empty_host_id_is_rejected_at_construction() {
    // Arrange / Act
    let result = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/repo", "wt-main"),
        "",
    );

    // Assert
    assert_eq!(result, Err(DomainError::EmptyField("host_id")));
}

#[test]
fn retired_session_tombstone_blocks_restart() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target) = started_registry("s1")?;
    let retired = reg.retire_session(
        &target,
        EventReceipt::Retire {
            generation: 1,
            source_id: "ret-1".to_string(),
        },
        2_000,
    );
    require_applied(retired, "fixture root retirement")?;

    // Act
    let revived = reg.start_session(
        target,
        EventReceipt::Start {
            source_id: "st-2".to_string(),
        },
        3_000,
    )?;

    // Assert
    assert_eq!(revived, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn pruned_inclusive_watermark_rejects_equal_timestamp() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target) = started_registry("s1")?;
    let now = PRUNE_HORIZON_MS + 5_000;
    reg.prune_before(now);

    // Act
    let outcome = reg.compact_generation(
        &target,
        1,
        EventReceipt::Invalidate {
            generation: 1,
            source_id: "inv-eq".to_string(),
        },
        5_000,
    )?;

    // Assert
    assert_eq!(outcome, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn compact_generation_at_u64_max_returns_overflow_error() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target) = started_registry("s1")?;
    let max_ref = target.with_generation(u64::MAX);
    reg.sessions
        .insert(target.key, SessionState::new(max_ref.clone())?);

    // Act
    let result = reg.compact_generation(
        &max_ref,
        u64::MAX,
        EventReceipt::Invalidate {
            generation: u64::MAX,
            source_id: "inv-max".to_string(),
        },
        2_000,
    );

    // Assert
    assert_eq!(result, Err(DomainError::Overflow("session_generation")));
    Ok(())
}

#[test]
fn catalog_update_rejects_stale_expected_revision() {
    // Arrange
    let v1 = catalog_with("v1", 1);
    let mut reg = SessionRegistry::new(v1.clone());
    let v2 = catalog_with("v2", 1);

    // Act
    let outcome = reg.apply_catalog_updated(0, &v1, v2);

    // Assert
    assert_eq!(outcome, TransitionOutcome::NoOp);
}

#[test]
fn fork_creates_fresh_child_and_preserves_parent() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, parent) = started_registry("s1")?;
    let child = SessionRef::try_child(
        HarnessNamespace::Codex,
        ScopeKey::new("/repo", "wt-main"),
        "child-1",
    )?;

    // Act
    let out = reg.fork_session(
        &parent,
        child.clone(),
        EventReceipt::Fork {
            generation: 1,
            child: child.key.clone(),
        },
        2_000,
    );

    // Assert
    assert_eq!(out, TransitionOutcome::Applied);
    assert!(reg.sessions.contains_key(&parent.key));
    assert_eq!(
        reg.sessions
            .get(&child.key)
            .map(|s| s.session_ref().generation),
        Some(1)
    );
    Ok(())
}

fn replacement(
    current: &ActiveCatalog,
    expected_revision: u64,
    preimage: &ActiveCatalog,
    next_revision: u64,
) -> TransitionOutcome {
    let mut registry = SessionRegistry::new(current.clone());
    registry.apply_catalog_updated(
        expected_revision,
        preimage,
        catalog_with("v2", next_revision),
    )
}

#[test]
fn catalog_update_advances_revision_and_installs_snapshot() {
    // Arrange
    let before = catalog_with("v1", 1);
    let after = catalog_with("v2", 2);
    let mut registry = SessionRegistry::new(before.clone());

    // Act
    let result = registry.apply_catalog_updated(1, &before, after.clone());

    // Assert
    assert_eq!(
        (result, registry.catalog),
        (TransitionOutcome::Applied, after)
    );
}

#[test]
fn catalog_update_rejects_wrong_new_revision() {
    // Arrange
    let before = catalog_with("v1", 1);

    // Act
    let result = replacement(&before, 1, &before, 3);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
}

#[test]
fn catalog_update_rejects_wrong_preimage_at_matching_revision() {
    // Arrange
    let before = catalog_with("v1", 1);
    let wrong = catalog_with("wrong", 1);

    // Act
    let result = replacement(&before, 1, &wrong, 2);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
}

#[test]
fn catalog_update_rejects_revision_overflow() {
    // Arrange
    let before = catalog_with("v1", u64::MAX);

    // Act
    let result = replacement(&before, u64::MAX, &before, u64::MAX);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
}

fn child_ref(parent: &SessionRef) -> Result<SessionRef, DomainError> {
    SessionRef::try_child(parent.key.harness.clone(), parent.scope.clone(), "child-1")
}

fn fork_receipt(parent: &SessionRef, child: &SessionRef) -> EventReceipt {
    EventReceipt::Fork {
        generation: parent.generation,
        child: child.key.clone(),
    }
}

#[test]
fn retired_child_cannot_be_forked_again() -> Result<(), DomainError> {
    // Arrange
    use skill_issue_domain::session::PRUNE_HORIZON_MS;
    let (mut reg, parent) = started_registry("s1")?;
    let child = child_ref(&parent)?;
    let receipt = fork_receipt(&parent, &child);
    let forked = reg.fork_session(&parent, child.clone(), receipt.clone(), 2_000);
    require_applied(forked, "fixture child fork")?;
    let retired = reg.retire_session(
        &child,
        EventReceipt::Retire {
            generation: 1,
            source_id: "retire-child".into(),
        },
        3_000,
    );
    require_applied(retired, "fixture child retirement")?;
    reg.prune_before(PRUNE_HORIZON_MS + 3_100);

    // Act
    let result = reg.fork_session(&parent, child, receipt, 4_000);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn fork_requires_child_generation_one() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, parent) = started_registry("s1")?;
    let child = child_ref(&parent)?.with_generation(2);
    let receipt = fork_receipt(&parent, &child);

    // Act
    let result = reg.fork_session(&parent, child, receipt, 2_000);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn fork_requires_child_identity_type() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, parent) = started_registry("s1")?;
    let child = root_ref("wrong-kind")?;
    let receipt = fork_receipt(&parent, &child);

    // Act
    let result = reg.fork_session(&parent, child, receipt, 2_000);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn compact_rejects_receipt_of_wrong_variant() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target) = started_registry("s1")?;
    let receipt = EventReceipt::Retire {
        generation: 1,
        source_id: "incorrect".into(),
    };

    // Act
    let result = reg.compact_generation(&target, 1, receipt, 2_000);

    // Assert
    assert_eq!(result, Ok(TransitionOutcome::NoOp));
    Ok(())
}

#[test]
fn construction_rejects_raw_generation_zero() -> Result<(), DomainError> {
    // Arrange
    let reference = root_ref("s1")?.with_generation(0);

    // Act
    let result = SessionState::new(reference);

    // Assert
    assert_eq!(result, Err(DomainError::EmptyField("generation")));
    Ok(())
}

#[test]
fn fork_has_no_touch_evidence_even_when_parent_has_pending_focus() -> Result<(), DomainError> {
    // Arrange
    use skill_issue_domain::governor::map_workspace_path;
    let (mut reg, parent) = started_registry("s1")?;
    reg.record_touch(&parent, map_workspace_path("src/lib.rs"), 1_200);
    let child = child_ref(&parent)?;
    let receipt = fork_receipt(&parent, &child);

    // Act
    let result = reg.fork_session(&parent, child.clone(), receipt, 2_000);
    let child_focus = reg.snapshot_focus(&child, 2_001);

    // Assert
    assert_eq!((result, child_focus), (TransitionOutcome::Applied, None));
    Ok(())
}
