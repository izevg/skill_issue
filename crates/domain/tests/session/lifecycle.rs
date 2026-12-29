use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    ActiveCatalog, CatalogEntry, EventReceipt, HarnessNamespace, PRUNE_HORIZON_MS, ScopeKey,
    SessionRef, SessionRegistry, SkillKey, TransitionOutcome,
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
    reg.start_session(
        target.clone(),
        EventReceipt::Start {
            source_id: "st-1".to_string(),
        },
        1_000,
    )?;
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
    reg.retire_session(
        &target,
        EventReceipt::Retire {
            generation: 1,
            source_id: "ret-1".to_string(),
        },
        2_000,
    );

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
    if let Some(session) = reg.sessions.get_mut(&target.key) {
        session.session_ref.generation = u64::MAX;
    }
    let max_ref = target.with_generation(u64::MAX);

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
    let v2 = catalog_with("v2", 2);

    // Act
    let outcome = reg.apply_catalog_updated(0, &v1, v2);

    // Assert
    assert_eq!(outcome, TransitionOutcome::NoOp);
    assert_eq!(reg.catalog.revision, 1);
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
            .map(|s| s.session_ref.generation),
        Some(1)
    );
    Ok(())
}
