use crate::sqlite_store::SqliteStore;
use rusqlite::{
    Connection,
    trace::{TraceEvent, TraceEventCodes},
};
use skill_issue_application::{
    ports::StateStorePort, scoring::key_builder::select_semantic_shortlist,
};
use std::cell::Cell;

type TestResult = Result<(), Box<dyn std::error::Error>>;

thread_local! {
    static STATEMENTS: Cell<usize> = const { Cell::new(0) };
    static DECODED: Cell<usize> = const { Cell::new(0) };
}

pub(in crate::sqlite_store) fn observe_queries(db: &Connection) {
    db.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(|event| {
            if let TraceEvent::Stmt(_, sql) = event
                && (sql.trim_start().starts_with("SELECT") || sql.trim_start().starts_with("WITH"))
            {
                STATEMENTS.set(STATEMENTS.get() + 1);
            }
        }),
    );
}

pub(in crate::sqlite_store) fn record_decode() {
    DECODED.set(DECODED.get() + 1);
}

fn seed_winners(dir: &tempfile::TempDir) -> Result<SqliteStore, Box<dyn std::error::Error>> {
    let store = SqliteStore::open(dir.path().join("cost.db"))?;
    store.write(|db| {
        // Each FTS document has one name token, one description token and two body tokens.
        db.execute_batch("INSERT INTO skill_roots VALUES ('global','global',NULL,'/root',10,1,'global');
            WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<1000)
            INSERT INTO skills(scope_root_id,skill_id,rel_path,canonical_dir,name,description,
              search_body,content_fingerprint,file_sha256,body_bytes,token_estimate,mtime_ns,indexed_at_ms,
              indexed_token_count)
            SELECT 'global',printf('w%04d',i),'skill',i,'Doc','Guide',
              CASE i WHEN 1 THEN 'common sparse' ELSE 'common plain' END,
              i,'digest',10,3,1,1,4 FROM seq;").map_err(crate::sqlite_store::sql_error)
    })?;
    Ok(store)
}

#[test]
fn current_revision_hydrates_fifteen_keys_in_requested_order() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = seed_winners(&dir)?;
    let (revision, rows) = store.list_eligible_skills_with_revision("/project")?;
    let keys: Vec<_> = rows.into_iter().take(15).rev().map(|r| r.key).collect();

    // Act
    let selected = store.hydrate_winners_at_revision("/project", revision, &keys)?;
    let actual: Vec<_> = selected.into_iter().map(|r| r.key).collect();

    // Assert
    assert_eq!(actual.len(), 15);
    assert_eq!(actual, keys);
    Ok(())
}

#[test]
fn hydration_order_survives_reversed_unordered_sqlite_scans() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = seed_winners(&dir)?;
    let (revision, rows) = store.list_eligible_skills_with_revision("/project")?;
    let keys: Vec<_> = rows
        .into_iter()
        .rev()
        .step_by(7)
        .take(15)
        .map(|r| r.key)
        .collect();

    // Act
    let records = store.read_at_revision(revision, |db| {
        db.pragma_update(None, "reverse_unordered_selects", true)
            .map_err(crate::sqlite_store::sql_error)?;
        super::hydrate(db, "/project", &keys)
    })?;
    let actual: Vec<_> = records.into_iter().map(|r| r.key).collect();

    // Assert
    assert_eq!(actual, keys);
    Ok(())
}

fn check_read_cost(query: &str, cap: usize, expected: &[&str]) -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = seed_winners(&dir)?;
    STATEMENTS.set(0);
    DECODED.set(0);

    // Act
    let (rev, rows) = store.list_eligible_skills_with_revision("/project")?;
    let chosen = select_semantic_shortlist(&store, "/project", query, cap, rev, rows)?;
    let ids: Vec<_> = chosen.iter().map(|row| row.key.skill_id.as_str()).collect();
    let counts = (STATEMENTS.get(), DECODED.get());

    // Assert
    // Three revision reads, two narrow projections, exact and prefix scans, one batch.
    assert_eq!(ids, expected);
    assert_eq!(counts, (8, expected.len()));
    Ok(())
}

#[test]
fn common_term_hydrates_only_the_top_key_of_one_thousand() -> TestResult {
    check_read_cost("common", 1, &["w0001"])
}

#[test]
fn common_term_hydrates_multiple_keys_in_one_query() -> TestResult {
    check_read_cost("common", 3, &["w0001", "w0002", "w0003"])
}

#[test]
fn sparse_term_hydrates_only_the_single_positive_key() -> TestResult {
    check_read_cost("sparse", 64, &["w0001"])
}
