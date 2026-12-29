use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    ActiveCatalog, BindingStatus, CatalogEntry, EventReceipt, HarnessNamespace, ScopeKey,
    SessionRef, SessionRegistry, SkillKey, TransitionOutcome,
};

fn setup_scoring() -> Result<(SessionRegistry, SessionRef, SkillKey), DomainError> {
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

#[test]
fn turn_skipped_fences_older_turn_score_completion() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_scoring()?;
    let seq1 = reg.reserve_turn(&target, "p1", "d1", 1_500).unwrap_or(0);
    let seq2 = reg.reserve_turn(&target, "p2", "d2", 2_000).unwrap_or(0);
    reg.apply_turn_skipped(&target, "p2", seq2, 2_100);

    // Act
    let stale_commit = reg.apply_turn_scored(&target, "p1", seq1, &[(key, false)], 2_200);

    // Assert
    assert_eq!(stale_commit, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn turn_scored_recommends_only_active_catalog_winner() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, active_key) = setup_scoring()?;
    let seq = reg.reserve_turn(&target, "p1", "d1", 1_500).unwrap_or(0);
    let absent_key = SkillKey::new("global", "ghost", "v1");

    // Act
    let outcome = reg.apply_turn_scored(
        &target,
        "p1",
        seq,
        &[(active_key.clone(), false), (absent_key.clone(), false)],
        1_600,
    );

    // Assert
    assert_eq!(outcome, TransitionOutcome::Applied);
    assert_eq!(
        reg.sessions
            .get(&target.key)
            .and_then(|s| s.bindings.get(&active_key.slot_id()))
            .map(|b| &b.status),
        Some(&BindingStatus::Recommended)
    );
    assert!(
        reg.sessions
            .get(&target.key)
            .is_some_and(|s| !s.bindings.contains_key(&absent_key.slot_id()))
    );
    Ok(())
}
