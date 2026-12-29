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
fn focus_history_replaces_expired_windows_and_prunes_an_idle_window() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    store.record_workspace_touch(&target, "previous", TouchSet { strong: 1, weak: 0 }, 10)?;
    let boundary = 300_010;
    clock.set(boundary);
    let db = rusqlite::Connection::open(store.path())?;
    let count = || {
        db.query_row("SELECT COUNT(*) FROM touch_history", [], |row| {
            row.get::<_, u64>(0)
        })
    };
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
    let rows = count()?;
    let snapshot = store
        .load_session_snapshot(&target, boundary)?
        .ok_or("Missing session")?;
    let pruned = store.prune_sessions(i64::try_from(boundary + 300_000)?)?;
    let remaining = count()?;
    // Assert
    assert_eq!(rows, 1);
    assert_eq!(snapshot.focus.map(|focus| focus.strong()), Some(2));
    assert_eq!(pruned, 0);
    assert_eq!(remaining, 0);
    Ok(())
}
