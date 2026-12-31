use super::*;

#[test]
fn best_effort_connection_disables_sqlite_busy_wait_without_changing_the_store()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store =
        SqliteStore::open_with_timeout(dir.path().join("state.db"), Duration::from_millis(500))?;

    // Act
    let best_effort: u64 =
        store
            .without_busy_wait()
            .connect()?
            .pragma_query_value(None, "busy_timeout", |r| r.get(0))?;
    let original: u64 = store
        .connect()?
        .pragma_query_value(None, "busy_timeout", |r| r.get(0))?;

    // Assert
    assert_eq!((best_effort, original), (0, 500));
    Ok(())
}
