use std::path::Path;

use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::{
    IndexedSkillRecord, LoadStageCommit, LoadStageOutcome, LoadTerminalCommit, NativeReadCommit,
    ResourceEntry, ScopedSkillRoot, StateStorePort,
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
        native_witness: None,
        event_ts_ms: 7,
    };
    let reopened = SqliteStore::open_with_clock(store.path(), clock.clone())?;
    // Act
    let result = reopened.apply_load_terminal_report(&commit)?;
    clock.set(8);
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

fn second_session(store: &SqliteStore, id: &str) -> TestResult<SessionRef> {
    let other = SessionRef::try_root(
        skill_issue_domain::session::HarnessNamespace::Codex,
        skill_issue_domain::session::ScopeKey::new("/project", "/project/wt-2"),
        id,
    )?;
    store.apply_lifecycle(&skill_issue_application::ports::LifecycleTransition::Start(
        skill_issue_application::ports::SessionEventMeta {
            session: other.clone(),
            source_id: format!("start-{id}"),
            event_ts_ms: 1,
        },
    ))?;
    Ok(other)
}

#[test]
fn overdue_loads_expire_across_all_channels_and_fresh_snapshot_stays_read_only() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, mcp_sess, row) = indexed_session(&store, dir.path())?;
    let cli_sess = second_session(&store, "cli-sess")?;
    let nat_sess = second_session(&store, "nat-sess")?;
    let fresh_sess = second_session(&store, "fresh-sess")?;
    for (sess, chan, inv, tool_id) in [
        (&mcp_sess, DeliveryChannel::Mcp, 10, None),
        (&cli_sess, DeliveryChannel::Cli, 11, None),
        (
            &nat_sess,
            DeliveryChannel::Native,
            12,
            Some("nat-call".into()),
        ),
    ] {
        let mut req = stage(root.clone(), sess.clone(), &row);
        req.slot.channel = chan;
        req.slot.invocation_id = inv;
        req.slot.tool_id = tool_id;
        assert_eq!(store.stage_load_request(&req)?, LoadStageOutcome::Staged);
    }
    let mut fresh_req = stage(root, fresh_sess.clone(), &row);
    fresh_req.slot.invocation_id = 13;
    fresh_req.slot.deadline_ms = 500;
    assert_eq!(
        store.stage_load_request(&fresh_req)?,
        LoadStageOutcome::Staged
    );
    // Hold an exclusive write lock on a second connection to prove read-only snapshot skips write tx.
    let writer = rusqlite::Connection::open(store.path())?;
    writer.execute_batch("BEGIN IMMEDIATE;")?;
    clock.set(51);
    // Act
    let fresh_snap = store
        .load_session_snapshot(&fresh_sess, 51)?
        .ok_or("Missing fresh snapshot")?;
    writer.execute_batch("ROLLBACK;")?;
    let mcp_snap = store
        .load_session_snapshot(&mcp_sess, 51)?
        .ok_or("Missing mcp snapshot")?;
    let cli_snap = store
        .load_session_snapshot(&cli_sess, 51)?
        .ok_or("Missing cli snapshot")?;
    let nat_snap = store
        .load_session_snapshot(&nat_sess, 51)?
        .ok_or("Missing native snapshot")?;
    // Assert
    assert!(matches!(
        fresh_snap.bindings[0].status,
        BindingStatus::LoadPending(_)
    ));
    assert_eq!(mcp_snap.bindings[0].status, BindingStatus::LoadUnknown);
    assert_eq!(cli_snap.bindings[0].status, BindingStatus::LoadUnknown);
    assert_eq!(nat_snap.bindings[0].status, BindingStatus::LoadUnknown);
    Ok(())
}

#[test]
fn stage_prechecks_explicit_timeout_and_inactive_native_read_boundaries() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let unknown = SessionRef::try_root(
        skill_issue_domain::session::HarnessNamespace::Codex,
        skill_issue_domain::session::ScopeKey::new("/project", "/project/wt"),
        "ghost",
    )?;
    let stale_scope = store.stage_load_request(&stage(root.clone(), unknown, &row))?;
    let first_stage = store.stage_load_request(&stage(root.clone(), target.clone(), &row))?;
    let dup_receipt = store.stage_load_request(&stage(root.clone(), target.clone(), &row))?;
    let mut second_inv = stage(root.clone(), target.clone(), &row);
    second_inv.slot.invocation_id = 43;
    let pending_conflict = store.stage_load_request(&second_inv)?;
    clock.set(51);
    let explicit_timeout = store.apply_load_terminal_report(&LoadTerminalCommit {
        session: target.clone(),
        key: row.key.clone(),
        invocation_id: 42,
        channel: DeliveryChannel::Mcp,
        payload: TerminalPayload::TimedOut { sampled_ms: 51 },
        native_witness: None,
        event_ts_ms: 51,
    })?;
    let mut retry = stage(root.clone(), target.clone(), &row);
    retry.slot.invocation_id = 44;
    retry.event_ts_ms = 51;
    retry.slot.deadline_ms = 100;
    assert_eq!(store.stage_load_request(&retry)?, LoadStageOutcome::Staged);
    assert_eq!(
        store.apply_load_terminal_report(&LoadTerminalCommit {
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
            native_witness: None,
            event_ts_ms: 51,
        })?,
        TransitionOutcome::Applied
    );
    let mut after_delivered = stage(root.clone(), target.clone(), &row);
    after_delivered.slot.invocation_id = 45;
    after_delivered.event_ts_ms = 51;
    let already_delivered = store.stage_load_request(&after_delivered)?;
    rusqlite::Connection::open(store.path())?.execute("UPDATE skills SET is_active = 0", [])?;
    let witness = native_witness(&root, &target, &row, 51, "inactive-native")?;
    let inactive_native = store.apply_native_read_event(&NativeReadCommit {
        session: target,
        key: row.key,
        witness,
        receipt_ts_ms: 51,
        event_ts_ms: 51,
    })?;
    // Assert
    assert_eq!(stale_scope, LoadStageOutcome::StaleScope);
    assert_eq!(first_stage, LoadStageOutcome::Staged);
    assert_eq!(dup_receipt, LoadStageOutcome::DuplicateReceipt);
    assert_eq!(pending_conflict, LoadStageOutcome::PendingConflict);
    assert_eq!(explicit_timeout, TransitionOutcome::Applied);
    assert_eq!(already_delivered, LoadStageOutcome::AlreadyDelivered);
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
    let staged = store.stage_load_request(&req)?;
    // Act: caller passes future now_ms=5001 while store's trusted clock is still 2000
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
