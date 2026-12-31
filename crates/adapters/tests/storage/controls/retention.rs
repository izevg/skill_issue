use super::*;
use rusqlite::Connection;
use skill_issue_application::ApplicationError;
use skill_issue_domain::session::SessionRef;

#[test]
fn default_retention_keeps_verdicts_for_fourteen_days() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let target = target()?;
    start(&store, &target)?;
    let db = Connection::open(store.path())?;
    db.execute_batch(
        "INSERT INTO verdict_ledger(session_pk, turn_key, context_generation, turn_seq, status, method, created_at_ms)
         SELECT session_pk, 'syn:old', 1, 1, 'unavailable', 'skip', 10000 FROM sessions
         UNION ALL
         SELECT session_pk, 'syn:recent', 1, 2, 'unavailable', 'skip', 10001 FROM sessions",
    )?;
    clock.set(1_209_610_000);

    // Act
    let retired = store.prune_sessions()?;
    let keys = db
        .prepare("SELECT turn_key FROM verdict_ledger ORDER BY turn_key")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let feed = store.replay_state_events(Some(1))?;

    // Assert
    assert_eq!(retired, 0);
    assert_eq!(keys, ["syn:recent"]);
    assert_eq!(feed, FeedReplay::Events(vec![]));
    Ok(())
}

#[test]
fn explicit_retention_evicts_only_sessions_at_or_before_day_boundary() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let target = target()?;
    let fresh = SessionRef::try_root(target.key.harness.clone(), target.scope.clone(), "fresh")?;
    start(&store, &target)?;
    clock.set(10_001);
    start(&store, &fresh)?;
    clock.set(86_410_000);
    let before = store.read_ui_snapshot()?;

    // Act
    let invalid = store.prune_sessions_older_than(0);
    let count = store.prune_sessions_older_than(1)?;
    let sessions = store.list_sessions()?;
    let events = events(store.replay_state_events(Some(before.snapshot_event_seq))?)?;

    // Assert
    assert!(matches!(invalid, Err(ApplicationError::InvalidArgs(_))));
    assert_eq!(count, 1);
    assert_eq!(sessions, [fresh]);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, "sessions_pruned");
    assert_eq!(events[0].payload, json!({"count":1}));
    Ok(())
}

#[test]
fn feed_pruning_marks_only_the_expired_prefix_outside_the_last_ten_thousand() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let db = Connection::open(store.path())?;
    db.execute_batch(
        "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n + 1 FROM seq WHERE n < 10002)
         INSERT INTO state_events(event_type, payload_json, created_at_ms)
         SELECT 'operation_completed', '{}', 0 FROM seq",
    )?;

    // Act
    let count = store.prune_state_events(86_400_001)?;
    let snapshot = store.read_ui_snapshot()?;
    let expired = store.replay_state_events(Some(1))?;
    let latest = store.replay_state_events(Some(10_002))?;

    // Assert
    assert_eq!(count, 2);
    assert_eq!(
        (snapshot.pruned_through, snapshot.snapshot_event_seq),
        (2, 10_002)
    );
    assert_eq!(expired, FeedReplay::Resync);
    assert_eq!(latest, FeedReplay::Events(vec![]));
    Ok(())
}
