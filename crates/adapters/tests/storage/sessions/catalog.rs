use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::{
    ApplicationError,
    ports::{RootKind, StateStorePort},
};

use super::{TestResult, database, index, scoped_root};

#[test]
fn revision_guard_reports_a_session_binding_conflict() -> TestResult {
    // Arrange
    let (dir, store) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[root])?;
    // Act
    let stale = store.list_eligible_skills_at_revision("/project", 0);
    // Assert
    assert_eq!(
        stale,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    Ok(())
}

#[test]
fn reopening_version_one_upgrades_stored_catalog_digests() -> TestResult {
    // Arrange
    let (dir, store) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[root])?;
    let before = store.load_skill_record("/project", "format")?;
    let db = rusqlite::Connection::open(store.path())?;
    db.execute_batch(
        "ALTER TABLE sessions DROP COLUMN last_admitted_batch_json;
         DROP INDEX idx_touch_history_session;
         UPDATE skills SET file_sha256 = substr(file_sha256, 8);
         PRAGMA user_version = 1;",
    )?;
    // Act
    let upgraded = SqliteStore::open(store.path())?;
    let after = upgraded.load_skill_record("/project", "format")?;
    let version: u64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    // Assert
    assert!(before.is_some());
    assert_eq!(after, before);
    assert_eq!(version, 2);
    Ok(())
}

#[test]
fn punctuation_and_operator_words_are_safe_fts_inputs() -> TestResult {
    // Arrange
    let (dir, store) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[root])?;
    let queries = [
        "spreadsheet -archive",
        "spreadsheet:format",
        "\"spreadsheet",
        "spreadsheet***",
        "spreadsheet OR NOT",
    ];
    // Act
    let hits = queries.map(|query| store.query_lexical_candidates("/project", query));
    // Assert
    assert!(hits.into_iter().all(|hit| {
        hit.is_ok_and(|rows| rows.len() == 1 && rows[0].record.key.skill_id == "format")
    }));
    Ok(())
}
