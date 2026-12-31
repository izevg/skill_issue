use super::*;

#[test]
fn disabled_phase_two_empty_query_needs_no_catalog_read() -> Result<(), ApplicationError> {
    // Arrange
    let db = Connection::open_in_memory().map_err(sql_error)?;
    let query = DualLexicalQuery::plain("", RetrievalArmConfig::baseline(), false);

    // Act
    let hits = query_scoped_dual(&db, "/project", query)?;

    // Assert
    assert!(hits.is_empty());
    Ok(())
}
