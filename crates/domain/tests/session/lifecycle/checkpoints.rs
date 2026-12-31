use super::{catalog_with, root_ref, started_registry};
use skill_issue_domain::DomainError;
use skill_issue_domain::governor::{TouchFocus, TouchSet};
use skill_issue_domain::session::{
    ActiveCatalog, BindingReason, CatalogEntry, DeliveryChannel, EventReceipt, LoadStageOutcome,
    PendingSlot, SessionRegistry, SessionState, SkillKey, TransitionOutcome,
};

#[test]
fn rehydrated_generation_rejects_a_load_older_than_compaction() -> Result<(), DomainError> {
    // Arrange
    let target = root_ref("rehydrated")?.with_generation(2);
    let key = SkillKey::new("global", "rust", "v1");
    let mut registry = SessionRegistry::new(catalog_with("v1", 1));
    let mut state = SessionState::new(target.clone())?;
    state.restore_generation_floor(
        &EventReceipt::Invalidate {
            generation: 1,
            source_id: "compact".into(),
        },
        2_000,
    );
    registry.sessions.insert(target.key.clone(), state);
    let slot = PendingSlot {
        invocation_id: 9,
        channel: DeliveryChannel::Cli,
        version_hash: "v1".into(),
        generation: 2,
        expected_bytes: 120,
        expected_digest: "sha256:abc".into(),
        deadline_ms: 5_000,
        whole_file: true,
        tool_id: None,
    };

    // Act
    let result = registry.stage_load(&target, &key, slot, 1_999, 2_100);

    // Assert
    assert_eq!(result, LoadStageOutcome::StaleScope);
    Ok(())
}

fn focus_checkpoint() -> TouchFocus {
    TouchFocus {
        pending: TouchSet { strong: 1, weak: 4 },
        covered: 2,
        revision: 7,
        expires_ms: 8_000,
    }
}

#[test]
fn restored_focus_checkpoint_survives_a_persistence_round_trip() -> Result<(), DomainError> {
    // Arrange
    let mut state = SessionState::new(root_ref("restored-focus")?)?;
    let persisted = focus_checkpoint();

    // Act
    state.restore_touch_focus(persisted);
    let saved = state.touch_focus();

    // Assert
    assert_eq!(saved, persisted);
    Ok(())
}

#[test]
fn restored_focus_snapshot_carries_weak_tags_and_window_identity() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("focus-snapshot")?;
    let state = registry
        .sessions
        .get_mut(&target.key)
        .ok_or(DomainError::EmptyField("fixture session"))?;
    state.restore_touch_focus(focus_checkpoint());

    // Act
    let snapshot = registry.snapshot_focus(&target, 7_999);
    let evidence = snapshot.map(|focus| (focus.weak(), focus.revision(), focus.expires_ms()));

    // Assert
    assert_eq!(evidence, Some((4, 7, 8_000)));
    Ok(())
}

fn catalog_with_external_shadow() -> ActiveCatalog {
    let mut catalog = catalog_with("v1", 1);
    let key = SkillKey::new("project:other", "rust", "project-v1");
    let outside = CatalogEntry {
        scope_priority: 100,
        project_key: Some("/other".into()),
        ..CatalogEntry::global(key, "sha256:project", 100, true)
    };
    catalog.entries.insert(outside.key.slot_id(), outside);
    catalog
}

#[test]
fn catalog_winner_rejects_higher_priority_entry_owned_by_another_project() {
    // Arrange
    let catalog = catalog_with_external_shadow();

    // Act
    let winner = catalog
        .active_winner("/repo", "rust")
        .map(|entry| &entry.key);

    // Assert
    assert_eq!(winner, Some(&SkillKey::new("global", "rust", "v1")));
}

#[test]
fn project_winner_map_cannot_shadow_a_skill_using_another_project() {
    // Arrange
    let catalog = catalog_with_external_shadow();

    // Act
    let winners = catalog.winners_for_project("/repo");
    let winner = winners.get("rust").map(|entry| &entry.key);

    // Assert
    assert_eq!(winner, Some(&SkillKey::new("global", "rust", "v1")));
}

#[test]
fn retirement_is_denied_one_millisecond_before_thirty_days() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("retirement-boundary")?;
    let receipt = EventReceipt::Retire {
        generation: 1,
        source_id: "retire".into(),
    };
    let boundary = 2_592_000_999;

    // Act
    let actual = registry.retire_session(&target, receipt, boundary, boundary);

    // Assert
    assert_eq!(actual, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn retirement_is_allowed_at_thirty_days_of_inactivity() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("retirement-boundary")?;
    let receipt = EventReceipt::Retire {
        generation: 1,
        source_id: "retire".into(),
    };
    let boundary = 2_592_001_000;

    // Act
    let actual = registry.retire_session(&target, receipt, boundary, boundary);

    // Assert
    assert_eq!(actual, TransitionOutcome::Applied);
    Ok(())
}

macro_rules! reason_wire_case {
    ($name:ident, $variant:ident, $wire:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let expected = BindingReason::$variant;

            // Act
            let actual = (BindingReason::parse($wire), expected.as_str());

            // Assert
            assert_eq!(actual, (Some(expected), $wire));
        }
    };
}

reason_wire_case!(
    required_match_survives_storage,
    RequiredMatch,
    "required_match"
);
reason_wire_case!(
    optional_match_survives_storage,
    OptionalMatch,
    "optional_match"
);
reason_wire_case!(pinned_survives_storage, Pinned, "pinned");
reason_wire_case!(muted_survives_storage, Muted, "muted");
reason_wire_case!(
    cooldown_suppression_survives_storage,
    CooldownSuppressed,
    "cooldown_suppressed"
);
reason_wire_case!(
    conflict_suppression_survives_storage,
    ConflictSuppressed,
    "conflict_suppressed"
);
reason_wire_case!(abstention_survives_storage, Abstain, "abstain");
reason_wire_case!(delivery_survives_storage, Delivered, "delivered");
