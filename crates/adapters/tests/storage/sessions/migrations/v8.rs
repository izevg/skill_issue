use rusqlite::Connection;
use skill_issue_adapters::sqlite_store::{SqliteStore, session_primary_key};
use skill_issue_application::ports::{
    ClockPort, LifecycleTransition, SessionEventMeta, StateStorePort,
};
use skill_issue_domain::session::{
    BindingStatus, HarnessNamespace, SESSION_RETIRE_TTL_MS, ScopeKey, SessionRef,
    is_valid_session_token,
};

use super::super::{TestResult, catalog::inspect_canonical_schema, database};

#[test]
fn reopening_current_schema_does_not_write_the_version_again() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let observer = Connection::open(store.path())?;
    let revision = || observer.pragma_query_value(None, "data_version", |r| r.get::<_, u64>(0));
    let before = revision()?;

    // Act
    SqliteStore::open_with_clock(store.path(), clock)?;
    let after = revision()?;

    // Assert
    assert_eq!(after, before);
    Ok(())
}

#[test]
fn reopening_rebuilds_analysis_when_either_version_is_stale() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    crate::sessions::indexed_session(&store, dir.path())?;
    let canonical = store.load_analyzer_versions()?;
    let db = Connection::open(store.path())?;
    let changes = [
        "UPDATE catalog_meta SET analyzer_version = 'outdated'",
        "UPDATE catalog_meta SET glossary_version = 'outdated'",
    ];
    let reopen = |sql| -> TestResult<_> {
        db.execute(sql, [])?;
        SqliteStore::open_with_clock(store.path(), clock.clone())?
            .load_analyzer_versions()
            .map_err(Into::into)
    };

    // Act
    let versions = changes
        .map(reopen)
        .into_iter()
        .collect::<TestResult<Vec<_>>>()?;

    // Assert
    assert_eq!(versions, [canonical.clone(), canonical]);
    Ok(())
}

fn create_v7_db(path: &std::path::Path, clean_path: &std::path::Path) -> TestResult<Connection> {
    std::fs::copy(clean_path, path)?;
    let db = Connection::open(path)?;
    db.execute_batch(
        "DROP INDEX IF EXISTS idx_session_delivery_tokens_session;
         DROP TABLE IF EXISTS session_delivery_tokens;
         PRAGMA user_version = 7;",
    )?;
    Ok(db)
}

fn seed_v7_rows(conn: &Connection, session: &SessionRef) -> TestResult {
    let pk = session_primary_key(&session.key);
    conn.execute_batch(&format!(
        "UPDATE catalog_meta SET revision = 5 WHERE singleton = 1;
         INSERT INTO skill_roots VALUES ('global', 'global', NULL, '/skills', 10, 100, 'global');
         INSERT INTO skills(scope_root_id, skill_id, rel_path, canonical_dir, name, description,
            search_keywords, search_headings, search_body, is_active, is_recommendable,
            indexed_token_count, content_fingerprint, file_sha256, body_bytes, token_estimate,
            mtime_ns, indexed_at_ms, text_digest)
         VALUES ('global', 'sql-opt', 'sql-opt/SKILL.md', '/skills/sql-opt', 'SQL', 'Tune SQL',
            'sql', '', 'body', 1, 1, 4, 'sha256:fp-v7', 'sha256:sha-v7', 20, 5, 1, 100, 'sha256:sha-v7');
         INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, created_at_ms, updated_at_ms)
         VALUES ('{pk}', '\"Codex\"', '{{\"Root\":\"sess-v7\"}}', '/proj', '/proj', 1, 1, 1);
         INSERT INTO session_skill_states(session_pk, scope_root_id, skill_id, content_fingerprint,
            context_generation, delivery_state, delivered_via, updated_at_ms)
         VALUES ('{pk}', 'global', 'sql-opt', 'sha256:fp-v7', 1, 'delivered', 'mcp', 2);"
    ))?;
    Ok(())
}

#[test]
fn populated_v7_migrates_idempotently_to_v8_preserving_sessions_and_skills() -> TestResult {
    // Arrange
    let (dir, clean, clock) = database()?;
    let path = dir.path().join("populated-v7.db");
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj"),
        "sess-v7",
    )?;
    let old = create_v7_db(&path, clean.path())?;
    seed_v7_rows(&old, &session)?;
    drop(old);

    // Act
    let first_open = SqliteStore::open_with_clock(&path, clock.clone())?;
    let minted = first_open
        .ensure_session_delivery_token(&session, 10_000)?
        .ok_or("missing minted token on migrated v8 db")?;
    drop(first_open);
    let reopened = SqliteStore::open_with_clock(&path, clock)?;
    let resolved = reopened.resolve_session_delivery_token(&minted, 10_001)?;
    let snap = reopened
        .load_session_snapshot(&session, 10_000)?
        .ok_or("missing migrated session")?;
    let migrated_db = Connection::open(reopened.path())?;
    let schema_version: u32 = migrated_db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let migrated_schema = inspect_canonical_schema(&migrated_db)?;
    let reference_schema = inspect_canonical_schema(&Connection::open(clean.path())?)?;

    // Assert
    assert_eq!(schema_version, 8);
    assert_eq!(migrated_schema, reference_schema);
    assert_eq!(snap.catalog_revision, 5);
    assert_eq!(snap.bindings[0].status, BindingStatus::Delivered);
    assert!(is_valid_session_token(&minted));
    assert_eq!(resolved, Some(session));
    Ok(())
}

#[test]
fn delivery_tokens_are_idempotent_generation_bound_and_cascade_deleted() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj/wt"),
        "tok-session",
    )?;
    let missing = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj/wt"),
        "absent-session",
    )?;
    store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: session.clone(),
        source_id: "start-1".into(),
        event_ts_ms: 100,
    }))?;

    // Act: mint twice for gen 1, compact to gen 2, mint for gen 2, then prune session.
    let absent_token = store.ensure_session_delivery_token(&missing, 100)?;
    let gen1_first = store
        .ensure_session_delivery_token(&session, 100)?
        .ok_or("missing gen1 token")?;
    let gen1_second = store
        .ensure_session_delivery_token(&session, 150)?
        .ok_or("missing repeat gen1 token")?;
    let resolved_gen1 = store.resolve_session_delivery_token(&gen1_first, 150)?;
    store.apply_lifecycle(&LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: session.clone(),
            source_id: "compact-1".into(),
            event_ts_ms: 200,
        },
        expected_gen: 1,
    })?;
    let gen2_session = session.with_generation(2);
    let stale_gen1_mint = store.ensure_session_delivery_token(&session, 250)?;
    let stale_gen1_resolve = store.resolve_session_delivery_token(&gen1_first, 250)?;
    let gen2_token = store
        .ensure_session_delivery_token(&gen2_session, 250)?
        .ok_or("missing gen2 token")?;
    let resolved_gen2 = store.resolve_session_delivery_token(&gen2_token, 260)?;
    let bad_syntax_resolve = store.resolve_session_delivery_token("not-a-token", 260)?;
    let unknown_resolve =
        store.resolve_session_delivery_token("st_ffffffffffffffffffffffffffffffff", 260)?;

    clock.set(clock.now_ms() + u64::try_from(SESSION_RETIRE_TTL_MS)?);
    let pruned = store.prune_sessions()?;
    let after_prune_resolve = store.resolve_session_delivery_token(&gen2_token, 300)?;
    let db = Connection::open(store.path())?;
    let remaining_tokens: u64 =
        db.query_row("SELECT COUNT(*) FROM session_delivery_tokens", [], |r| {
            r.get(0)
        })?;

    // Assert
    assert_eq!(absent_token, None);
    assert!(is_valid_session_token(&gen1_first));
    assert_eq!(gen1_first, gen1_second);
    assert_eq!(resolved_gen1, Some(session));
    assert_eq!(stale_gen1_mint, None);
    assert_eq!(stale_gen1_resolve, None);
    assert!(is_valid_session_token(&gen2_token));
    assert_ne!(gen1_first, gen2_token);
    assert_eq!(resolved_gen2, Some(gen2_session));
    assert_eq!(bad_syntax_resolve, None);
    assert_eq!(unknown_resolve, None);
    assert_eq!(pruned, 1);
    assert_eq!(after_prune_resolve, None);
    assert_eq!(remaining_tokens, 0);
    Ok(())
}
