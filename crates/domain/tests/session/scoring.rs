use super::{compact, require_applied};
use skill_issue_domain::DomainError;
use skill_issue_domain::activation::Tier;
use skill_issue_domain::session::{
    ActiveCatalog, BindingStatus, CatalogEntry, EventReceipt, HarnessNamespace, ScopeKey,
    ScoreObservation, ScoredTurn, SessionRef, SessionRegistry, SkillKey, TransitionOutcome,
};

fn scored<'a>(
    observations: &'a [(SkillKey, ScoreObservation)],
    final_list: &'a [(SkillKey, bool)],
) -> ScoredTurn<'a> {
    ScoredTurn {
        catalog_revision: 1,
        observations,
        final_list,
        focus: None,
        reset_covered: false,
        required_exit_bps: 5_000,
    }
}

fn eligible() -> ScoreObservation {
    ScoreObservation {
        score_bps: 8_000,
        ema_bps: 8_000,
        tier: Tier::Required,
        eligible: true,
    }
}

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

#[test]
fn turn_skipped_fences_older_turn_score_completion() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_scoring()?;
    let seq1 = reg.reserve_turn(&target, "p1", "d1", 1_500).unwrap_or(0);
    let seq2 = reg.reserve_turn(&target, "p2", "d2", 2_000).unwrap_or(0);
    reg.apply_turn_skipped(&target, "p2", seq2, 2_100);

    // Act
    let stale_commit = reg.apply_turn_scored(
        &target,
        "p1",
        seq1,
        scored(&[(key.clone(), eligible())], &[(key, false)]),
        2_200,
    );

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
        scored(
            &[(active_key.clone(), eligible())],
            &[(active_key.clone(), false), (absent_key.clone(), false)],
        ),
        1_600,
    );

    // Assert
    assert_eq!(outcome, TransitionOutcome::Applied);
    assert!(
        reg.sessions
            .get(&target.key)
            .is_some_and(|s| !s.bindings.contains_key(&absent_key.slot_id()))
    );
    Ok(())
}

fn reserve_first(reg: &mut SessionRegistry, target: &SessionRef) -> Result<u64, DomainError> {
    reg.reserve_turn(target, "p1", "d1", 1_500)
        .ok_or(DomainError::EmptyField("turn reservation"))
}

#[test]
fn scoring_rejects_completion_after_catalog_advance_even_for_same_winner() -> Result<(), DomainError>
{
    // Arrange
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    let preimage = reg.catalog.clone();
    let next = ActiveCatalog {
        revision: 2,
        ..preimage.clone()
    };
    let changed = reg.apply_catalog_updated(1, &preimage, next);
    require_applied(changed, "fixture catalog update")?;
    let observations = [(key.clone(), eligible())];
    let final_list = [(key, false)];
    let turn = ScoredTurn {
        catalog_revision: 2,
        ..scored(&observations, &final_list)
    };

    // Act
    let result = reg.apply_turn_scored(&target, "p1", seq, turn, 1_800);

    // Assert
    assert_eq!(result, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn scoring_records_eligible_observation_before_any_recommendation() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    let observations = [(key.clone(), eligible())];

    // Act
    reg.apply_turn_scored(&target, "p1", seq, scored(&observations, &[]), 1_800);
    let binding = &reg.sessions[&target.key].bindings[&key.slot_id()];

    // Assert
    assert_eq!(
        (binding.status.clone(), binding.score),
        (BindingStatus::Eligible, Some(eligible()))
    );
    Ok(())
}

#[test]
fn scoring_never_promotes_a_final_list_item_without_observation() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;

    // Act
    reg.apply_turn_scored(&target, "p1", seq, scored(&[], &[(key, false)]), 1_800);
    let count = reg.sessions[&target.key].bindings.len();

    // Assert
    assert_eq!(count, 0);
    Ok(())
}

#[test]
fn compaction_rejects_replay_of_reserved_prompt_in_prior_generation() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, _) = setup_scoring()?;
    reserve_first(&mut reg, &target)?;
    compact(&mut reg, &target)?;

    // Act
    let replay = reg.reserve_turn(&target, "p1", "d1", 1_500);

    // Assert
    assert_eq!(replay, None);
    Ok(())
}

#[test]
fn scored_push_consumes_only_snapshot_bits_from_the_live_focus() -> Result<(), DomainError> {
    // Arrange
    use skill_issue_domain::governor::map_workspace_path;
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    reg.record_touch(&target, map_workspace_path("src/lib.rs"), 1_600);
    let focus = reg
        .snapshot_focus(&target, 1_650)
        .ok_or(DomainError::EmptyField("touch snapshot"))?;
    let sql = map_workspace_path("migrations/001.sql");
    reg.record_touch(&target, sql, 1_700);
    let observations = [(key, eligible())];
    let turn = ScoredTurn {
        focus: Some(&focus),
        ..scored(&observations, &[])
    };

    // Act
    let result = reg.apply_turn_scored(&target, "p1", seq, turn, 1_800);
    let remaining = reg
        .snapshot_focus(&target, 1_900)
        .map(|snapshot| snapshot.strong());

    // Assert
    assert_eq!(
        (result, remaining),
        (TransitionOutcome::Applied, Some(sql.strong))
    );
    Ok(())
}

#[test]
fn catalog_change_preserves_the_affected_bindings_applied_score_floor() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    let observations = [(key.clone(), eligible())];
    reg.apply_turn_scored(&target, "p1", seq, scored(&observations, &[]), 1_800);
    let old = reg.catalog.clone();
    let mut new = ActiveCatalog {
        revision: 2,
        ..old.clone()
    };
    new.entries
        .get_mut(&key.slot_id())
        .ok_or(DomainError::EmptyField("catalog entry"))?
        .available = false;

    // Act
    let outcome = reg.apply_catalog_updated(1, &old, new);
    let floor = reg.sessions[&target.key]
        .bindings
        .get(&key.slot_id())
        .map(|binding| binding.applied_seq_floor);

    // Assert
    assert_eq!((outcome, floor), (TransitionOutcome::Applied, Some(seq)));
    Ok(())
}

#[test]
fn scored_eligible_final_item_is_recommended() -> Result<(), DomainError> {
    // Arrange
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    let observations = [(key.clone(), eligible())];
    let final_list = [(key.clone(), false)];

    // Act
    reg.apply_turn_scored(
        &target,
        "p1",
        seq,
        scored(&observations, &final_list),
        1_800,
    );
    let status = reg.sessions[&target.key]
        .bindings
        .get(&key.slot_id())
        .map(|entry| &entry.status);

    // Assert
    assert_eq!(status, Some(&BindingStatus::Recommended));
    Ok(())
}

#[test]
fn compaction_clears_focus_for_the_new_generation() -> Result<(), DomainError> {
    // Arrange
    use skill_issue_domain::governor::map_workspace_path;
    let (mut reg, target, _) = setup_scoring()?;
    reg.record_touch(&target, map_workspace_path("src/lib.rs"), 1_600);

    // Act
    let current = compact(&mut reg, &target)?;
    let focus = reg.snapshot_focus(&current, 1_900);

    // Assert
    assert_eq!(focus, None);
    Ok(())
}

#[test]
fn reservation_replay_cannot_cross_worktrees() -> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, _) = setup_scoring()?;
    reserve_first(&mut registry, &target)?;
    let other_scope = SessionRef {
        scope: ScopeKey::new("/repo", "wt-other"),
        ..target
    };

    // Act
    let result = registry.reserve_turn(&other_scope, "p1", "d1", 1_500);

    // Assert
    assert_eq!(result, None);
    Ok(())
}

#[test]
fn replaced_focus_window_is_not_consumed_by_an_older_snapshot() -> Result<(), DomainError> {
    // Arrange
    use skill_issue_domain::governor::{TOUCH_WINDOW_MS, map_workspace_path};
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    let rust = map_workspace_path("src/lib.rs");
    reg.record_touch(&target, rust, 1_600);
    let focus = reg
        .snapshot_focus(&target, 1_650)
        .ok_or(DomainError::EmptyField("touch snapshot"))?;
    let replacement_ms = 1_600 + TOUCH_WINDOW_MS;
    reg.record_touch(&target, rust, replacement_ms);
    let observations = [(key, eligible())];
    let turn = ScoredTurn {
        focus: Some(&focus),
        ..scored(&observations, &[])
    };

    // Act
    reg.apply_turn_scored(
        &target,
        "p1",
        seq,
        turn,
        i64::try_from(replacement_ms).map_err(|_| DomainError::Overflow("test clock"))?,
    );
    let remaining = reg
        .snapshot_focus(&target, replacement_ms)
        .map(|snapshot| snapshot.strong());

    // Assert
    assert_eq!(remaining, Some(rust.strong));
    Ok(())
}
