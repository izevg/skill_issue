mod admission;
mod emissions;
mod observations;
mod reentry;

use super::{compact, require_applied, setup_started_registry as setup_scoring};
use skill_issue_domain::DomainError;
use skill_issue_domain::activation::{Candidate, PolicyParams, ScoreProvenance, Tier};
use skill_issue_domain::session::{
    ActiveCatalog, BindingStatus, CatalogEntry, ScopeKey, ScoreObservation, ScoredCandidateInput,
    ScoredTurn, ScoredTurnOutcome, SessionRef, SessionRegistry, SkillKey, SkippedTurn,
    TransitionOutcome,
};

fn candidate_input(key: &SkillKey, observation: ScoreObservation) -> ScoredCandidateInput {
    ScoredCandidateInput {
        key: key.clone(),
        observation,
        candidate: Candidate {
            scope_root_id: key.scope_root_id.clone(),
            skill_id: key.skill_id.clone(),
            rel_path: format!("skills/{}/SKILL.md", key.skill_id),
            scope_priority: 10,
            name: key.skill_id.clone(),
            ema_bps: observation.ema_bps,
            raw_bps: observation.score_bps,
            score_prov: Some(ScoreProvenance::Noul),
            prev_tier: Tier::None,
            eligible_base: observation.eligible,
            workflow_only: false,
            push_emission_eligible: true,
            pinned: false,
            muted: false,
            requires: Vec::new(),
            conflicts_with: Vec::new(),
        },
    }
}

fn scored<'a>(candidates: &'a [ScoredCandidateInput], at: i64) -> ScoredTurn<'a> {
    ScoredTurn {
        catalog_revision: 1,
        candidates,
        policy: PolicyParams::default(),
        extra_footer_bytes: 0,
        explicit_reask: false,
        focus: None,
        used_strong_mask: 0,
        used_weak_mask: 0,
        topic_reset: false,
        goal_change: false,
        consume_focus: false,
        event_ts_ms: at,
        now_ms: at,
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

fn reserve_first(reg: &mut SessionRegistry, target: &SessionRef) -> Result<u64, DomainError> {
    reg.reserve_turn(target, "p1", "d1", 1_500, 1_500)
        .ok_or(DomainError::EmptyField("turn reservation"))
}

fn score_first_turn(
    reg: &mut SessionRegistry,
    target: &SessionRef,
    key: &SkillKey,
    at: i64,
) -> Result<u64, DomainError> {
    let seq = reserve_first(reg, target)?;
    let inputs = [candidate_input(key, eligible())];
    match reg.apply_turn_scored(target, "p1", seq, scored(&inputs, at)) {
        ScoredTurnOutcome::Applied(_) => Ok(seq),
        _ => Err(DomainError::EmptyField("first scored turn")),
    }
}

#[test]
fn scored_turn_counts_an_eligible_observation_suppressed_by_live_delivery_state()
-> Result<(), DomainError> {
    // Arrange
    let (mut registry, target, key) = setup_scoring()?;
    score_first_turn(&mut registry, &target, &key, 1_600)?;
    let sequence = registry
        .reserve_turn(&target, "p2", "d2", 1_700, 1_700)
        .ok_or(DomainError::EmptyField("second turn reservation"))?;
    let inputs = [candidate_input(&key, eligible())];

    // Act
    let (outcome, suppressed) = registry.apply_turn_scored_with_suppressions(
        &target,
        "p2",
        sequence,
        scored(&inputs, 1_800),
    );

    // Assert
    assert_eq!(suppressed, 1);
    assert!(matches!(outcome, ScoredTurnOutcome::Applied(decision)
        if decision.required.is_empty() && decision.optional.is_empty()));
    Ok(())
}

#[test]
fn turn_skipped_fences_older_turn_score_completion() -> Result<(), DomainError> {
    let (mut reg, target, key) = setup_scoring()?;
    let seq1 = reserve_first(&mut reg, &target)?;
    let seq2 = reg
        .reserve_turn(&target, "p2", "d2", 2_000, 2_000)
        .ok_or(DomainError::EmptyField("second turn reservation"))?;
    let skipped = reg.apply_turn_skipped(
        &target,
        SkippedTurn {
            prompt_id: "p2",
            turn_seq: seq2,
            topic_reset: false,
            event_ts_ms: 2_100,
            now_ms: 2_100,
        },
    );
    require_applied(skipped, "fixture newer turn skip")?;
    let inputs = [candidate_input(&key, eligible())];

    let stale_commit = reg.apply_turn_scored(&target, "p1", seq1, scored(&inputs, 2_200));

    assert_eq!(stale_commit, ScoredTurnOutcome::NoOp);
    Ok(())
}

#[test]
fn turn_scored_rejects_empty_or_absent_candidates() -> Result<(), DomainError> {
    let (mut reg, target, active_key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    let absent_key = SkillKey::new("global", "ghost", "v1");
    let mixed = [
        candidate_input(&active_key, eligible()),
        candidate_input(&absent_key, eligible()),
    ];

    let empty_res = reg.apply_turn_scored(&target, "p1", seq, scored(&[], 1_600));
    let absent_res = reg.apply_turn_scored(&target, "p1", seq, scored(&mixed, 1_600));

    assert_eq!(empty_res, ScoredTurnOutcome::NoOp);
    assert_eq!(absent_res, ScoredTurnOutcome::NoOp);
    Ok(())
}

#[test]
fn scored_eligible_item_returns_authoritative_committed_decision() -> Result<(), DomainError> {
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    let inputs = [candidate_input(&key, eligible())];

    let result = reg.apply_turn_scored(&target, "p1", seq, scored(&inputs, 1_800));
    let binding = &reg.sessions[&target.key].bindings[&key.slot_id()];

    assert!(matches!(
        result,
        ScoredTurnOutcome::Applied(ref d) if d.required == vec![key.clone()] && d.optional.is_empty() && !d.frame.is_empty()
    ));
    assert_eq!(binding.status, BindingStatus::Recommended);
    assert_eq!(binding.score, Some(eligible()));
    Ok(())
}

#[test]
fn compaction_rejects_replay_of_reserved_prompt_in_prior_generation() -> Result<(), DomainError> {
    let (mut reg, target, _) = setup_scoring()?;
    reserve_first(&mut reg, &target)?;
    compact(&mut reg, &target)?;

    let replay = reg.reserve_turn(&target, "p1", "d1", 1_500, 1_900);

    assert_eq!(replay, None);
    Ok(())
}

#[test]
fn scored_push_consumes_only_used_snapshot_bits_and_preserves_concurrent_touches()
-> Result<(), DomainError> {
    use skill_issue_domain::governor::map_workspace_path;
    // Arrange
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    let rust = map_workspace_path("src/lib.rs");
    reg.record_touch(&target, rust, 1_600, 1_600);
    let focus = reg
        .snapshot_focus(&target, 1_650)
        .ok_or(DomainError::EmptyField("touch snapshot"))?;
    let sql = map_workspace_path("migrations/001.sql");
    reg.record_touch(&target, sql, 1_700, 1_700);
    let inputs = [candidate_input(&key, eligible())];
    let turn = ScoredTurn {
        focus: Some(&focus),
        used_strong_mask: rust.strong | sql.strong,
        consume_focus: true,
        ..scored(&inputs, 1_800)
    };

    // Act
    let result = reg.apply_turn_scored(&target, "p1", seq, turn);
    let remaining = reg
        .snapshot_focus(&target, 1_900)
        .map(|snapshot| snapshot.strong());

    // Assert
    assert!(matches!(result, ScoredTurnOutcome::Applied(_)));
    assert_eq!(remaining, Some(sql.strong));
    Ok(())
}

#[test]
fn topic_reset_expires_unobserved_recommendations() -> Result<(), DomainError> {
    let (mut reg, target, rust_key) = setup_scoring()?;
    let sql_key = SkillKey::new("global", "sql", "v1");
    let old = reg.catalog.clone();
    let mut next = ActiveCatalog {
        revision: 2,
        ..old.clone()
    };
    next.entries.insert(
        sql_key.slot_id(),
        CatalogEntry::global(sql_key.clone(), "sha256:sql", 100, true),
    );
    require_applied(reg.apply_catalog_updated(1, &old, next), "add sql skill")?;

    let seq1 = reserve_first(&mut reg, &target)?;
    let first_inputs = [candidate_input(&rust_key, eligible())];
    let first = reg.apply_turn_scored(
        &target,
        "p1",
        seq1,
        ScoredTurn {
            catalog_revision: 2,
            ..scored(&first_inputs, 1_600)
        },
    );
    assert!(matches!(first, ScoredTurnOutcome::Applied(_)));

    let seq2 = reg
        .reserve_turn(&target, "p2", "d2", 1_700, 1_700)
        .ok_or(DomainError::EmptyField("turn 2"))?;
    let second_inputs = [candidate_input(&sql_key, eligible())];
    let second = reg.apply_turn_scored(
        &target,
        "p2",
        seq2,
        ScoredTurn {
            catalog_revision: 2,
            topic_reset: true,
            ..scored(&second_inputs, 1_800)
        },
    );

    assert!(matches!(second, ScoredTurnOutcome::Applied(_)));
    let rust_binding = &reg.sessions[&target.key].bindings[&rust_key.slot_id()];
    assert_eq!(rust_binding.status, BindingStatus::Deactivated);
    assert_eq!(rust_binding.score, None);
    assert_eq!(rust_binding.last_recommended_turn, None);
    assert!(!rust_binding.reentry_armed);
    Ok(())
}

#[test]
fn skipped_substantive_topic_reset_expires_prior_recommendations_and_score()
-> Result<(), DomainError> {
    let (mut reg, target, key) = setup_scoring()?;
    score_first_turn(&mut reg, &target, &key, 1_600)?;
    let seq2 = reg
        .reserve_turn(&target, "p2", "d2", 1_700, 1_700)
        .ok_or(DomainError::EmptyField("turn 2"))?;

    let skipped = reg.apply_turn_skipped(
        &target,
        SkippedTurn {
            prompt_id: "p2",
            turn_seq: seq2,
            topic_reset: true,
            event_ts_ms: 1_800,
            now_ms: 1_800,
        },
    );

    assert_eq!(skipped, TransitionOutcome::Applied);
    let binding = &reg.sessions[&target.key].bindings[&key.slot_id()];
    assert_eq!(binding.status, BindingStatus::Deactivated);
    assert_eq!(binding.score, None);
    assert_eq!(binding.last_recommended_turn, None);
    assert!(!binding.reentry_armed);
    Ok(())
}

#[test]
fn catalog_change_preserves_applied_floor_and_invalidates_shadowed_winner()
-> Result<(), DomainError> {
    let (mut reg, target, key) = setup_scoring()?;
    let seq = score_first_turn(&mut reg, &target, &key, 1_800)?;
    let old = reg.catalog.clone();
    let mut new = ActiveCatalog {
        revision: 2,
        ..old.clone()
    };
    let proj_key = SkillKey::new("project:repo", "rust", "v2");
    new.entries.insert(
        proj_key.slot_id(),
        CatalogEntry {
            key: proj_key,
            digest: "sha256:proj".into(),
            bytes: 120,
            available: true,
            scope_priority: 100,
            project_key: Some("/repo".into()),
            rel_path: "skills/rust/SKILL.md".into(),
        },
    );

    let outcome = reg.apply_catalog_updated(1, &old, new);
    let binding = &reg.sessions[&target.key].bindings[&key.slot_id()];

    assert_eq!(outcome, TransitionOutcome::Applied);
    assert_eq!(binding.status, BindingStatus::Deactivated);
    assert_eq!(binding.applied_seq_floor, seq);
    Ok(())
}

#[test]
fn compaction_clears_focus_and_reservation_replay_cannot_cross_worktrees() -> Result<(), DomainError>
{
    use skill_issue_domain::governor::map_workspace_path;
    let (mut reg, target, _) = setup_scoring()?;
    reserve_first(&mut reg, &target)?;
    reg.record_touch(&target, map_workspace_path("src/lib.rs"), 1_600, 1_600);
    let other_scope = SessionRef {
        scope: ScopeKey::new("/repo", "wt-other"),
        ..target.clone()
    };
    let cross_wt = reg.reserve_turn(&other_scope, "p1", "d1", 1_500, 1_700);
    let current = compact(&mut reg, &target)?;
    let focus = reg.snapshot_focus(&current, 1_900);

    assert_eq!((cross_wt, focus), (None, None));
    Ok(())
}

#[test]
fn replaced_focus_window_is_not_consumed_by_an_older_snapshot() -> Result<(), DomainError> {
    use skill_issue_domain::governor::{TOUCH_WINDOW_MS, map_workspace_path};
    let (mut reg, target, key) = setup_scoring()?;
    let seq = reserve_first(&mut reg, &target)?;
    let rust = map_workspace_path("src/lib.rs");
    reg.record_touch(&target, rust, 1_600, 1_600);
    let focus = reg
        .snapshot_focus(&target, 1_650)
        .ok_or(DomainError::EmptyField("touch snapshot"))?;
    let replacement_ms = 1_600 + TOUCH_WINDOW_MS;
    let replacement_i64 =
        i64::try_from(replacement_ms).map_err(|_| DomainError::Overflow("test clock"))?;
    reg.record_touch(&target, rust, replacement_ms, replacement_i64);
    let inputs = [candidate_input(&key, eligible())];
    let turn = ScoredTurn {
        focus: Some(&focus),
        used_strong_mask: rust.strong,
        consume_focus: true,
        ..scored(&inputs, replacement_i64)
    };

    let result = reg.apply_turn_scored(&target, "p1", seq, turn);
    let remaining = reg
        .snapshot_focus(&target, replacement_ms)
        .map(|snapshot| snapshot.strong());

    assert!(matches!(result, ScoredTurnOutcome::Applied(_)));
    assert_eq!(remaining, Some(rust.strong));
    Ok(())
}
