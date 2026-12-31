#[path = "delivery/replay.rs"]
mod replay;
use std::path::Path;

use skill_issue_adapters::sqlite_store::{SqliteStore, session_primary_key};
use skill_issue_application::ports::{
    IndexedSkillRecord, LifecycleTransition, LoadStageCommit, LoadStageOutcome, LoadTerminalCommit,
    NativeReadCommit, ResourceEntry, ScopedSkillRoot, SessionEventMeta, StateStorePort,
};
use skill_issue_domain::{
    governor::read_guard::{
        NativeOrigin, NativePromotionInput, ReadClass, Visibility, verify_native_promotion,
    },
    session::{
        BindingStatus, DeliveryChannel, PendingSlot, SessionRef, TerminalPayload, TransitionOutcome,
    },
};

use super::{TestResult, database, indexed_session};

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
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    // Act
    let initial = store.stage_load_request(&stage(root, target.clone(), &row))?;
    clock.set(7);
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
        mcp_tool_id: None,
        native_witness: None,
        event_ts_ms: 7,
    };
    let reopened = SqliteStore::open_with_clock(store.path(), clock.clone())?;
    let result = reopened.apply_load_terminal_report(&commit)?;
    clock.set(8);
    let snap = store
        .load_session_snapshot(&target, 8)?
        .ok_or("Missing session snapshot")?;
    let ui = store.read_ui_snapshot()?;
    let projected = &ui.session_summaries[&session_primary_key(&target.key)];
    // Assert
    assert_eq!(initial, LoadStageOutcome::Staged);
    assert_eq!(result, TransitionOutcome::Applied);
    assert_eq!(snap.bindings[0].status, BindingStatus::Delivered);
    assert_eq!(snap.bindings[0].delivered_via, Some(DeliveryChannel::Mcp));
    assert_eq!(projected.delivered_count, 1);
    assert_eq!(projected.last_event_at_ms, Some(7));
    Ok(())
}

#[test]
fn snapshot_delivery_summaries_follow_parent_and_child_independently() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(1);
    let (root, parent, row) = indexed_session(&store, dir.path())?;
    let child = SessionRef::try_child(parent.key.harness.clone(), parent.scope.clone(), "child")?;
    let parent_pk = session_primary_key(&parent.key);
    let child_pk = session_primary_key(&child.key);
    let fork = LifecycleTransition::Fork {
        parent: parent.clone(),
        child: child.clone(),
        event_ts_ms: 2,
    };
    let load = stage(root, child.clone(), &row);
    let partial = LoadTerminalCommit {
        session: child.clone(),
        key: row.key.clone(),
        invocation_id: 42,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::Partial {
            reason: "section requested".into(),
        },
        mcp_tool_id: None,
        native_witness: None,
        event_ts_ms: 6,
    };
    let compact = LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: child,
            source_id: "compact".into(),
            event_ts_ms: 7,
        },
        expected_gen: 1,
    };

    // Act
    clock.set(2);
    store.apply_lifecycle(&fork)?;
    clock.set(5);
    store.stage_load_request(&load)?;
    let pending = store.read_ui_snapshot()?;
    clock.set(6);
    store.apply_load_terminal_report(&partial)?;
    let terminal = store.read_ui_snapshot()?;
    clock.set(7);
    store.apply_lifecycle(&compact)?;
    let compacted = store.read_ui_snapshot()?;
    let parent = &compacted.session_summaries[&parent_pk];
    let child = &compacted.session_summaries[&child_pk];
    let loading = &pending.session_summaries[&child_pk];

    // Assert
    assert_eq!(parent.active_phase, "idle");
    assert_eq!(parent.deactivated_count, 0);
    assert_eq!(parent.last_event_at_ms, Some(1));
    assert_eq!(child.parent_session_pk.as_deref(), Some(parent_pk.as_str()));
    assert_eq!(loading.active_phase, "loading");
    assert_eq!(loading.load_requested_count, 1);
    assert_eq!(loading.last_event_at_ms, Some(5));
    assert_eq!(terminal.session_summaries[&child_pk].unknown_count, 1);
    assert_eq!(child.active_phase, "idle");
    assert_eq!(child.deactivated_count, 1);
    assert_eq!(child.updated_at_ms, 7);
    assert_eq!(child.last_event_at_ms, Some(7));
    assert_eq!(
        (
            child.recommended_count,
            child.delivered_count,
            child.unknown_count
        ),
        (0, 0, 0)
    );
    Ok(())
}

#[test]
fn stage_rejects_mismatched_digest_rel_path_resources_or_root_descriptor() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let mut bad_digest = stage(root.clone(), target.clone(), &row);
    bad_digest.slot.expected_digest = "inconsistent".into();

    let mut bad_rel_path = stage(root.clone(), target.clone(), &row);
    bad_rel_path.rel_path = "other/SKILL.md".into();

    let mut bad_resources = stage(root.clone(), target.clone(), &row);
    bad_resources.resources = vec![ResourceEntry {
        rel_path: "references/extra.md".into(),
        kind: "reference".into(),
        sha256: "0".repeat(64),
        bytes: 12,
    }];

    let mut bad_root = stage(root, target.clone(), &row);
    bad_root.root.root_path = "/different/root".into();

    // Act
    let results = [
        store.stage_load_request(&bad_digest)?,
        store.stage_load_request(&bad_rel_path)?,
        store.stage_load_request(&bad_resources)?,
        store.stage_load_request(&bad_root)?,
    ];
    let reopened = SqliteStore::open_with_clock(store.path(), clock.clone())?;
    let after_reopen = reopened.stage_load_request(&bad_root)?;
    let snap = reopened
        .load_session_snapshot(&target, 6)?
        .ok_or("Missing session snapshot")?;
    let db = rusqlite::Connection::open(reopened.path())?;
    let pending_rows: u64 = db.query_row("SELECT COUNT(*) FROM session_skill_states", [], |r| {
        r.get(0)
    })?;
    let load_receipts: u64 = db.query_row(
        "SELECT COUNT(*) FROM processed_events WHERE event_id LIKE '%request_load%'",
        [],
        |r| r.get(0),
    )?;
    // Assert
    assert_eq!(
        results,
        [
            LoadStageOutcome::CatalogMismatch,
            LoadStageOutcome::CatalogMismatch,
            LoadStageOutcome::CatalogMismatch,
            LoadStageOutcome::CatalogMismatch,
        ]
    );
    assert_eq!(after_reopen, LoadStageOutcome::CatalogMismatch);
    assert!(snap.bindings.is_empty());
    assert_eq!(pending_rows, 0);
    assert_eq!(load_receipts, 0);
    Ok(())
}

fn native_witness(
    root: &ScopedSkillRoot,
    target: &SessionRef,
    row: &IndexedSkillRecord,
    receipt_ts_ms: i64,
    tool_id: &str,
) -> TestResult<skill_issue_domain::governor::read_guard::VerifiedNativeReadWitness> {
    let path = Path::new(&root.root_path).join(&row.rel_path);
    let path = path.to_str().ok_or("Non-UTF-8 fixture path")?;
    verify_native_promotion(&NativePromotionInput {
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
        session: target,
        scoped_skill_key: &row.key,
        receipt_ts_ms,
        tool_id,
    })
    .ok_or_else(|| "Expected a verified native receipt".into())
}

#[test]
fn proof_carrying_native_read_records_delivery_for_the_live_scope() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(7);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let witness = native_witness(&root, &target, &row, 5, "native-tool")?;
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

#[path = "delivery/recovery.rs"]
mod recovery;

#[test]
fn staging_with_an_unknown_session_is_rejected() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, _target, row) = indexed_session(&store, dir.path())?;
    let unknown = SessionRef::try_root(
        skill_issue_domain::session::HarnessNamespace::Codex,
        skill_issue_domain::session::ScopeKey::new("/project", "/project/wt"),
        "ghost",
    )?;
    // Act
    let stale_scope = store.stage_load_request(&stage(root.clone(), unknown, &row))?;
    // Assert
    assert_eq!(stale_scope, LoadStageOutcome::StaleScope);
    Ok(())
}

#[test]
fn a_pending_slot_distinguishes_replay_from_a_competing_invocation() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let request = stage(root, target, &row);
    let mut second = request.clone();
    second.slot.invocation_id = 43;
    // Act
    let first = store.stage_load_request(&request)?;
    let replay = store.stage_load_request(&request)?;
    let conflict = store.stage_load_request(&second)?;
    // Assert
    assert_eq!(first, LoadStageOutcome::Staged);
    assert_eq!(replay, LoadStageOutcome::DuplicateReceipt);
    assert_eq!(conflict, LoadStageOutcome::PendingConflict);
    Ok(())
}

#[test]
fn a_timed_out_slot_can_be_retried_once_then_suppresses_further_loads() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let request = stage(root, target.clone(), &row);
    let mut retry = request.clone();
    retry.slot.invocation_id = 44;
    retry.event_ts_ms = 51;
    retry.slot.deadline_ms = 100;
    let mut after_delivered = retry.clone();
    after_delivered.slot.invocation_id = 45;
    // Act
    let first_stage = store.stage_load_request(&request)?;
    clock.set(51);
    let explicit_timeout = store.apply_load_terminal_report(&LoadTerminalCommit {
        session: target.clone(),
        key: row.key.clone(),
        invocation_id: 42,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::TimedOut { sampled_ms: 51 },
        mcp_tool_id: None,
        native_witness: None,
        event_ts_ms: 51,
    })?;
    let retried = store.stage_load_request(&retry)?;
    let delivered = store.apply_load_terminal_report(&LoadTerminalCommit {
        session: target.clone(),
        key: row.key.clone(),
        invocation_id: 44,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::FullSuccess {
            digest: row.digest.clone(),
            bytes: row.bytes,
            receipt_ts_ms: 51,
            whole_untransformed: true,
        },
        mcp_tool_id: None,
        native_witness: None,
        event_ts_ms: 51,
    })?;
    let already_delivered = store.stage_load_request(&after_delivered)?;
    // Assert
    assert_eq!(first_stage, LoadStageOutcome::Staged);
    assert_eq!(explicit_timeout, TransitionOutcome::Applied);
    assert_eq!(retried, LoadStageOutcome::Staged);
    assert_eq!(delivered, TransitionOutcome::Applied);
    assert_eq!(already_delivered, LoadStageOutcome::AlreadyDelivered);
    Ok(())
}

#[test]
fn an_inactive_skill_rejects_a_native_receipt() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    rusqlite::Connection::open(store.path())?.execute("UPDATE skills SET is_active = 0", [])?;
    let witness = native_witness(&root, &target, &row, 5, "inactive-native")?;
    // Act
    let inactive_native = store.apply_native_read_event(&NativeReadCommit {
        session: target,
        key: row.key,
        witness,
        receipt_ts_ms: 5,
        event_ts_ms: 5,
    })?;
    // Assert
    assert_eq!(inactive_native, TransitionOutcome::NoOp);
    Ok(())
}

#[test]
fn skewed_caller_now_ms_on_snapshot_never_commits_premature_load_expiry() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(2_000);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let mut req = stage(root, target.clone(), &row);
    req.event_ts_ms = 2_000;
    req.slot.deadline_ms = 5_000;
    // Act
    let staged = store.stage_load_request(&req)?;
    let snap = store
        .load_session_snapshot(&target, 5_001)?
        .ok_or("Missing session snapshot")?;
    let receipt = store.apply_load_terminal_report(&LoadTerminalCommit {
        session: target,
        key: row.key,
        invocation_id: 42,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::FullSuccess {
            digest: row.digest,
            bytes: row.bytes,
            receipt_ts_ms: 2_000,
            whole_untransformed: true,
        },
        mcp_tool_id: None,
        native_witness: None,
        event_ts_ms: 2_000,
    })?;
    // Assert
    assert_eq!(staged, LoadStageOutcome::Staged);
    assert!(matches!(
        snap.bindings[0].status,
        BindingStatus::LoadPending(_)
    ));
    assert_eq!(receipt, TransitionOutcome::Applied);
    Ok(())
}
