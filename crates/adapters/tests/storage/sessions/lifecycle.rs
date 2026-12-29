use skill_issue_adapters::sqlite_store::{FeedReplay, StateEvent};
use skill_issue_application::ports::{
    LifecycleCommitOutcome, LifecycleTransition, SessionEventMeta, StateStorePort,
};
use skill_issue_domain::{governor::TouchSet, session::SessionRef};

use super::{TestResult, database, session, start};

fn events(replay: FeedReplay) -> TestResult<Vec<StateEvent>> {
    match replay {
        FeedReplay::Events(events) => Ok(events),
        FeedReplay::Resync => Err("Unexpected feed resync".into()),
    }
}

#[test]
fn compact_emits_the_new_generation_and_invalidates_the_old_session() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let before = store.read_ui_snapshot()?;
    let compact = LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: target.clone(),
            source_id: "compact".into(),
            event_ts_ms: 7,
        },
        expected_gen: target.generation,
    };
    let next = SessionRef {
        generation: 2,
        ..target.clone()
    };
    // Act
    let outcome = store.apply_lifecycle(&compact)?;
    let replay = events(store.replay_state_events(Some(before.snapshot_event_seq))?)?;
    let old = store.load_session_snapshot(&target, 8)?;
    let current = store.load_session_snapshot(&next, 8)?;
    // Assert
    assert_eq!(outcome, LifecycleCommitOutcome::Applied);
    assert_eq!(old, None);
    assert_eq!(current.map(|session| session.session), Some(next));
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].event_type, "session_changed");
    assert_eq!(replay[0].payload["generation"], 2);
    Ok(())
}

#[test]
fn fork_preserves_parent_focus_without_inheriting_it() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let parent = session()?;
    start(&store, &parent)?;
    store.record_workspace_touch(&parent, "read", TouchSet { strong: 1, weak: 2 }, 2)?;
    let child = SessionRef::try_child(parent.key.harness.clone(), parent.scope.clone(), "child")?;
    let fork = LifecycleTransition::Fork {
        parent: parent.clone(),
        child: child.clone(),
        event_ts_ms: 3,
    };
    // Act
    let outcome = store.apply_lifecycle(&fork)?;
    let parent = store
        .load_session_snapshot(&parent, 4)?
        .ok_or("Missing parent")?;
    let child = store
        .load_session_snapshot(&child, 4)?
        .ok_or("Missing child")?;
    // Assert
    assert_eq!(outcome, LifecycleCommitOutcome::Applied);
    assert_eq!(parent.focus.map(|focus| focus.strong()), Some(1));
    assert_eq!(child.focus, None);
    assert_eq!(child.weak_touch_mask, 0);
    Ok(())
}

#[test]
fn focus_state_replaces_expired_windows_and_clears_when_idle() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    store.record_workspace_touch(&target, "previous", TouchSet { strong: 1, weak: 0 }, 10)?;
    let boundary = 300_010;
    clock.set(boundary);
    // Act
    store.record_workspace_touch(
        &target,
        "current",
        TouchSet { strong: 2, weak: 0 },
        boundary,
    )?;
    clock.set(boundary + 1);
    store.record_workspace_touch(
        &target,
        "same-bits",
        TouchSet { strong: 2, weak: 0 },
        boundary + 1,
    )?;
    let active = store
        .load_session_snapshot(&target, boundary + 1)?
        .ok_or("Missing session")?;
    clock.set(boundary + 300_002);
    let pruned = store.prune_sessions()?;
    let idle = store
        .load_session_snapshot(&target, boundary + 300_002)?
        .ok_or("Missing session after idle")?;
    // Assert
    assert_eq!(active.focus.map(|focus| focus.strong()), Some(2));
    assert_eq!(pruned, 0);
    assert_eq!(idle.focus, None);
    Ok(())
}

#[test]
fn delayed_write_lock_samples_post_lock_trusted_clock_on_prune() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    clock.set(1_000);
    let target = session()?;
    start(&store, &target)?;
    let locker = rusqlite::Connection::open(store.path())?;
    locker.execute_batch("BEGIN IMMEDIATE;")?;
    let store_bg = store.clone();
    let handle = std::thread::spawn(move || store_bg.prune_sessions());
    std::thread::sleep(std::time::Duration::from_millis(25));
    let retire_at = u64::try_from(1_000 + skill_issue_domain::session::SESSION_RETIRE_TTL_MS)?;
    clock.set(retire_at);
    locker.execute_batch("ROLLBACK;")?;
    drop(locker);
    // Act
    let pruned = handle
        .join()
        .map_err(|_| "Delayed prune thread panicked")??;
    // Assert
    assert_eq!(pruned, 1);
    Ok(())
}

#[test]
fn delayed_write_lock_on_snapshot_samples_post_lock_trusted_clock_for_expiry() -> TestResult {
    use skill_issue_application::ports::{LoadStageCommit, LoadStageOutcome};
    use skill_issue_domain::session::{BindingStatus, DeliveryChannel, PendingSlot};

    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(1_000);
    let (root, target, row) = super::indexed_session(&store, dir.path())?;
    let staged = store.stage_load_request(&LoadStageCommit {
        session: target.clone(),
        key: row.key.clone(),
        root,
        rel_path: row.rel_path.clone(),
        resources: row.resources.clone(),
        event_ts_ms: 1_000,
        slot: PendingSlot {
            invocation_id: 42,
            channel: DeliveryChannel::Mcp,
            version_hash: row.key.version_hash,
            generation: target.generation,
            expected_bytes: row.bytes,
            expected_digest: row.digest,
            deadline_ms: 5_000,
            whole_file: true,
            tool_id: None,
        },
    })?;
    let locker = rusqlite::Connection::open(store.path())?;
    locker.execute_batch("BEGIN IMMEDIATE;")?;
    clock.set(5_001);
    let store_bg = store.clone();
    let target_bg = target.clone();
    let handle = std::thread::spawn(move || store_bg.load_session_snapshot(&target_bg, 5_001));
    std::thread::sleep(std::time::Duration::from_millis(25));
    clock.set(4_999);
    locker.execute_batch("ROLLBACK;")?;
    drop(locker);
    // Act
    let snap = handle
        .join()
        .map_err(|_| "Delayed snapshot thread panicked")??
        .ok_or("Missing session snapshot")?;
    // Assert
    assert_eq!(staged, LoadStageOutcome::Staged);
    assert!(matches!(
        snap.bindings[0].status,
        BindingStatus::LoadPending(_)
    ));
    Ok(())
}
