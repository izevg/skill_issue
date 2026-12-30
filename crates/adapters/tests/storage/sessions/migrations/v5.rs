use std::path::Path;

use rusqlite::Connection;
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_adapters::sqlite_store::session_primary_key;
use skill_issue_application::{
    ApplicationError,
    ports::{RootKind, StateStorePort},
};
use skill_issue_domain::session::{BindingStatus, HarnessNamespace, ScopeKey, SessionRef};

use super::super::{
    TestResult,
    catalog::{inspect_canonical_schema, retrieval_root, write_custom_skill},
    database, index,
};
use super::{create_v2_db, stored_vs_vocab_token_counts};

pub(super) fn create_v4_db(path: &Path) -> TestResult<Connection> {
    let db = create_v2_db(path)?;
    db.execute_batch(
        "ALTER TABLE sessions DROP COLUMN last_admitted_batch_json;
         ALTER TABLE turn_reservations ADD COLUMN owner_expires_ms INTEGER;
         ALTER TABLE turn_reservations ADD COLUMN substantive INTEGER NOT NULL DEFAULT 1
            CHECK (substantive IN (0, 1));
         ALTER TABLE turn_reservations ADD COLUMN reset_pending INTEGER NOT NULL DEFAULT 0
            CHECK (reset_pending IN (0, 1));
         ALTER TABLE catalog_meta ADD COLUMN pending_cleanup INTEGER NOT NULL DEFAULT 0
            CHECK (pending_cleanup IN (0, 1));
         DROP INDEX IF EXISTS idx_touch_history_session;
         DROP TABLE IF EXISTS touch_history;
         CREATE TABLE endpoint_clocks (
            endpoint_key TEXT PRIMARY KEY,
            last_clock_ms INTEGER NOT NULL CHECK (last_clock_ms >= 0)
         );
         ALTER TABLE permit_clock DROP COLUMN last_clock_ms;
         PRAGMA user_version = 4;",
    )?;
    Ok(db)
}

#[test]
fn genuine_populated_v4_migrates_to_v5_with_exact_token_counts_and_recommendability_backfill()
-> TestResult {
    // Arrange
    let (dir, clean, clock) = database()?;
    let path = dir.path().join("populated-v4.db");
    let old = create_v4_db(&path)?;
    old.execute_batch(
        "INSERT INTO skill_roots VALUES ('global', 'global', NULL, '/skills', 10, 100);
         INSERT INTO skills(scope_root_id, skill_id, rel_path, canonical_dir, name, description,
            search_keywords, search_headings, search_body, is_active, content_fingerprint,
            file_sha256, body_bytes, token_estimate, mtime_ns, indexed_at_ms)
         VALUES
           ('global', 'repeated', 'r/SKILL.md', '/skills/r', 'rust rust', 'safe code',
            'cargo clippy', 'intro', 'body body body', 1, 'sha256:1', 'sha256:a', 30, 8, 1, 100),
           ('global', 'blank-desc', 'b/SKILL.md', '/skills/b', 'blank', '',
            '', '', 'quartzite token', 0, 'sha256:2', 'sha256:b', 16, 4, 1, 100),
           ('global', 'zero-tok', 'z/SKILL.md', '/skills/z', '---', '...',
            '', '', '!!!', 1, 'sha256:3', 'sha256:c', 6, 2, 1, 100),
           ('global', 'inactive-full', 'i/SKILL.md', '/skills/i', 'disabled', 'kept inactive',
            '', '', 'retired body', 0, 'sha256:4', 'sha256:d', 12, 3, 1, 100),
           ('global', 'deleted-later', 'd/SKILL.md', '/skills/d', 'temp', 'to delete',
            '', '', 'removed text', 1, 'sha256:5', 'sha256:e', 12, 3, 1, 100);
         DELETE FROM skills WHERE skill_id = 'deleted-later';",
    )?;
    drop(old);

    // Act
    let upgraded = SqliteStore::open_with_clock(&path, clock.clone())?;
    drop(upgraded);
    let reopened = SqliteStore::open_with_clock(&path, clock)?;
    let db = Connection::open(reopened.path())?;
    let actual_schema = inspect_canonical_schema(&db)?;
    let expected_schema = inspect_canonical_schema(&Connection::open(clean.path())?)?;
    let (stored_counts, expected_counts) = stored_vs_vocab_token_counts(&db)?;
    let flags: Vec<(String, i64, i64, i64)> = db
        .prepare(
            "SELECT skill_id, is_active, is_recommendable, indexed_token_count
             FROM skills ORDER BY skill_id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;

    // Assert
    assert_eq!(actual_schema, expected_schema);
    assert_eq!(stored_counts, expected_counts);
    assert_eq!(
        flags,
        [
            ("blank-desc".into(), 1, 0, 3),
            ("inactive-full".into(), 0, 0, 5),
            ("repeated".into(), 1, 1, 10),
            ("zero-tok".into(), 1, 1, 0),
        ]
    );
    Ok(())
}

#[test]
fn republish_and_non_fts_updates_keep_exact_token_counts_without_reindexing_fts() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let root_dir = dir.path().join("global-repub");
    write_custom_skill(
        &root_dir,
        "multi",
        "alpha alpha",
        "beta",
        "gamma",
        "# heading\nepsilon epsilon",
    )?;
    write_custom_skill(&root_dir, "zero", "---", "", "", "...")?;
    let global = retrieval_root(&root_dir, RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), std::slice::from_ref(&global))?;

    // Act
    write_custom_skill(&root_dir, "multi", "one two", "three", "", "four four four")?;
    index(&store, dir.path(), &[global])?;
    let db = Connection::open(store.path())?;
    let (stored_counts, expected_counts) = stored_vs_vocab_token_counts(&db)?;
    let before_changes = db.total_changes();
    db.execute(
        "UPDATE skills SET is_pinned = 1, is_muted = 1 WHERE skill_id = 'multi'",
        [],
    )?;
    let delta_changes = db.total_changes() - before_changes;

    // Assert: single-row non-FTS update touches exactly 1 row (zero FTS trigger delete+insert!).
    assert_eq!(stored_counts, expected_counts);
    assert_eq!(delta_changes, 1);
    Ok(())
}

fn seed_collision(db: &Connection, description: &str) -> TestResult {
    db.execute_batch(
        "UPDATE catalog_meta SET revision=7;
         INSERT INTO skill_roots VALUES ('global','global',NULL,'/global',10,100),
           ('project:main','project','/project','/local',100,100);",
    )?;
    db.execute("INSERT INTO skills(scope_root_id,skill_id,rel_path,canonical_dir,name,description,
           search_body,is_active,content_fingerprint,file_sha256,body_bytes,token_estimate,mtime_ns,indexed_at_ms)
        VALUES ('global','shared','shared/SKILL.md','/global/shared','Shared','Global','globalneedle',1,'old','sha256:a',10,2,1,100),
               ('project:main','shared','shared/SKILL.md','/local/shared','Shared',?1,'localneedle',0,'local','sha256:b',10,2,1,100)", [description])?;
    Ok(())
}

fn seed_delivery(db: &Connection, project: &str, host: &str) -> TestResult<SessionRef> {
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new(project, project),
        host,
    )?;
    let pk = session_primary_key(&session.key);
    db.execute(
        "INSERT INTO sessions(session_pk,harness_id,host_session_id,project_key,worktree_path,
        context_generation,created_at_ms,updated_at_ms) VALUES (?1,'\"Codex\"',?2,?3,?3,1,1,1)",
        rusqlite::params![pk, serde_json::json!({"Root":host}).to_string(), project],
    )?;
    db.execute(
        "INSERT INTO session_skill_states(session_pk,scope_root_id,skill_id,content_fingerprint,
        context_generation,delivery_state,delivered_via,updated_at_ms)
        VALUES (?1,'global','shared','old',1,'delivered','mcp',2)",
        [pk],
    )?;
    Ok(session)
}

#[test]
fn migrated_winner_change_fences_the_old_revision_and_invalidates_only_affected_delivery()
-> TestResult {
    // Arrange
    let (dir, _, clock) = database()?;
    let path = dir.path().join("sessions.db");
    let old = create_v4_db(&path)?;
    seed_collision(&old, "")?;
    let affected = seed_delivery(&old, "/project", "first")?;
    let unaffected = seed_delivery(&old, "/other", "second")?;
    drop(old);

    // Act
    let upgraded = SqliteStore::open_with_clock(&path, clock.clone())?;
    let stale = upgraded.list_pull_skills_at_revision("/project", 7);
    drop(upgraded);
    let reopened = SqliteStore::open_with_clock(&path, clock)?;
    let first = reopened
        .load_session_snapshot(&affected, 10_000)?
        .ok_or("missing first")?;
    let second = reopened
        .load_session_snapshot(&unaffected, 10_000)?
        .ok_or("missing second")?;

    // Assert
    assert_eq!(
        stale,
        Err(ApplicationError::SessionBindingConflict(
            "Catalog revision changed".into()
        ))
    );
    assert_eq!(first.catalog_revision, 8);
    assert_eq!(first.bindings[0].status, BindingStatus::Deactivated);
    assert_eq!(first.bindings[0].delivered_via, None);
    assert_eq!(second.catalog_revision, 8);
    assert_eq!(second.bindings[0].status, BindingStatus::Delivered);
    Ok(())
}

#[test]
fn failed_migration_rolls_back_flags_schema_and_session_transition() -> TestResult {
    // Arrange
    let (dir, _, clock) = database()?;
    let path = dir.path().join("rollback.db");
    let old = create_v4_db(&path)?;
    seed_collision(&old, "\t")?;
    seed_delivery(&old, "/project", "first")?;
    old.execute_batch(
        "CREATE TRIGGER fail_revision AFTER UPDATE OF revision ON catalog_meta
       BEGIN SELECT RAISE(ABORT,'publication failed'); END;",
    )?;

    // Act
    let result = SqliteStore::open_with_clock(&path, clock);
    let state: (u32, u64, bool, String, usize) = old.query_row(
        "SELECT (SELECT user_version FROM pragma_user_version), revision, is_active, delivery_state,
         (SELECT COUNT(*) FROM pragma_table_info('skills') WHERE name='indexed_token_count')
         FROM catalog_meta, skills, session_skill_states WHERE skills.scope_root_id='project:main'",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;

    // Assert
    assert_eq!(
        result.err(),
        Some(ApplicationError::StoreUnavailable(
            "publication failed".into()
        ))
    );
    assert_eq!(state, (4, 7, false, "delivered".into(), 0));
    Ok(())
}

fn winner_flags(store: &SqliteStore) -> TestResult<(String, bool, bool)> {
    let row = store
        .load_skill_record("/project", "shared")?
        .ok_or("no winner")?;
    Ok((row.key.scope_root_id, row.available, row.recommendable))
}

fn check_blank_upgrade(description: &str) -> TestResult {
    // Arrange
    let (dir, fresh, clock) = database()?;
    let path = dir.path().join("whitespace.db");
    seed_collision(&create_v4_db(&path)?, description)?;
    let global = dir.path().join("global");
    let local = dir.path().join("local");
    write_custom_skill(&global, "shared", "Shared", "Global", "", "globalneedle")?;
    std::fs::create_dir_all(local.join("shared"))?;
    let quoted = serde_json::to_string(description)?;
    std::fs::write(
        local.join("shared/SKILL.md"),
        format!("---\nname: Shared\ndescription: {quoted}\nkeywords: []\n---\nlocalneedle\n"),
    )?;
    index(
        &fresh,
        dir.path(),
        &[
            retrieval_root(&global, RootKind::Global, "global", 10, None)?,
            retrieval_root(
                &local,
                RootKind::Project,
                "project:main",
                100,
                Some("/project"),
            )?,
        ],
    )?;
    let expected = winner_flags(&fresh)?;

    // Act
    let upgraded = SqliteStore::open_with_clock(&path, clock)?;
    let actual = winner_flags(&upgraded)?;
    let hidden = upgraded.query_lexical_candidates("/project", "globalneedle")?;
    let visible =
        upgraded.query_pull_lexical_candidates_at_revision("/project", "localneedle", 8)?;

    // Assert
    assert_eq!(expected, ("project:main".into(), true, false));
    assert_eq!(actual, expected);
    assert!(hidden.is_empty());
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].record.key.scope_root_id, "project:main");
    Ok(())
}

#[test]
fn empty_override_matches_fresh_winner() -> TestResult {
    check_blank_upgrade("")
}
#[test]
fn tab_override_matches_fresh_winner() -> TestResult {
    check_blank_upgrade("\t")
}
#[test]
fn newline_override_matches_fresh_winner() -> TestResult {
    check_blank_upgrade("\n")
}
#[test]
fn nbsp_override_matches_fresh_winner() -> TestResult {
    check_blank_upgrade("\u{00a0}")
}

#[test]
fn winner_change_closes_pending_native_origin_on_disk() -> TestResult {
    // Arrange
    let (dir, _, clock) = database()?;
    let path = dir.path().join("native.db");
    let old = create_v4_db(&path)?;
    seed_collision(&old, "\u{00a0}")?;
    seed_delivery(&old, "/project", "reader")?;
    old.execute_batch(
        "UPDATE session_skill_states SET delivery_state='load_requested', delivered_via=NULL,
            pending_channel='native_read', pending_tool_id='tool-1', last_invocation_id='42',
            pending_total_bytes=10, pending_file_sha256='sha256:a', pending_deadline_ms=20000,
            pending_is_full=1;
         INSERT INTO native_origins SELECT session_pk,1,'tool-1',42,NULL FROM sessions;",
    )?;

    // Act
    let upgraded = SqliteStore::open_with_clock(&path, clock)?;
    drop(upgraded);
    let terminal: String = old.query_row(
        "SELECT terminal FROM native_origins WHERE tool_id='tool-1'",
        [],
        |row| row.get(0),
    )?;

    // Assert
    assert_eq!(terminal, r#""failed""#);
    Ok(())
}

#[test]
fn backfill_failure_leaves_v4_retryable() -> TestResult {
    // Arrange
    let (dir, _, clock) = database()?;
    let path = dir.path().join("backfill.db");
    let old = create_v4_db(&path)?;
    seed_collision(&old, "\n")?;
    old.execute_batch(
        "CREATE TRIGGER fail_counts BEFORE UPDATE OF indexed_token_count ON skills
        BEGIN SELECT RAISE(ABORT,'backfill failed'); END;",
    )?;

    // Act
    let failure = SqliteStore::open_with_clock(&path, clock.clone()).err();
    let version: u32 = old.pragma_query_value(None, "user_version", |row| row.get(0))?;
    old.execute_batch("DROP TRIGGER fail_counts;")?;
    let retried = SqliteStore::open_with_clock(&path, clock)?;
    let rev = retried.health_check()?.catalog_revision;
    let (actual, expected) = stored_vs_vocab_token_counts(&old)?;

    // Assert
    assert_eq!(
        failure,
        Some(ApplicationError::StoreUnavailable("backfill failed".into()))
    );
    assert_eq!(version, 4);
    assert_eq!(rev, 8);
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn count_only_upgrade_preserves_the_revision() -> TestResult {
    // Arrange
    let (dir, _, clock) = database()?;
    let path = dir.path().join("unchanged.db");
    seed_collision(&create_v4_db(&path)?, "Disabled")?;

    // Act
    let upgraded = SqliteStore::open_with_clock(&path, clock)?;
    let revision = upgraded.health_check()?.catalog_revision;

    // Assert
    assert_eq!(revision, 7);
    Ok(())
}
