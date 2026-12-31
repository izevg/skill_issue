use super::*;
use rusqlite::Connection;
use skill_issue_domain::governor::{TOUCH_WINDOW_MS, TouchSet};

#[test]
fn workspace_touch_rejects_each_invalid_input_and_exact_watermark() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    let db = Connection::open(store.path())?;
    db.execute("UPDATE sessions SET watermark_ms = 40", [])?;
    let touch = TouchSet { strong: 1, weak: 0 };

    // Act
    let results = [
        store.record_workspace_touch(&target, "", touch, 42)?,
        store.record_workspace_touch(&target, "empty", TouchSet::default(), 42)?,
        store.record_workspace_touch(&target, "future", touch, 100_000)?,
        store.record_workspace_touch(&target, "watermark", touch, 40)?,
        store.record_workspace_touch(&target, "fresh", touch, 41)?,
    ];

    // Assert
    assert_eq!(results, [false, false, false, false, true]);
    Ok(())
}

#[test]
fn retention_clears_the_expired_durable_focus_at_its_deadline() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let target = session()?;
    start(&store, &target)?;
    store.record_workspace_touch(&target, "read", TouchSet { strong: 1, weak: 4 }, 10_000)?;
    clock.set(10_000 + TOUCH_WINDOW_MS);
    let db = Connection::open(store.path())?;

    // Act
    store.prune_sessions()?;
    let projection: (i64, i64, u64, u64) = db.query_row(
        "SELECT touch_strong_mask, touch_weak_mask, touch_revision, touch_expires_ms FROM sessions",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;

    // Assert
    assert_eq!(projection, (0, 0, 1, 0));
    Ok(())
}
