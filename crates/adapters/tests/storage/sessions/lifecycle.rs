use skill_issue_adapters::sqlite_store::{FeedReplay, StateEvent, session_primary_key};
use skill_issue_application::ports::{
    LifecycleCommitOutcome, LifecycleTransition, RuntimeTelemetry, SessionEventMeta, StateStorePort,
};
use skill_issue_domain::{governor::TouchSet, session::SessionRef};

use super::{TestResult, database, session, start};
use crate::scored_turn;

#[test]
fn session_dashboard_projects_live_scoring_and_savings_without_crossing_fork_scope() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    let (_root, parent, row) = super::indexed_session(&store, dir.path())?;
    let child = SessionRef::try_child(parent.key.harness.clone(), parent.scope.clone(), "child")?;
    let parent_pk = session_primary_key(&parent.key);
    let child_pk = session_primary_key(&child.key);
    store.apply_lifecycle(&LifecycleTransition::Fork {
        parent: parent.clone(),
        child: child.clone(),
        event_ts_ms: 10_001,
    })?;
    let turn = scored_turn::request(&parent, &row, 1, 10_010, true);
    let baseline = ("format".len() + "global spreadsheet formatting".len()).div_ceil(4) as i64;

    // Act
    clock.set(10_010);
    scored_turn::claim(&store, &turn)?;
    let in_flight = store.read_ui_snapshot()?;
    clock.set(10_024);
    let decision = scored_turn::accepted(&store, &turn)?;
    store.record_telemetry(
        Some(&parent),
        RuntimeTelemetry::LoadedSkill { tokens_est: 240 },
    )?;
    store.record_telemetry(
        Some(&parent),
        RuntimeTelemetry::ScorerCall {
            latency_ms: 15,
            tokens_est: 90,
        },
    )?;
    let after = store.read_ui_snapshot()?;
    let only_parent = store.read_ui_dashboard("/project", Some(&parent_pk))?;
    let only_child = store.read_ui_dashboard("/project", Some(&child_pk))?;
    let parent_keys = only_parent
        .snapshot
        .session_summaries
        .keys()
        .collect::<Vec<_>>();
    let child_keys = only_child
        .snapshot
        .session_summaries
        .keys()
        .collect::<Vec<_>>();
    let child_sessions = only_child
        .snapshot
        .sessions
        .iter()
        .map(|state| state.session_ref())
        .collect::<Vec<_>>();
    let spent = decision.frame.len().div_ceil(4) as i64;

    // Assert
    assert_eq!(
        in_flight.session_summaries[&parent_pk].active_phase,
        "scoring"
    );
    assert_eq!(
        in_flight.session_summaries[&parent_pk].net_tokens_saved_est,
        Some(baseline)
    );
    assert_eq!(in_flight.session_summaries[&child_pk].active_phase, "idle");
    assert_eq!(after.session_summaries[&parent_pk].recommended_count, 1);
    assert_eq!(
        after.session_summaries[&parent_pk].net_tokens_saved_est,
        Some(baseline - spent)
    );
    assert_eq!(
        after.session_summaries[&child_pk].net_tokens_saved_est,
        None
    );
    assert_eq!(child_sessions, [&child]);
    assert_eq!(parent_keys, [&parent_pk]);
    assert_eq!(child_keys, [&child_pk]);
    assert_eq!(
        only_parent.snapshot.session_summaries[&parent_pk],
        after.session_summaries[&parent_pk]
    );
    assert_eq!(
        only_child.snapshot.session_summaries[&child_pk],
        after.session_summaries[&child_pk]
    );
    Ok(())
}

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
fn fork_persists_the_domain_receipt_under_the_parent_session() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let parent = session()?;
    start(&store, &parent)?;
    let child = SessionRef::try_child(parent.key.harness.clone(), parent.scope.clone(), "child")?;
    let parent_pk = session_primary_key(&parent.key);
    let at = 3;
    let fork = LifecycleTransition::Fork {
        parent,
        child,
        event_ts_ms: at,
    };

    // Act
    let outcome = store.apply_lifecycle(&fork)?;
    let db = rusqlite::Connection::open(store.path())?;
    let (owner, receipt, timestamp): (String, String, i64) = db.query_row(
        "SELECT session_pk, event_id, event_ts_ms FROM processed_events
         WHERE event_kind = 'domain' AND json_type(event_id, '$.fork') = 'object'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let receipt: serde_json::Value = serde_json::from_str(&receipt)?;

    // Assert
    assert_eq!(outcome, LifecycleCommitOutcome::Applied);
    assert_eq!((owner, timestamp), (parent_pk, at));
    assert_eq!(
        receipt,
        serde_json::json!({"fork":{"generation":1,"child":{"harness":"Codex","host":{"Child":"child"}}}})
    );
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

#[test]
fn lifecycle_replays_and_generation_changes_survive_reopen() -> TestResult {
    use skill_issue_adapters::sqlite_store::SqliteStore;
    use skill_issue_application::push::{LifecycleDeps, LifecycleEvent, handle_lifecycle_event};
    // Arrange
    let (_dir, store, clock) = database()?;
    let parent = session()?;
    let child = SessionRef::try_child(
        parent.key.harness.clone(),
        parent.scope.clone(),
        "fresh-child",
    )?;
    let event = LifecycleEvent::SessionStart {
        session: parent.clone(),
        source_id: "startup".into(),
        event_ts_ms: 100,
    };
    let deps = LifecycleDeps {
        store: &store,
        update: None,
    };
    // Act
    let first = handle_lifecycle_event(&deps, event.clone())?;
    let reopened = SqliteStore::open_with_clock(store.path(), clock.clone())?;
    let deps = LifecycleDeps {
        store: &reopened,
        update: None,
    };
    let replay = handle_lifecycle_event(&deps, event)?;
    let fork = handle_lifecycle_event(
        &deps,
        LifecycleEvent::ForkSession {
            parent: parent.clone(),
            child: child.clone(),
            event_ts_ms: 200,
        },
    )?;
    let compact = handle_lifecycle_event(
        &deps,
        LifecycleEvent::CompactGeneration {
            session: parent.clone(),
            expected_gen: 1,
            source_id: "compact".into(),
            event_ts_ms: 300,
        },
    )?;
    let next = SessionRef {
        generation: 2,
        ..parent
    };
    let current = store
        .load_session_snapshot(&next, 10_000)?
        .map(|s| s.session);
    let isolated = store
        .load_session_snapshot(&child, 10_000)?
        .map(|s| s.session);
    let at = 10_000 + skill_issue_domain::session::SESSION_RETIRE_TTL_MS;
    clock.set(u64::try_from(at)?);
    let retired = handle_lifecycle_event(
        &deps,
        LifecycleEvent::RetireSession {
            session: next.clone(),
            source_id: "retire".into(),
            event_ts_ms: at,
        },
    )?;
    let tombstones = store.load_registry()?.tombstones;
    // Assert
    assert_eq!(first.transition, LifecycleCommitOutcome::Applied);
    assert_eq!(replay.transition, LifecycleCommitOutcome::CommittedReplay);
    assert_eq!(fork.transition, LifecycleCommitOutcome::Applied);
    assert_eq!(compact.transition, LifecycleCommitOutcome::Applied);
    assert_eq!(current, Some(next.clone()));
    assert_eq!(isolated, Some(child));
    assert_eq!(retired.transition, LifecycleCommitOutcome::Applied);
    assert!(tombstones.contains(&next.key));
    Ok(())
}
