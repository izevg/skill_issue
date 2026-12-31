use super::*;
use skill_issue_application::ports::{ClockPort, SessionEventMeta, StateStorePort};
use skill_issue_domain::session::{HarnessNamespace, ScopeKey};

pub(super) struct FixedClock;

impl ClockPort for FixedClock {
    fn now_ms(&self) -> u64 {
        10_000
    }
}

fn started() -> Result<
    (
        tempfile::TempDir,
        crate::sqlite_store::SqliteStore,
        SessionRef,
    ),
    Box<dyn std::error::Error>,
> {
    use crate::sqlite_store::SqliteStore;
    let dir = tempfile::tempdir()?;
    let store =
        SqliteStore::open_with_clock(dir.path().join("state.db"), std::sync::Arc::new(FixedClock))?;
    let target = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project"),
        "session",
    )?;
    let now = store.now_i64();
    store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: target.clone(),
        source_id: "start".into(),
        event_ts_ms: now,
    }))?;
    Ok((dir, store, target))
}

#[test]
fn a_different_worktree_is_not_a_live_owner_target() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let (_dir, store, target) = started()?;
    let mut elsewhere = target.clone();
    elsewhere.scope.worktree_id = "/elsewhere".into();

    // Act
    let registry = store.load_registry()?;
    let handles = [live(&registry, &target), live(&registry, &elsewhere)];

    // Assert
    assert_eq!(handles, [true, false]);
    Ok(())
}

#[test]
fn receipt_migration_rekeys_a_previous_stored_primary_key() -> Result<(), Box<dyn std::error::Error>>
{
    // Arrange
    let (_dir, store, target) = started()?;
    let db = Connection::open(store.path())?;
    db.execute_batch("PRAGMA foreign_keys = OFF; UPDATE sessions SET session_pk = 'legacy-stored-key'; DELETE FROM lifecycle_receipts;")?;
    let old = encode(&("start", "legacy-stored-key", 1_u64, "old-start"))?;
    db.execute("INSERT INTO lifecycle_receipts VALUES (?1, '{}')", [old])?;
    let expected = encode(&("start", pk(&target.key), 1_u64, "old-start"))?;

    // Act
    rekey_lifecycle_receipts_v4(&db)?;
    let key: String = db.query_row("SELECT event_key FROM lifecycle_receipts", [], |row| {
        row.get(0)
    })?;

    // Assert
    assert_eq!(key, expected);
    Ok(())
}
