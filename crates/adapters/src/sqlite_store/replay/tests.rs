use super::*;

#[test]
fn writer_probe_propagates_errors_other_than_contention() -> Result<(), ApplicationError> {
    // Arrange
    let mut db = Connection::open_in_memory().map_err(sql_error)?;
    db.execute_batch("BEGIN IMMEDIATE").map_err(sql_error)?;

    // Act
    let outcome = writer_is_busy(&mut db);

    // Assert
    assert!(matches!(
        outcome,
        Err(ApplicationError::StoreUnavailable(_))
    ));
    Ok(())
}
