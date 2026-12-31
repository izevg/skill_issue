use std::{fs, path::Path};

#[path = "sessions/catalog.rs"]
mod catalog;
#[path = "sessions/delivery.rs"]
mod delivery;
#[path = "sessions/lifecycle.rs"]
mod lifecycle;
#[path = "sessions/migrations.rs"]
mod migrations;

use skill_issue_adapters::{library_fs::ContainedLibraryFs, sqlite_store::SqliteStore};
use skill_issue_application::{
    library::index::{IndexDeps, index_library},
    ports::{
        ClaimPromptOwnerRequest, FenceResult, IndexedSkillRecord, LifecycleCommitOutcome,
        LifecycleTransition, PromptOwnerOutcome, ReservePromptRequest, RootKind, ScopedSkillRoot,
        ScoredTurnCommit, SessionEventMeta, StateStorePort,
    },
};
use skill_issue_domain::{
    activation::{Candidate, PolicyParams, ScoreProvenance, Tier},
    governor::TouchSet,
    session::{SESSION_RETIRE_TTL_MS, ScoreObservation, ScoredCandidateInput, SessionRef},
};

use super::{TestResult, database, session, start};

fn scored_candidate(row: &IndexedSkillRecord) -> ScoredCandidateInput {
    ScoredCandidateInput {
        key: row.key.clone(),
        observation: ScoreObservation {
            score_bps: 8_000,
            ema_bps: 8_000,
            tier: Tier::Required,
            eligible: true,
        },
        candidate: Candidate {
            scope_root_id: row.key.scope_root_id.clone(),
            skill_id: row.key.skill_id.clone(),
            rel_path: row.rel_path.clone(),
            scope_priority: row.scope_priority,
            name: row.name.clone(),
            ema_bps: 8_000,
            raw_bps: 8_000,
            score_prov: Some(ScoreProvenance::Noul),
            prev_tier: Tier::None,
            eligible_base: true,
            workflow_only: false,
            push_emission_eligible: true,
            pinned: false,
            muted: false,
            requires: Vec::new(),
            conflicts_with: Vec::new(),
        },
    }
}

fn reserve_and_claim_turn(
    store: &SqliteStore,
    session: &SessionRef,
    at_ms: i64,
) -> TestResult<ReservePromptRequest> {
    let prompt = ReservePromptRequest {
        session: session.clone(),
        prompt_id: "prompt".into(),
        host_turn_id: None,
        request_digest: "prompt-digest".into(),
        event_ts_ms: at_ms,
        substantive: true,
        reset_pending: false,
        owner_token: "turn-owner".into(),
    };
    store.reserve_and_claim_prompt(&prompt)?;
    let claimed = store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: session.clone(),
        prompt_id: prompt.prompt_id.clone(),
        turn_seq: 1,
        catalog_revision: 1,
        owner_token: prompt.owner_token.clone(),
        owner_lease_ms: 5_000,
        substantive: true,
        reset_pending: false,
        event_ts_ms: at_ms,
    })?;
    if claimed != PromptOwnerOutcome::Claimed {
        return Err(format!("Expected Claimed, got {claimed:?}").into());
    }
    Ok(prompt)
}

#[test]
fn scoring_consumes_the_original_focus_and_preserves_newer_touches() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    let (_root, session, row) = indexed_session(&store, dir.path())?;
    store.record_workspace_touch(&session, "old-window", TouchSet { strong: 8, weak: 0 }, 10)?;
    let onset = 300_010;
    clock.set(onset);
    store.record_workspace_touch(
        &session,
        "first-read",
        TouchSet { strong: 1, weak: 0 },
        onset,
    )?;
    clock.set(onset + 1);
    let snapshot = store
        .load_session_snapshot(&session, onset + 1)?
        .ok_or("Missing session")?;
    clock.set(onset + 2);
    let prompt = reserve_and_claim_turn(&store, &session, i64::try_from(onset + 2)?)?;
    clock.set(onset + 3);
    let resumed = SqliteStore::open_with_clock(store.path(), clock.clone())?;
    resumed.record_workspace_touch(
        &session,
        "later-read",
        TouchSet { strong: 2, weak: 4 },
        onset + 3,
    )?;
    let commit = ScoredTurnCommit {
        session: session.clone(),
        prompt_id: prompt.prompt_id,
        turn_seq: 1,
        owner_token: Some(prompt.owner_token),
        catalog_revision: 1,
        policy_revision: 1,
        endpoint_key: "judge".into(),
        candidates: vec![scored_candidate(&row)],
        policy: PolicyParams::default(),
        extra_footer_bytes: 0,
        explicit_reask: false,
        focus: snapshot.focus,
        used_strong_mask: 1,
        used_weak_mask: 0,
        consume_focus: true,
        topic_reset: false,
        goal_change: false,
        event_ts_ms: prompt.event_ts_ms,
        new_anchor: None,
        invalidate_anchor: false,
        reset_pending: false,
    };
    // Act
    let result = resumed.commit_scored_turn(&commit)?;
    clock.set(onset + 4);
    let after = store
        .load_session_snapshot(&session, onset + 4)?
        .ok_or("Missing committed session")?;
    // Assert
    assert!(matches!(result, FenceResult::Accepted(_)));
    assert_eq!(after.focus.map(|focus| focus.strong()), Some(2));
    assert_eq!(after.weak_touch_mask, 4);
    assert!(after.has_material_delta);
    Ok(())
}

fn scoped_root(
    dir: &Path,
    kind: RootKind,
    name: &str,
    priority: u16,
    project: Option<&str>,
) -> TestResult<ScopedSkillRoot> {
    let root = dir.join(name);
    fs::create_dir_all(root.join("format"))?;
    let text = format!(
        "---\nname: format\ndescription: {name} spreadsheet formatting\nkeywords: [spreadsheet]\n---\nA shared skill\n"
    );
    fs::write(root.join("format/SKILL.md"), text)?;
    Ok(ScopedSkillRoot {
        scope_root_id: name.into(),
        scope_kind: kind,
        project_key: project.map(str::to_owned),
        priority,
        root_path: root.to_str().ok_or("Non-UTF-8 fixture path")?.into(),
        portable_namespace: (kind == RootKind::Global).then(|| "global".into()),
    })
}

fn index(store: &SqliteStore, dir: &Path, roots: &[ScopedSkillRoot]) -> TestResult {
    let fs = ContainedLibraryFs::new(roots.iter().cloned(), dir.join("backups"))?;
    index_library(&IndexDeps { store, fs: &fs }, roots)?;
    Ok(())
}

fn indexed_session(
    store: &SqliteStore,
    dir: &Path,
) -> TestResult<(ScopedSkillRoot, SessionRef, IndexedSkillRecord)> {
    let target = session()?;
    let root = scoped_root(dir, RootKind::Global, "global", 10, None)?;
    index(store, dir, std::slice::from_ref(&root))?;
    start(store, &target)?;
    let record = store
        .load_skill_record("/project", "format")?
        .ok_or("Expected indexed skill")?;
    Ok((root, target, record))
}

#[test]
fn database_opens_real_wal_and_fts5() -> TestResult {
    // Arrange
    let (_directory, store, _clock) = database()?;
    // Act
    let health = store.health_check()?;
    let external = rusqlite::Connection::open(store.path())?;
    let mode: String = external.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    // Assert
    assert!(health.wal_and_fts_ok);
    assert_eq!(mode, "wal");
    assert_eq!(health.catalog_revision, 0);
    Ok(())
}

#[test]
fn opening_a_store_creates_its_parent_directories() -> TestResult {
    // Arrange
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("state/profiles/state.db");
    let clock = crate::TestClock::new(1);

    // Act
    let store = SqliteStore::open_with_clock(&path, clock)?;
    let debug = format!("{store:?}");
    let health = store.health_check()?;

    // Assert
    assert!(health.wal_and_fts_ok);
    assert!(path.is_file());
    assert!(debug.contains("SqliteStore") && debug.contains("state.db"));
    Ok(())
}

#[test]
fn fts5_returns_only_the_scoped_winner_with_bm25_evidence() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let roots = [
        scoped_root(dir.path(), RootKind::Global, "global", 10, None)?,
        scoped_root(dir.path(), RootKind::Extra, "extra", 50, None)?,
        scoped_root(
            dir.path(),
            RootKind::Project,
            "project",
            100,
            Some("/project"),
        )?,
    ];
    index(&store, dir.path(), &roots)?;
    // Act
    let project = store.query_lexical_candidates("/project", "spreadsheet")?;
    let elsewhere = store.query_lexical_candidates("/elsewhere", "spreadsheet")?;
    // Assert
    assert_eq!(project.len(), 1);
    assert_eq!(elsewhere.len(), 1);
    assert_eq!(project[0].record.key.scope_root_id, "project");
    assert_eq!(elsewhere[0].record.key.scope_root_id, "extra");
    assert!(project[0].evidence.bm25 < 0.0);
    assert!(project[0].evidence.project_scope_match);
    Ok(())
}

#[test]
fn retired_session_cannot_be_revived_after_reopening_the_database() -> TestResult {
    // Arrange
    let (_directory, store, clock) = database()?;
    clock.set(1_000);
    let session = session()?;
    start(&store, &session)?;
    let expire_at = 1_000 + SESSION_RETIRE_TTL_MS;
    clock.set(u64::try_from(expire_at)?);
    let retire = LifecycleTransition::Retire(SessionEventMeta {
        session: session.clone(),
        source_id: "session-end".into(),
        event_ts_ms: expire_at,
    });
    let retired = store.apply_lifecycle(&retire)?;
    let reopened = SqliteStore::open_with_clock(store.path(), clock.clone())?;
    clock.set(u64::try_from(expire_at + 10)?);
    let restart = LifecycleTransition::Start(SessionEventMeta {
        session: session.clone(),
        source_id: "another-start".into(),
        event_ts_ms: expire_at + 10,
    });
    // Act
    let replay = reopened.apply_lifecycle(&retire)?;
    let attempt = reopened.apply_lifecycle(&restart)?;
    let live = reopened.load_session_snapshot(&session, u64::try_from(expire_at + 11)?)?;
    // Assert
    assert_eq!(retired, LifecycleCommitOutcome::Applied);
    assert_eq!(replay, LifecycleCommitOutcome::CommittedReplay);
    assert_eq!(attempt, LifecycleCommitOutcome::Rejected);
    assert_eq!(live, None);
    Ok(())
}

#[test]
fn idle_session_pruning_creates_a_permanent_tombstone() -> TestResult {
    // Arrange
    let (_directory, store, clock) = database()?;
    clock.set(100);
    let session = session()?;
    start(&store, &session)?;
    let at = 100 + SESSION_RETIRE_TTL_MS;
    clock.set(u64::try_from(at)?);
    let restart = LifecycleTransition::Start(SessionEventMeta {
        session,
        source_id: "late-start".into(),
        event_ts_ms: at + 1,
    });
    // Act
    let pruned = store.prune_sessions()?;
    clock.set(u64::try_from(at + 1)?);
    let replay = store.apply_lifecycle(&restart)?;
    // Assert
    assert_eq!(pruned, 1);
    assert_eq!(replay, LifecycleCommitOutcome::Rejected);
    Ok(())
}
