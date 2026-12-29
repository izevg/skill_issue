use super::*;

macro_rules! expiry_case {
    ($name:ident, $channel:ident, $tool:expr) => {
        #[test]
        fn $name() -> TestResult {
            // Arrange
            let (dir, store, clock) = database()?;
            clock.set(5);
            let (root, target, row) = indexed_session(&store, dir.path())?;
            let mut request = stage(root, target.clone(), &row);
            request.slot.channel = DeliveryChannel::$channel;
            request.slot.tool_id = $tool;
            // Act
            let staged = store.stage_load_request(&request)?;
            clock.set(51);
            let snapshot = store
                .load_session_snapshot(&target, 51)?
                .ok_or("Missing session")?;
            // Assert
            assert_eq!(staged, LoadStageOutcome::Staged);
            assert_eq!(snapshot.bindings[0].status, BindingStatus::LoadUnknown);
            Ok(())
        }
    };
}

expiry_case!(overdue_mcp_load_expires, Mcp, None);
expiry_case!(overdue_cli_load_expires, Cli, None);
expiry_case!(overdue_native_load_expires, Native, Some("nat-call".into()));

#[test]
fn fresh_snapshot_with_a_pending_load_stays_read_only() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let request = stage(root, target.clone(), &row);
    let writer = rusqlite::Connection::open(store.path())?;
    // Act
    let staged = store.stage_load_request(&request)?;
    writer.execute_batch("BEGIN IMMEDIATE")?;
    clock.set(50);
    let snapshot = store
        .load_session_snapshot(&target, 50)?
        .ok_or("Missing session")?;
    writer.execute_batch("ROLLBACK")?;
    // Assert
    assert_eq!(staged, LoadStageOutcome::Staged);
    assert_eq!(
        snapshot.bindings[0].status,
        BindingStatus::LoadPending(request.slot)
    );
    Ok(())
}

#[test]
fn open_recovery_samples_time_only_after_the_write_lock_is_granted() -> TestResult {
    use std::{sync::mpsc, thread, time::Duration};

    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let request = stage(root, target, &row);
    let locker = rusqlite::Connection::open(store.path())?;
    let (ready, started) = mpsc::sync_channel(0);
    let (finished, completion) = mpsc::channel();
    let path = store.path();
    // Act
    let staged = store.stage_load_request(&request)?;
    clock.set(50);
    locker.execute_batch("BEGIN IMMEDIATE")?;
    let blocked = thread::scope(|scope| -> TestResult<_> {
        let worker_clock = clock.clone();
        let opener = scope.spawn(move || -> TestResult {
            ready.send(())?;
            SqliteStore::open_with_clock(path, worker_clock)?;
            finished.send(())?;
            Ok(())
        });
        started.recv_timeout(Duration::from_secs(2))?;
        let waiting = completion.recv_timeout(Duration::from_millis(100));
        clock.set(51);
        locker.execute_batch("ROLLBACK")?;
        opener.join().map_err(|_| "Open recovery panicked")??;
        Ok(waiting)
    })?;
    let durable: (String, Option<i64>) = locker.query_row(
        "SELECT delivery_state, pending_deadline_ms FROM session_skill_states",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // Assert
    assert_eq!(staged, LoadStageOutcome::Staged);
    assert_eq!(blocked, Err(mpsc::RecvTimeoutError::Timeout));
    assert_eq!(durable, ("unknown".into(), None));
    Ok(())
}

#[test]
fn expired_native_origin_cannot_be_replayed_as_unsolicited_delivery_after_reopen() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    clock.set(5);
    let (root, target, row) = indexed_session(&store, dir.path())?;
    let mut request = stage(root.clone(), target.clone(), &row);
    request.slot.channel = DeliveryChannel::Native;
    request.slot.tool_id = Some("late-tool".into());
    let witness = native_witness(&root, &target, &row, 51, "late-tool")?;
    let receipt = NativeReadCommit {
        session: target.clone(),
        key: row.key,
        witness,
        receipt_ts_ms: 51,
        event_ts_ms: 51,
    };
    // Act
    let staged = store.stage_load_request(&request)?;
    clock.set(51);
    let reopened = SqliteStore::open_with_clock(store.path(), clock)?;
    let late = reopened.apply_native_read_event(&receipt)?;
    let snapshot = reopened
        .load_session_snapshot(&target, 51)?
        .ok_or("Missing session")?;
    // Assert
    assert_eq!(staged, LoadStageOutcome::Staged);
    assert_eq!(late, TransitionOutcome::NoOp);
    assert_eq!(snapshot.bindings[0].status, BindingStatus::LoadUnknown);
    assert_eq!(snapshot.bindings[0].delivered_via, None);
    Ok(())
}
