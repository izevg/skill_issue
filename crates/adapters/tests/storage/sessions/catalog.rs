use std::collections::BTreeMap;

use rusqlite::Connection;
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::{
    ApplicationError,
    ports::{RootKind, StateStorePort},
};

use super::{TestResult, database, index, scoped_root, session, start};

const STORAGE_DOC: &str = include_str!("../../../../../docs/arch/storage-and-cache.md");

type ColumnDef = (String, String, bool, Option<String>, i64);
type ForeignKeyDef = (String, String, String);

#[derive(Debug, PartialEq, Eq)]
struct SchemaSummary {
    columns: BTreeMap<String, Vec<ColumnDef>>,
    indexes: BTreeMap<String, Vec<String>>,
    triggers: Vec<String>,
    foreign_keys: BTreeMap<String, Vec<ForeignKeyDef>>,
}

fn inspect_schema(db: &Connection) -> TestResult<SchemaSummary> {
    let tables: Vec<String> = db
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
               AND name NOT LIKE 'skills_fts_%'
             ORDER BY name",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut columns = BTreeMap::new();
    let mut indexes = BTreeMap::new();
    let mut foreign_keys = BTreeMap::new();
    for table in tables {
        let cols: Vec<_> = db
            .prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        columns.insert(table.clone(), cols);
        let idxs: Vec<String> = db
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'index' AND tbl_name = ?1 AND name NOT LIKE 'sqlite_autoindex_%'
                 ORDER BY name",
            )?
            .query_map([&table], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        indexes.insert(table.clone(), idxs);
        let fks: Vec<_> = db
            .prepare(&format!("PRAGMA foreign_key_list({table})"))?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        foreign_keys.insert(table, fks);
    }
    let triggers: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' ORDER BY name")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(SchemaSummary {
        columns,
        indexes,
        triggers,
        foreign_keys,
    })
}

fn extract_doc_ddl() -> TestResult<String> {
    let section = STORAGE_DOC
        .split("## Relational & FTS5 Schema")
        .nth(1)
        .ok_or("Missing schema section in storage-and-cache.md")?;
    let start = section
        .find("```sql\n")
        .ok_or("Missing SQL code block in storage-and-cache.md")?
        + "```sql\n".len();
    let body = &section[start..];
    let end = body
        .find("\n```")
        .ok_or("Unterminated SQL code block in storage-and-cache.md")?;
    Ok(body[..end].to_owned())
}

#[test]
fn revision_guard_reports_a_session_binding_conflict() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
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
fn clean_v3_migrated_v1_and_documented_ddl_match_exactly() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    let root = scoped_root(dir.path(), RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[root])?;
    let sref = session()?;
    start(&store, &sref)?;
    let before = store.load_skill_record("/project", "format")?;
    let clean_summary = inspect_schema(&Connection::open(store.path())?)?;

    // Downgrade to v1 shape to exercise full v1 -> v2 -> v3 migration + prompt scrub
    let db = Connection::open(store.path())?;
    db.execute_batch(
        "DROP INDEX idx_touch_history_session;
         ALTER TABLE turn_reservations DROP COLUMN owner_expires_ms;
         ALTER TABLE turn_reservations DROP COLUMN substantive;
         ALTER TABLE turn_reservations DROP COLUMN reset_pending;
         UPDATE skills SET file_sha256 = substr(file_sha256, 8);
         PRAGMA user_version = 1;",
    )?;
    drop(db);

    // Act
    let upgraded = SqliteStore::open_with_clock(store.path(), clock)?;
    let after = upgraded.load_skill_record("/project", "format")?;
    let upgraded_db = Connection::open(upgraded.path())?;
    let version: u64 = upgraded_db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let migrated_summary = inspect_schema(&upgraded_db)?;

    let doc_conn = Connection::open_in_memory()?;
    doc_conn.execute_batch(&extract_doc_ddl()?)?;
    let doc_summary = inspect_schema(&doc_conn)?;

    // Assert
    assert!(before.is_some());
    assert_eq!(after, before);
    assert_eq!(version, 3);
    assert_eq!(migrated_summary, clean_summary);
    assert_eq!(doc_summary, clean_summary);
    assert!(
        !clean_summary.columns["sessions"]
            .iter()
            .any(|(name, ..)| name == "last_admitted_batch_json")
    );
    Ok(())
}

#[test]
fn punctuation_and_operator_words_are_safe_fts_inputs() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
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
