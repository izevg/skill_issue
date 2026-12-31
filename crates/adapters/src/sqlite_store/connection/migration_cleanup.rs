use super::*;
use std::time::Duration;

#[test]
fn upgrade_resumes_at_v3_after_the_lease_columns_already_exist()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("v3.db");
    let db = Connection::open(&path)?;
    db.execute_batch(include_str!(
        "../../../tests/storage/sessions/fixtures/v1_schema.sql"
    ))?;
    migrate_v2(&db)?;
    migrate_v3(&db)?;

    // Act
    run(&db, 10_000)?;
    let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;

    // Assert
    assert_eq!(version, 8);
    Ok(())
}

#[test]
fn cleanup_defers_when_a_second_writer_owns_the_wal() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = SqliteStore::open_with_timeout(dir.path().join("state.db"), Duration::ZERO)?;
    let holder = store.connect()?;
    let cleanup = store.connect()?;
    holder.execute_batch("BEGIN IMMEDIATE")?;

    // Act
    let vacuum = run_vacuum(&cleanup)?;
    let checkpoint = run_wal_truncate(&cleanup)?;

    // Assert
    assert!(!vacuum);
    assert!(!checkpoint);
    Ok(())
}

#[test]
fn vacuum_inside_a_transaction_propagates_the_sqlite_error()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let db = Connection::open_in_memory()?;
    db.execute_batch("BEGIN")?;

    // Act
    let result = run_vacuum(&db);

    // Assert
    assert!(matches!(result, Err(ApplicationError::StoreUnavailable(_))));
    Ok(())
}
