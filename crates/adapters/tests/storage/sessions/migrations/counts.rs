use rusqlite::Connection;
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::{ApplicationError, ports::RootKind};

use super::{
    super::{
        TestResult,
        catalog::{retrieval_root, write_custom_skill},
        database, index,
    },
    v5::create_v4_db,
};

// SQLite permits a trigger on a column that the upgrade will add. Observe all
// writes, including zero resets, independently of how the update is issued.
fn observe_writes(db: &Connection) -> TestResult {
    db.execute_batch(
        "CREATE TABLE count_writes(doc INTEGER, tokens INTEGER);
         CREATE TRIGGER count_update AFTER UPDATE OF indexed_token_count ON skills
         BEGIN
             INSERT INTO count_writes VALUES (new.rowid_id, new.indexed_token_count);
         END;",
    )?;
    Ok(())
}

fn write_summary(db: &Connection) -> rusqlite::Result<(u32, u32, u32, u32)> {
    db.query_row(
        "SELECT COUNT(*), COUNT(DISTINCT doc), MIN(tokens), MAX(tokens) FROM count_writes",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
}

#[test]
fn orphan_fts_document_aborts_v5_and_preserves_the_previous_schema() -> TestResult {
    // Arrange
    let (dir, _, clock) = database()?;
    let path = dir.path().join("orphan.db");
    let db = create_v4_db(&path)?;
    db.execute(
        "INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name)
         VALUES (42, 'global', 'orphan', 'stray')",
        [],
    )?;

    // Act
    let error = SqliteStore::open_with_clock(&path, clock).err();
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let columns: u32 = db.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('skills')
         WHERE name IN ('indexed_token_count', 'is_recommendable')",
        [],
        |row| row.get(0),
    )?;

    // Assert
    assert_eq!(
        error,
        Some(ApplicationError::StoreCorrupt(
            "Orphaned FTS document".into()
        ))
    );
    assert_eq!(version, 4);
    assert_eq!(columns, 0);
    Ok(())
}

#[test]
fn migration_writes_each_nonempty_count_once_in_a_thousand_documents() -> TestResult {
    // Arrange
    let (dir, _, clock) = database()?;
    let path = dir.path().join("counts.db");
    let db = create_v4_db(&path)?;
    db.execute_batch(
        "INSERT INTO skill_roots VALUES ('global','global',NULL,'/root',10,1);
         WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<1000)
         INSERT INTO skills(scope_root_id,skill_id,rel_path,canonical_dir,name,description,
            search_body,content_fingerprint,file_sha256,body_bytes,token_estimate,mtime_ns,indexed_at_ms)
         SELECT 'global',printf('w%04d',i),i,i,'---','...',
            CASE i WHEN 1 THEN '!!!' ELSE 'one two two' END,i,'digest',10,3,1,1 FROM seq;",
    )?;
    observe_writes(&db)?;

    // Act
    let _upgraded = SqliteStore::open_with_clock(&path, clock)?;
    let writes = write_summary(&db)?;

    // Assert
    assert_eq!(writes, (999, 999, 3, 3));
    Ok(())
}

#[test]
fn publication_writes_each_nonempty_count_once_in_a_thousand_documents() -> TestResult {
    // Arrange
    let (dir, store, _) = database()?;
    let root = dir.path().join("skills");
    let global = retrieval_root(&root, RootKind::Global, "global", 10, None)?;
    write_custom_skill(&root, "empty", "---", "...", "", "!!!")?;
    for i in 1..1000 {
        write_custom_skill(&root, &format!("doc-{i}"), "One", "Two", "", "two")?;
    }
    let db = Connection::open(store.path())?;
    observe_writes(&db)?;

    // Act
    index(&store, dir.path(), &[global])?;
    let writes = write_summary(&db)?;

    // Assert
    assert_eq!(writes, (999, 999, 3, 3));
    Ok(())
}
