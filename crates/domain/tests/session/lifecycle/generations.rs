use super::{catalog_with, child_ref, fork_receipt, root_ref, started_registry};
use crate::{compact, require_applied};
use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    BindingRecord, BindingStatus, DeliveryChannel, EventReceipt, NativeOriginKey, PRUNE_HORIZON_MS,
    PendingNativeOrigin, PendingSlot, SessionRegistry, TerminalClass, TransitionOutcome,
};

fn resume_receipt(generation: u64) -> EventReceipt {
    EventReceipt::Resume {
        generation,
        source_id: "resume".into(),
    }
}

#[test]
fn resume_without_prior_state_starts_root_at_generation_one() -> Result<(), DomainError> {
    // Arrange
    let mut registry = SessionRegistry::default();
    let target = root_ref("new-root")?;

    // Act
    let outcome = registry.resume_session(&target, 1, resume_receipt(1), 1_000, 1_000)?;
    let live = registry
        .sessions
        .get(&target.key)
        .map(|session| session.session_ref());

    // Assert
    assert_eq!((outcome, live), (TransitionOutcome::Applied, Some(&target)));
    Ok(())
}

#[test]
fn resume_without_prior_state_rejects_a_later_generation() -> Result<(), DomainError> {
    // Arrange
    let mut registry = SessionRegistry::default();
    let target = root_ref("new-root")?.with_generation(2);

    // Act
    let result = registry.resume_session(&target, 2, resume_receipt(2), 1_000, 1_000)?;

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn resume_rejects_a_non_resume_receipt_for_a_live_root() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("root")?;
    let receipt = EventReceipt::Start {
        source_id: "unrelated".into(),
    };

    // Act
    let result = registry.resume_session(&target, 1, receipt, 2_000, 2_000)?;

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn child_cannot_resume_as_a_root_session() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, parent) = started_registry("parent")?;
    let child = child_ref(&parent)?;
    let receipt = fork_receipt(&parent, &child);
    let forked = registry.fork_session(&parent, child.clone(), receipt, 1_500, 1_500);
    require_applied(forked, "fixture child fork")?;

    // Act
    let result = registry.resume_session(&child, 1, resume_receipt(1), 2_000, 2_000)?;

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn fork_requires_a_receipt_for_the_specific_child() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, parent) = started_registry("parent")?;
    let child = child_ref(&parent)?;
    let receipt = EventReceipt::Fork {
        generation: 2,
        child: child.key.clone(),
    };

    // Act
    let result = registry.fork_session(&parent, child, receipt, 2_000, 2_000);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

macro_rules! compact_denied {
    ($name:ident, $target_adjustment:expr, $now:literal, $watermark:literal) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let (mut registry, target) = started_registry("root")?;
            let state = registry
                .sessions
                .get_mut(&target.key)
                .ok_or(DomainError::EmptyField("fixture session"))?;
            state.watermark_ms = $watermark;
            let target = ($target_adjustment)(target);
            let receipt = EventReceipt::Invalidate {
                generation: 1,
                source_id: "compact".into(),
            };

            // Act
            let actual = registry.compact_generation(&target, 1, receipt, 62_001, $now)?;

            // Assert
            assert_eq!(actual, TransitionOutcome::NoOp);
            Ok(())
        }
    };
}

compact_denied!(
    compaction_rejects_an_event_beyond_future_skew,
    std::convert::identity,
    2_000,
    -1
);
compact_denied!(
    compaction_rejects_an_event_at_replay_watermark,
    std::convert::identity,
    62_010,
    62_001
);
compact_denied!(
    compaction_rejects_wrong_worktree,
    |mut target: skill_issue_domain::session::SessionRef| {
        target.scope.worktree_id = "other".into();
        target
    },
    62_010,
    -1
);

#[test]
fn compaction_only_clears_pending_origins_of_the_replaced_generation() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("root")?;
    let target = compact(&mut registry, &target)?;
    let (other_registry, other) = started_registry("other")?;
    registry.sessions.extend(other_registry.sessions);
    let current = NativeOriginKey {
        session: target.key.clone(),
        generation: 2,
        tool_id: "current".into(),
    };
    let retained_old = NativeOriginKey {
        generation: 1,
        tool_id: "retained".into(),
        ..current.clone()
    };
    let retained_other = NativeOriginKey {
        session: other.key,
        ..current.clone()
    };
    let record = PendingNativeOrigin {
        invocation_id: 9,
        terminal: Some(TerminalClass::TimedOut),
    };
    registry.pending_native_origins.extend([
        (current, record.clone()),
        (retained_old.clone(), record.clone()),
        (retained_other.clone(), record),
    ]);

    // Act
    registry.compact_generation(
        &target,
        2,
        EventReceipt::Invalidate {
            generation: 2,
            source_id: "next".into(),
        },
        2_000,
        2_000,
    )?;
    let retained: Vec<_> = registry.pending_native_origins.into_keys().collect();

    // Assert
    assert_eq!(retained, [retained_other, retained_old]);
    Ok(())
}

#[test]
fn pruning_drops_receipts_and_reservations_through_the_cutoff() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("root")?;
    let cutoff = 1_500;
    let removed = EventReceipt::TurnSkipped {
        generation: 1,
        turn_seq: 1,
    };
    let retained = EventReceipt::TurnSkipped {
        generation: 1,
        turn_seq: 2,
    };
    registry
        .receipts
        .insert((target.key.clone(), removed), cutoff);
    let final_receipt = (target.key.clone(), retained);
    registry.receipts.insert(final_receipt.clone(), cutoff + 1);
    registry
        .reserve_turn(&target, "old", "old", cutoff, cutoff)
        .ok_or(DomainError::EmptyField("old reservation"))?;
    registry
        .reserve_turn(&target, "new", "new", cutoff + 1, cutoff + 1)
        .ok_or(DomainError::EmptyField("new reservation"))?;

    // Act
    registry.prune_before(PRUNE_HORIZON_MS + cutoff);
    let receipts: Vec<_> = registry.receipts.into_keys().collect();
    let reservations: Vec<_> = registry.reservations.into_keys().collect();

    // Assert
    assert_eq!(
        (receipts, reservations),
        (vec![final_receipt], vec![(target.key, 1, "new".into())])
    );
    Ok(())
}

#[test]
fn catalog_version_change_rebinds_fresh_skill_without_deactivating_it() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("root")?;
    let original = catalog_with("v1", 1);
    let new_catalog = catalog_with("v2", 2);
    let key = skill_issue_domain::session::SkillKey::new("global", "rust", "v1");
    let state = registry
        .sessions
        .get_mut(&target.key)
        .ok_or(DomainError::EmptyField("fixture session"))?;
    state
        .bindings
        .insert(key.slot_id(), BindingRecord::fresh(key.clone(), 1));

    // Act
    let applied = registry.apply_catalog_updated(1, &original, new_catalog);
    let binding = &registry.sessions[&target.key].bindings[&key.slot_id()];

    // Assert
    assert_eq!(
        (applied, &binding.status, binding.key.version_hash.as_str()),
        (TransitionOutcome::Applied, &BindingStatus::Fresh, "v2")
    );
    Ok(())
}

#[test]
fn catalog_version_change_closes_outstanding_native_origin() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("root")?;
    let original = catalog_with("v1", 1);
    let new_catalog = catalog_with("v2", 2);
    let key = skill_issue_domain::session::SkillKey::new("global", "rust", "v1");
    let origin = NativeOriginKey {
        session: target.key.clone(),
        generation: 1,
        tool_id: "reader".into(),
    };
    let pending = PendingSlot {
        invocation_id: 9,
        channel: DeliveryChannel::Native,
        version_hash: "v1".into(),
        generation: 1,
        expected_bytes: 120,
        expected_digest: "sha256:abc".into(),
        deadline_ms: 5_000,
        whole_file: true,
        tool_id: Some("reader".into()),
    };
    let staged = registry.request_load(&target, &key, pending, 1_500, 1_500);
    require_applied(staged, "fixture native request")?;

    // Act
    registry.apply_catalog_updated(1, &original, new_catalog);
    let terminal = registry
        .pending_native_origins
        .get(&origin)
        .and_then(|record| record.terminal);

    // Assert
    assert_eq!(terminal, Some(TerminalClass::Failed));
    Ok(())
}

#[test]
fn catalog_revision_alone_preserves_verified_delivery() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target) = started_registry("root")?;
    let previous = catalog_with("v1", 1);
    let unchanged = catalog_with("v1", 2);
    let key = skill_issue_domain::session::SkillKey::new("global", "rust", "v1");
    let delivered = BindingRecord {
        status: BindingStatus::Delivered,
        delivered_via: Some(DeliveryChannel::Cli),
        delivered_at_ms: Some(1_500),
        ..BindingRecord::fresh(key.clone(), 1)
    };
    let state = registry
        .sessions
        .get_mut(&target.key)
        .ok_or(DomainError::EmptyField("fixture session"))?;
    state.bindings.insert(key.slot_id(), delivered.clone());

    // Act
    let result = registry.apply_catalog_updated(1, &previous, unchanged);
    let record = &registry.sessions[&target.key].bindings[&key.slot_id()];

    // Assert
    assert_eq!((result, record), (TransitionOutcome::Applied, &delivered));
    Ok(())
}
