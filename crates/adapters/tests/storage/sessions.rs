use std::{fs, path::Path};

#[path = "sessions/catalog.rs"]
mod catalog;
#[path = "sessions/lifecycle.rs"]
mod lifecycle;

use skill_issue_adapters::{library_fs::ContainedLibraryFs, sqlite_store::SqliteStore};
use skill_issue_application::{
    library::index::{IndexDeps, index_library},
    ports::{
        IndexedSkillRecord, LifecycleCommitOutcome, LifecycleTransition, LoadStageCommit,
        LoadStageOutcome, LoadTerminalCommit, NativeReadCommit, RootKind, ScopedSkillRoot,
        SessionEventMeta, StateStorePort,
    },
};
use skill_issue_domain::{
    governor::read_guard::{
        NativeOrigin, NativePromotionInput, ReadClass, Visibility, verify_native_promotion,
    },
    session::{
        BindingStatus, DeliveryChannel, PendingSlot, SessionRef, TerminalPayload, TransitionOutcome,
    },
};

use super::{TestResult, database, session, start};

#[test]
fn scoring_consumes_the_original_focus_and_preserves_newer_touches() -> TestResult {
    use skill_issue_application::ports::{FenceResult, ReservePromptRequest, ScoredTurnCommit};
    use skill_issue_domain::governor::TouchSet;

    // Arrange
    let (_dir, store) = database()?;
    let session = session()?;
    start(&store, &session)?;
    store.record_workspace_touch(&session, "old-window", TouchSet { strong: 8, weak: 0 }, 10)?;
    let onset = 300_010;
    store.record_workspace_touch(
        &session,
        "first-read",
        TouchSet { strong: 1, weak: 0 },
        onset,
    )?;
    let snapshot = store
        .load_session_snapshot(&session, onset + 1)?
        .ok_or("Missing session")?;
    let prompt = ReservePromptRequest {
        session: session.clone(),
        prompt_id: "prompt".into(),
        request_digest: "prompt-digest".into(),
        event_ts_ms: i64::try_from(onset + 2)?,
        substantive: true,
        reset_pending: false,
        owner_token: "turn-owner".into(),
    };
    store.reserve_and_claim_prompt(&prompt)?;
    let resumed = SqliteStore::open(store.path())?;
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
        owner_token: prompt.owner_token,
        catalog_revision: 0,
        policy_revision: 1,
        endpoint_key: "judge".into(),
        observations: Vec::new(),
        final_list: Vec::new(),
        focus: snapshot.focus,
        consume_focus: true,
        reset_covered: false,
        required_exit_bps: 5_000,
        event_ts_ms: prompt.event_ts_ms,
        new_anchor: None,
        invalidate_anchor: false,
        reset_pending: false,
    };
    // Act
    let result = resumed.commit_scored_turn(&commit)?;
    let after = store
        .load_session_snapshot(&session, onset + 4)?
        .ok_or("Missing committed session")?;
    // Assert
    assert_eq!(result, FenceResult::Accepted(()));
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
    })
}

fn index(store: &SqliteStore, dir: &Path, roots: &[ScopedSkillRoot]) -> TestResult {
    let fs = ContainedLibraryFs::new(roots.iter().cloned(), dir.join("backups"))?;
    index_library(&IndexDeps { store, fs: &fs }, roots)?;
    Ok(())
}

#[test]
fn database_opens_real_wal_and_fts5() -> TestResult {
    // Arrange
    let (_directory, store) = database()?;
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
fn fts5_returns_only_the_scoped_winner_with_bm25_evidence() -> TestResult {
    // Arrange
    let (dir, store) = database()?;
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
    let (_directory, store) = database()?;
    let session = session()?;
    start(&store, &session)?;
    let retire = LifecycleTransition::Retire(SessionEventMeta {
        session: session.clone(),
        source_id: "session-end".into(),
        event_ts_ms: 20,
    });
    store.apply_lifecycle(&retire)?;
    let reopened = SqliteStore::open(store.path())?;
    let restart = LifecycleTransition::Start(SessionEventMeta {
        session: session.clone(),
        source_id: "another-start".into(),
        event_ts_ms: 30,
    });
    // Act
    let replay = reopened.apply_lifecycle(&retire)?;
    let attempt = reopened.apply_lifecycle(&restart)?;
    let live = reopened.load_session_snapshot(&session, 31)?;
    // Assert
    assert_eq!(replay, LifecycleCommitOutcome::CommittedReplay);
    assert_eq!(attempt, LifecycleCommitOutcome::Rejected);
    assert_eq!(live, None);
    Ok(())
}

#[test]
fn idle_session_pruning_creates_a_permanent_tombstone() -> TestResult {
    // Arrange
    let (_directory, store) = database()?;
    let session = session()?;
    start(&store, &session)?;
    let at = 1 + 30 * 86_400_000;
    let restart = LifecycleTransition::Start(SessionEventMeta {
        session,
        source_id: "late-start".into(),
        event_ts_ms: at + 1,
    });
    // Act
    let pruned = store.prune_sessions(at)?;
    let replay = store.apply_lifecycle(&restart)?;
    // Assert
    assert_eq!(pruned, 1);
    assert_eq!(replay, LifecycleCommitOutcome::Rejected);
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

fn stage(root: ScopedSkillRoot, target: SessionRef, row: &IndexedSkillRecord) -> LoadStageCommit {
    LoadStageCommit {
        session: target.clone(),
        key: row.key.clone(),
        root,
        rel_path: row.rel_path.clone(),
        resources: row.resources.clone(),
        event_ts_ms: 5,
        slot: PendingSlot {
            invocation_id: 42,
            channel: DeliveryChannel::Mcp,
            version_hash: row.key.version_hash.clone(),
            generation: target.generation,
            expected_bytes: row.bytes,
            expected_digest: row.digest.clone(),
            deadline_ms: 50,
            whole_file: true,
            tool_id: None,
        },
    }
}

#[test]
fn load_delivery_requires_a_correlated_terminal_report_committed_to_disk() -> TestResult {
    // Arrange
    let (dir, store) = database()?;
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let initial = store.stage_load_request(&stage(root, target.clone(), &row))?;
    let commit = LoadTerminalCommit {
        session: target.clone(),
        key: row.key,
        invocation_id: 42,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::FullSuccess {
            digest: row.digest,
            bytes: row.bytes,
            receipt_ts_ms: 6,
            whole_untransformed: true,
        },
        native_witness: None,
        event_ts_ms: 7,
    };
    let reopened = SqliteStore::open(store.path())?;
    // Act
    let result = reopened.apply_load_terminal_report(&commit)?;
    let snap = store
        .load_session_snapshot(&target, 8)?
        .ok_or("Missing session snapshot")?;
    // Assert
    assert_eq!(initial, LoadStageOutcome::Staged);
    assert_eq!(result, TransitionOutcome::Applied);
    assert_eq!(snap.bindings[0].status, BindingStatus::Delivered);
    assert_eq!(snap.bindings[0].delivered_via, Some(DeliveryChannel::Mcp));
    Ok(())
}

#[test]
fn stage_rejects_a_digest_that_changed_after_reading_the_catalog() -> TestResult {
    // Arrange
    let (dir, store) = database()?;
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let mut candidate = stage(root, target, &row);
    candidate.slot.expected_digest = "inconsistent".into();
    // Act
    let result = store.stage_load_request(&candidate)?;
    // Assert
    assert_eq!(result, LoadStageOutcome::CatalogMismatch);
    Ok(())
}

#[test]
fn proof_carrying_native_read_records_delivery_for_the_live_scope() -> TestResult {
    // Arrange
    let (dir, store) = database()?;
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let path = Path::new(&root.root_path).join(&row.rel_path);
    let path = path.to_str().ok_or("Non-UTF-8 fixture path")?;
    let witness = verify_native_promotion(&NativePromotionInput {
        syntax: ReadClass::FullReadCandidate(path),
        origin: NativeOrigin::Unsolicited,
        pending_origin_retained: false,
        pending_slot_matches: false,
        canonical_path: path,
        expected_path: path,
        file_handle: 88,
        expected_handle: 88,
        root_id: &root.scope_root_id,
        expected_root_id: &root.scope_root_id,
        catalog_version: &row.key.version_hash,
        expected_catalog_version: &row.key.version_hash,
        utf8_bytes: row.bytes,
        expected_utf8_bytes: row.bytes,
        digest: &row.digest,
        expected_digest: &row.digest,
        visible: Visibility::Complete,
        session: &target,
        scoped_skill_key: &row.key,
        receipt_ts_ms: 5,
        tool_id: "native-tool",
    })
    .ok_or("Expected a verified native receipt")?;
    let report = NativeReadCommit {
        session: target.clone(),
        key: row.key,
        witness,
        receipt_ts_ms: 5,
        event_ts_ms: 7,
    };
    // Act
    let applied = store.apply_native_read_event(&report)?;
    let snapshot = store
        .load_session_snapshot(&target, 8)?
        .ok_or("Missing session")?;
    // Assert
    assert_eq!(applied, TransitionOutcome::Applied);
    assert_eq!(snapshot.bindings[0].status, BindingStatus::Delivered);
    assert_eq!(
        snapshot.bindings[0].delivered_via,
        Some(DeliveryChannel::Native)
    );
    Ok(())
}
