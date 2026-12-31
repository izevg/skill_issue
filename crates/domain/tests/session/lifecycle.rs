mod checkpoints;
mod generations;
mod retirement;

use super::require_applied;
use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    ActiveCatalog, CatalogEntry, EventReceipt, HarnessNamespace, MAX_FUTURE_SKEW_MS,
    PRUNE_HORIZON_MS, SESSION_RETIRE_TTL_MS, ScopeKey, SessionRef, SessionRegistry, SessionState,
    SkillKey, TransitionOutcome,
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
        CatalogEntry::global(key, "sha256:abc", 120, true),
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
        1_000,
    )?;
    require_applied(outcome, "fixture session start")?;
    Ok((reg, target))
}

#[test]
fn empty_host_id_is_rejected_at_construction() {
    let result = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/repo", "wt-main"),
        "",
    );
    assert_eq!(result, Err(DomainError::EmptyField("host_id")));
}

#[test]
fn start_rejects_ancient_and_far_future_timestamps_before_prune() -> Result<(), DomainError> {
    let mut reg = SessionRegistry::new(catalog_with("v1", 1));
    let target = root_ref("s-time")?;
    let now = PRUNE_HORIZON_MS + 100_000;

    let ancient = reg.start_session(
        target.clone(),
        EventReceipt::Start {
            source_id: "old".into(),
        },
        100_000,
        now,
    )?;
    let future = reg.start_session(
        target.clone(),
        EventReceipt::Start {
            source_id: "fut".into(),
        },
        now + MAX_FUTURE_SKEW_MS + 1,
        now,
    )?;
    let exact_edge = reg.start_session(
        target,
        EventReceipt::Start {
            source_id: "ok".into(),
        },
        now + MAX_FUTURE_SKEW_MS,
        now,
    )?;

    assert_eq!(ancient, TransitionOutcome::NoOp);
    assert_eq!(future, TransitionOutcome::NoOp);
    assert_eq!(exact_edge, TransitionOutcome::Applied);
    Ok(())
}

#[test]
fn retired_session_tombstone_blocks_restart() -> Result<(), DomainError> {
    let (mut reg, target) = started_registry("s1")?;
    let expire_at = 1_000 + SESSION_RETIRE_TTL_MS;
    let retired = reg.retire_session(
        &target,
        EventReceipt::Retire {
            generation: 1,
            source_id: "ret-1".to_string(),
        },
        expire_at,
        expire_at,
    );
    require_applied(retired, "fixture root retirement")?;

    let revived = reg.start_session(
        target,
        EventReceipt::Start {
            source_id: "st-2".to_string(),
        },
        expire_at + 1_000,
        expire_at + 1_000,
    )?;

    assert_eq!(revived, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn pruned_inclusive_watermark_rejects_equal_timestamp() -> Result<(), DomainError> {
    let (mut reg, target) = started_registry("s1")?;
    let now = PRUNE_HORIZON_MS + 5_000;
    reg.prune_before(now);

    let outcome = reg.compact_generation(
        &target,
        1,
        EventReceipt::Invalidate {
            generation: 1,
            source_id: "inv-eq".to_string(),
        },
        5_000,
        now,
    )?;

    assert_eq!(outcome, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn compact_generation_at_u64_max_returns_overflow_error() -> Result<(), DomainError> {
    let (mut reg, target) = started_registry("s1")?;
    let max_ref = target.with_generation(u64::MAX);
    reg.sessions
        .insert(target.key, SessionState::new(max_ref.clone())?);

    let result = reg.compact_generation(
        &max_ref,
        u64::MAX,
        EventReceipt::Invalidate {
            generation: u64::MAX,
            source_id: "inv-max".to_string(),
        },
        2_000,
        2_000,
    );

    assert_eq!(result, Err(DomainError::Overflow("session_generation")));
    Ok(())
}

#[test]
fn catalog_update_rejects_stale_expected_revision() {
    let v1 = catalog_with("v1", 1);
    let mut reg = SessionRegistry::new(v1.clone());
    let v2 = catalog_with("v2", 1);

    let outcome = reg.apply_catalog_updated(0, &v1, v2);

    assert_eq!(outcome, TransitionOutcome::NoOp);
}

#[test]
fn fork_creates_fresh_child_and_preserves_parent() -> Result<(), DomainError> {
    let (mut reg, parent) = started_registry("s1")?;
    let child = SessionRef::try_child(
        HarnessNamespace::Codex,
        ScopeKey::new("/repo", "wt-main"),
        "child-1",
    )?;

    let out = reg.fork_session(
        &parent,
        child.clone(),
        EventReceipt::Fork {
            generation: 1,
            child: child.key.clone(),
        },
        2_000,
        2_000,
    );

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
    let before = catalog_with("v1", 1);
    let after = catalog_with("v2", 2);
    let mut registry = SessionRegistry::new(before.clone());

    let result = registry.apply_catalog_updated(1, &before, after.clone());

    assert_eq!(
        (result, registry.catalog),
        (TransitionOutcome::Applied, after)
    );
}

#[test]
fn catalog_update_rejects_invalid_revisions_and_preimage() {
    let before = catalog_with("v1", 1);
    let wrong = catalog_with("wrong", 1);
    let max = catalog_with("v1", u64::MAX);

    assert_eq!(replacement(&before, 1, &before, 3), TransitionOutcome::NoOp);
    assert_eq!(replacement(&before, 1, &wrong, 2), TransitionOutcome::NoOp);
    assert_eq!(
        replacement(&max, u64::MAX, &max, u64::MAX),
        TransitionOutcome::NoOp
    );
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
    let (mut reg, parent) = started_registry("s1")?;
    let child = child_ref(&parent)?;
    let receipt = fork_receipt(&parent, &child);
    let forked = reg.fork_session(&parent, child.clone(), receipt.clone(), 2_000, 2_000);
    require_applied(forked, "fixture child fork")?;
    let expire_at = 2_000 + SESSION_RETIRE_TTL_MS;
    let retired = reg.retire_session(
        &child,
        EventReceipt::Retire {
            generation: 1,
            source_id: "retire-child".into(),
        },
        expire_at,
        expire_at,
    );
    require_applied(retired, "fixture child retirement")?;
    reg.prune_before(expire_at + PRUNE_HORIZON_MS + 100);

    let result = reg.fork_session(
        &parent,
        child,
        receipt,
        expire_at + PRUNE_HORIZON_MS + 200,
        expire_at + PRUNE_HORIZON_MS + 200,
    );

    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn fork_requires_child_generation_one_and_child_identity() -> Result<(), DomainError> {
    let (mut reg, parent) = started_registry("s1")?;
    let bad_gen = child_ref(&parent)?.with_generation(2);
    let wrong_kind = root_ref("wrong-kind")?;

    assert_eq!(
        reg.fork_session(
            &parent,
            bad_gen.clone(),
            fork_receipt(&parent, &bad_gen),
            2_000,
            2_000
        ),
        TransitionOutcome::NoOp
    );
    assert_eq!(
        reg.fork_session(
            &parent,
            wrong_kind.clone(),
            fork_receipt(&parent, &wrong_kind),
            2_000,
            2_000
        ),
        TransitionOutcome::NoOp
    );
    Ok(())
}

#[test]
fn compact_rejects_receipt_of_wrong_variant() -> Result<(), DomainError> {
    let (mut reg, target) = started_registry("s1")?;
    let receipt = EventReceipt::Retire {
        generation: 1,
        source_id: "incorrect".into(),
    };

    let result = reg.compact_generation(&target, 1, receipt, 2_000, 2_000);

    assert_eq!(result, Ok(TransitionOutcome::NoOp));
    Ok(())
}

#[test]
fn construction_rejects_raw_generation_zero() -> Result<(), DomainError> {
    let reference = root_ref("s1")?.with_generation(0);
    let result = SessionState::new(reference);
    assert_eq!(result, Err(DomainError::EmptyField("generation")));
    Ok(())
}

#[test]
fn fork_has_no_touch_evidence_even_when_parent_has_pending_focus() -> Result<(), DomainError> {
    use skill_issue_domain::governor::map_workspace_path;
    let (mut reg, parent) = started_registry("s1")?;
    reg.record_touch(&parent, map_workspace_path("src/lib.rs"), 1_200, 1_200);
    let child = child_ref(&parent)?;
    let receipt = fork_receipt(&parent, &child);

    let result = reg.fork_session(&parent, child.clone(), receipt, 2_000, 2_000);
    let child_focus = reg.snapshot_focus(&child, 2_001);

    assert_eq!((result, child_focus), (TransitionOutcome::Applied, None));
    Ok(())
}
