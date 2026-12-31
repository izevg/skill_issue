//! SQLite v6 -> v7 idempotent migration and delivery_identity invariance tests.

use rusqlite::Connection;
use skill_issue_adapters::sqlite_store::{SqliteStore, session_primary_key};
use skill_issue_application::ports::{RootKind, StateStorePort};
use skill_issue_domain::retrieval::{ANALYZER_VERSION, GLOSSARY_VERSION};
use skill_issue_domain::session::{
    BindingStatus, HarnessNamespace, ScopeKey, SessionRef, SkillKey,
};

use super::{TestResult, open_temp_store, publish_roots, root_descriptor, write_skill_md};

const V6_MINIMAL_DDL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE skill_roots (
    scope_root_id TEXT PRIMARY KEY,
    scope_kind TEXT NOT NULL CHECK (scope_kind IN ('global', 'project', 'extra')),
    project_key TEXT,
    root_path TEXT NOT NULL UNIQUE,
    priority INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    portable_namespace TEXT,
    CHECK ((scope_kind = 'global' AND project_key IS NULL AND priority = 10)
        OR (scope_kind = 'extra' AND priority = 50)
        OR (scope_kind = 'project' AND project_key IS NOT NULL AND priority = 100))
);
CREATE UNIQUE INDEX idx_only_global_root ON skill_roots(scope_kind) WHERE scope_kind = 'global';
CREATE TABLE catalog_meta (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    pending_cleanup INTEGER NOT NULL DEFAULT 0 CHECK (pending_cleanup IN (0, 1)),
    alias_set_digest TEXT NOT NULL DEFAULT '',
    overlay_json TEXT
);
INSERT INTO catalog_meta(singleton, revision, alias_set_digest) VALUES (1, 9, 'sha256:ovl');
CREATE TABLE skills (
    rowid_id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope_root_id TEXT NOT NULL REFERENCES skill_roots(scope_root_id) ON DELETE CASCADE,
    skill_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    canonical_dir TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    keywords_json TEXT NOT NULL DEFAULT '[]',
    tags_json TEXT NOT NULL DEFAULT '[]',
    requires_json TEXT NOT NULL DEFAULT '[]',
    conflicts_json TEXT NOT NULL DEFAULT '[]',
    version TEXT NOT NULL DEFAULT '0.0.0',
    is_workflow_skill INTEGER NOT NULL DEFAULT 0,
    is_active INTEGER NOT NULL DEFAULT 1,
    content_fingerprint TEXT NOT NULL,
    file_sha256 TEXT NOT NULL,
    body_bytes INTEGER NOT NULL,
    search_keywords TEXT NOT NULL DEFAULT '',
    search_headings TEXT NOT NULL DEFAULT '',
    search_body TEXT NOT NULL DEFAULT '',
    token_estimate INTEGER NOT NULL,
    heading_index_json TEXT NOT NULL DEFAULT '[]',
    resources_json TEXT NOT NULL DEFAULT '[]',
    is_pinned INTEGER NOT NULL DEFAULT 0,
    is_muted INTEGER NOT NULL DEFAULT 0,
    mtime_ns INTEGER NOT NULL,
    indexed_at_ms INTEGER NOT NULL,
    indexed_token_count INTEGER NOT NULL DEFAULT 0,
    is_recommendable INTEGER NOT NULL DEFAULT 1,
    text_digest TEXT NOT NULL DEFAULT '',
    roles_json TEXT NOT NULL DEFAULT '[]',
    domain TEXT,
    aliases_json TEXT NOT NULL DEFAULT '[]',
    overlay_status TEXT NOT NULL DEFAULT 'none' CHECK (overlay_status IN ('none', 'active', 'quarantined')),
    evidence_status TEXT,
    UNIQUE (scope_root_id, skill_id),
    UNIQUE (scope_root_id, canonical_dir)
);
CREATE INDEX idx_skills_active_lookup ON skills(skill_id, is_active, scope_root_id);
CREATE VIRTUAL TABLE skills_fts USING fts5(
    scope_root_id UNINDEXED, skill_id UNINDEXED, name, description, keywords, headings, body_text,
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE VIRTUAL TABLE skills_fts_vocab USING fts5vocab(skills_fts, instance);
CREATE TRIGGER trg_skills_fts_insert AFTER INSERT ON skills BEGIN
    INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name, description, keywords, headings, body_text)
    VALUES (new.rowid_id, new.scope_root_id, new.skill_id, new.name, new.description,
            new.search_keywords, new.search_headings, new.search_body);
END;
CREATE TRIGGER trg_skills_fts_update AFTER UPDATE OF scope_root_id, skill_id, name, description, search_keywords, search_headings, search_body ON skills BEGIN
    DELETE FROM skills_fts WHERE rowid = old.rowid_id;
    INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name, description, keywords, headings, body_text)
    VALUES (new.rowid_id, new.scope_root_id, new.skill_id, new.name, new.description,
            new.search_keywords, new.search_headings, new.search_body);
END;
CREATE TRIGGER trg_skills_fts_delete AFTER DELETE ON skills BEGIN
    DELETE FROM skills_fts WHERE rowid = old.rowid_id;
END;
CREATE TABLE sessions (
    session_pk TEXT PRIMARY KEY,
    harness_id TEXT NOT NULL,
    host_session_id TEXT NOT NULL,
    project_key TEXT NOT NULL,
    worktree_path TEXT NOT NULL,
    context_generation INTEGER NOT NULL DEFAULT 1,
    active_phase TEXT NOT NULL DEFAULT 'idle',
    semantic_anchor_json TEXT,
    last_topic_sig_json TEXT,
    project_ctx_hash TEXT,
    parent_session_pk TEXT REFERENCES sessions(session_pk) ON DELETE SET NULL,
    is_pinned INTEGER NOT NULL DEFAULT 0,
    muted_skills_json TEXT NOT NULL DEFAULT '[]',
    pinned_skills_json TEXT NOT NULL DEFAULT '[]',
    next_turn_seq INTEGER NOT NULL DEFAULT 1 CHECK (next_turn_seq >= 1),
    posts_sent INTEGER NOT NULL DEFAULT 0 CHECK (posts_sent >= 0),
    last_prompt_event_ts_ms INTEGER NOT NULL DEFAULT -1,
    last_applied_turn_seq INTEGER NOT NULL DEFAULT 0,
    last_admitted_batch_key TEXT,
    last_admitted_ms INTEGER NOT NULL DEFAULT -1,
    topic_reset_pending INTEGER NOT NULL DEFAULT 1 CHECK (topic_reset_pending IN (0, 1)),
    touch_strong_mask INTEGER NOT NULL DEFAULT 0,
    touch_weak_mask INTEGER NOT NULL DEFAULT 0,
    touch_covered_mask INTEGER NOT NULL DEFAULT 0,
    touch_revision INTEGER NOT NULL DEFAULT 0 CHECK (touch_revision >= 0),
    touch_expires_ms INTEGER NOT NULL DEFAULT 0,
    watermark_ms INTEGER NOT NULL DEFAULT -1,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    UNIQUE (harness_id, host_session_id)
);
CREATE TABLE session_skill_states (
    session_pk TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    scope_root_id TEXT NOT NULL,
    skill_id TEXT NOT NULL,
    content_fingerprint TEXT NOT NULL,
    context_generation INTEGER NOT NULL,
    delivery_state TEXT NOT NULL,
    last_invocation_id TEXT,
    pending_channel TEXT,
    pending_file_sha256 TEXT,
    pending_total_bytes INTEGER,
    pending_is_full INTEGER,
    pending_deadline_ms INTEGER,
    re_entry_armed INTEGER NOT NULL DEFAULT 0,
    last_recommended_turn_seq INTEGER,
    last_applied_turn_seq INTEGER NOT NULL DEFAULT 0,
    last_probability_bps INTEGER,
    ema_probability_bps INTEGER,
    last_tier TEXT,
    last_verdict_status TEXT,
    last_reason TEXT,
    delivered_via TEXT,
    delivered_at_ms INTEGER,
    recommended_at_ms INTEGER,
    recommended_count INTEGER NOT NULL DEFAULT 0,
    pending_tool_id TEXT,
    score_eligible INTEGER,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_pk, scope_root_id, skill_id)
);
CREATE TABLE turn_reservations (
    session_pk TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    context_generation INTEGER NOT NULL,
    turn_key TEXT NOT NULL,
    turn_seq INTEGER NOT NULL,
    prompt_event_id TEXT NOT NULL,
    event_ts_ms INTEGER NOT NULL,
    request_sha256 TEXT NOT NULL,
    scorer_owner TEXT,
    catalog_revision INTEGER NOT NULL,
    finalized INTEGER NOT NULL DEFAULT 0,
    turn_posts_sent INTEGER NOT NULL DEFAULT 0,
    owner_expires_ms INTEGER,
    substantive INTEGER NOT NULL DEFAULT 1,
    reset_pending INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_pk, context_generation, turn_key)
);
CREATE TABLE local_replay_attestations (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    corpus_digest TEXT NOT NULL,
    rules_digest TEXT NOT NULL,
    alias_digest TEXT NOT NULL,
    test_set_digest TEXT NOT NULL,
    attested_at_ms INTEGER NOT NULL CHECK (attested_at_ms >= 0)
);
CREATE TABLE processed_events (
    session_pk TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    event_id TEXT NOT NULL,
    event_kind TEXT NOT NULL,
    event_ts_ms INTEGER NOT NULL CHECK (event_ts_ms >= 0),
    PRIMARY KEY (session_pk, event_id)
);
CREATE TABLE native_origins (
    session_pk TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    tool_id TEXT NOT NULL,
    invocation_id INTEGER NOT NULL,
    terminal TEXT,
    PRIMARY KEY(session_pk, generation, tool_id)
);
CREATE TABLE verdict_ledger (
    session_pk TEXT NOT NULL REFERENCES sessions(session_pk) ON DELETE CASCADE,
    turn_key TEXT NOT NULL,
    context_generation INTEGER NOT NULL,
    turn_seq INTEGER NOT NULL,
    status TEXT NOT NULL,
    method TEXT NOT NULL,
    reason TEXT NOT NULL DEFAULT '',
    required_json TEXT NOT NULL DEFAULT '[]',
    optional_json TEXT NOT NULL DEFAULT '[]',
    latency_ms REAL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_pk, context_generation, turn_key)
);
CREATE TABLE state_events (
    event_seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_pk TEXT,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE state_event_bounds (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    pruned_through INTEGER NOT NULL DEFAULT 0
);
INSERT INTO state_event_bounds(singleton) VALUES (1);
PRAGMA user_version = 6;
"#;

#[test]
fn populated_v6_migrates_idempotently_to_v7_preserving_sessions_and_governance() -> TestResult {
    // Arrange
    let (dir, _, clock) = open_temp_store()?;
    let path = dir.path().join("v6-populated.db");
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj"),
        "sess-v6",
    )?;
    let pk = session_primary_key(&session.key);
    let old = Connection::open(&path)?;
    old.execute_batch(V6_MINIMAL_DDL)?;
    old.execute_batch(&format!(
        "INSERT INTO skill_roots VALUES ('global', 'global', NULL, '/skills', 10, 100, 'global');
         INSERT INTO skills(scope_root_id, skill_id, rel_path, canonical_dir, name, description,
            search_keywords, search_headings, search_body, is_active, is_recommendable,
            indexed_token_count, content_fingerprint, file_sha256, body_bytes, token_estimate,
            mtime_ns, indexed_at_ms, text_digest, domain, overlay_status)
         VALUES ('global', 'sql-mig', 'sql-mig/SKILL.md', '/skills/sql-mig', 'SQL', 'Migrations',
            'sql', '', 'postgres migration body', 1, 1, 6, 'sha256:fp-v6', 'sha256:txt-v6', 24, 6,
            1, 100, 'sha256:txt-v6', 'database', 'active');
         INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, created_at_ms, updated_at_ms)
         VALUES ('{pk}', '\"Codex\"', '{{\"Root\":\"sess-v6\"}}', '/proj', '/proj', 1, 1, 1);
         INSERT INTO session_skill_states(session_pk, scope_root_id, skill_id, content_fingerprint,
            context_generation, delivery_state, delivered_via, updated_at_ms)
         VALUES ('{pk}', 'global', 'sql-mig', 'sha256:fp-v6', 1, 'delivered', 'mcp', 2);
         INSERT INTO local_replay_attestations VALUES (1, 'c1', 'r1', 'a1', 't1', 500);"
    ))?;
    drop(old);

    // Verify the upgrade before a v7 reopen can repair missing analysis.
    let first = SqliteStore::open_with_clock(&path, clock.clone())?;
    assert_migrated_catalog(&first, &session)?;
    drop(first);
    let reopened = SqliteStore::open_with_clock(&path, clock)?;
    assert_migrated_catalog(&reopened, &session)
}

fn assert_migrated_catalog(store: &SqliteStore, session: &SessionRef) -> TestResult {
    let db = Connection::open(store.path())?;
    let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let snap = store
        .load_session_snapshot(session, 10_000)?
        .ok_or("missing session snapshot")?;
    let attestation = store.load_local_replay_attestation()?;
    let hits = store.query_lexical_candidates("/proj", "postgres")?;
    let ru_hits = store.query_lexical_candidates("/proj", "миграция")?;
    // The infinitive has no legacy translation and needs a populated FTS analysis column.
    let concept_hits = store.query_lexical_candidates("/proj", "мигрировать")?;
    let versions = store.load_analyzer_versions()?;
    let analysis: String = db.query_row(
        "SELECT search_analysis FROM skills WHERE skill_id = 'sql-mig'",
        [],
        |r| r.get(0),
    )?;
    let key = SkillKey::new("global", "sql-mig", "sha256:fp-v6");

    // Assert
    assert_eq!(version, 8);
    assert_eq!(snap.catalog_revision, 9);
    assert_eq!(snap.bindings.len(), 1);
    assert_eq!(snap.bindings[0].key, key);
    assert_eq!(snap.bindings[0].status, BindingStatus::Delivered);
    assert!(!analysis.is_empty());
    assert_eq!(versions, (ANALYZER_VERSION.into(), GLOSSARY_VERSION.into()));
    assert_eq!(attestation.map(|a| a.corpus_digest), Some("c1".into()));
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].record.key.skill_id, "sql-mig");
    assert_eq!(ru_hits.len(), 1);
    assert_eq!(ru_hits[0].record.key, key);
    assert_eq!(concept_hits.len(), 1);
    assert_eq!(concept_hits[0].record.key, key);
    assert_eq!(concept_hits[0].evidence.bm25, 0.0);
    assert_eq!(concept_hits[0].evidence.concept_signal_bps, 2_200);
    Ok(())
}

#[test]
fn stale_analyzer_pins_rebuild_search_analysis_on_reopen_without_republishing() -> TestResult {
    // Arrange
    let (dir, store, clock) = open_temp_store()?;
    let root_dir = dir.path().join("global");
    write_skill_md(
        &root_dir,
        "sql-mig",
        "SQL Migrations",
        "Reversible PostgreSQL migrations",
        &["sql", "migration"],
        "Use reversible DDL migrations.",
    )?;
    let global = root_descriptor(&root_dir, RootKind::Global, "global", 10, None)?;
    let rev = publish_roots(&store, dir.path(), &[global])?;
    let initial = store
        .load_skill_record("/proj", "sql-mig")?
        .ok_or("missing skill")?;
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj"),
        "sess-stale-pin",
    )?;
    let pk = session_primary_key(&session.key);
    let raw = Connection::open(store.path())?;
    raw.execute_batch(&format!(
        "INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, created_at_ms, updated_at_ms)
         VALUES ('{pk}', '\"Codex\"', '{{\"Root\":\"sess-stale-pin\"}}', '/proj', '/proj', 1, 1, 1);
         INSERT INTO session_skill_states(session_pk, scope_root_id, skill_id, content_fingerprint,
            context_generation, delivery_state, delivered_via, updated_at_ms)
         VALUES ('{pk}', 'global', 'sql-mig', '{}', 1, 'delivered', 'mcp', 2);
         UPDATE skills SET search_analysis = '' WHERE skill_id = 'sql-mig';
         UPDATE catalog_meta SET analyzer_version = 'stale-v0', glossary_version = 'stale-g0'
          WHERE singleton = 1;",
        initial.key.version_hash
    ))?;
    drop(raw);
    let db_path = store.path().to_path_buf();
    drop(store);

    // Act
    let reopened = SqliteStore::open_with_clock(&db_path, clock)?;
    let ru_hits = reopened.query_lexical_candidates("/proj", "мигрировать")?;
    let versions = reopened.load_analyzer_versions()?;
    let after = reopened
        .load_skill_record("/proj", "sql-mig")?
        .ok_or("missing skill after reopen")?;
    let snap = reopened
        .load_session_snapshot(&session, 10_000)?
        .ok_or("missing session snapshot")?;

    // Assert
    assert_eq!(ru_hits.len(), 1);
    assert_eq!(ru_hits[0].record.key.skill_id, "sql-mig");
    assert_eq!(versions, (ANALYZER_VERSION.into(), GLOSSARY_VERSION.into()));
    assert_eq!(after.key.version_hash, initial.key.version_hash);
    assert_eq!(snap.catalog_revision, rev);
    assert_eq!(snap.bindings[0].status, BindingStatus::Delivered);
    Ok(())
}

#[test]
fn analyzer_and_glossary_version_updates_preserve_delivery_identity() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root_dir = dir.path().join("global");
    write_skill_md(
        &root_dir,
        "sql-mig",
        "SQL Migrations",
        "Reversible PostgreSQL migrations",
        &["sql", "migration"],
        "Use reversible DDL migrations.",
    )?;
    let global = root_descriptor(&root_dir, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), std::slice::from_ref(&global))?;
    let initial = store
        .load_skill_record("/proj", "sql-mig")?
        .ok_or("missing initial skill")?;
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj"),
        "sess-identity",
    )?;
    let pk = session_primary_key(&session.key);
    let db = Connection::open(store.path())?;
    db.execute_batch(&format!(
        "INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, created_at_ms, updated_at_ms)
         VALUES ('{pk}', '\"Codex\"', '{{\"Root\":\"sess-identity\"}}', '/proj', '/proj', 1, 1, 1);
         INSERT INTO session_skill_states(session_pk, scope_root_id, skill_id, content_fingerprint,
            context_generation, delivery_state, delivered_via, updated_at_ms)
         VALUES ('{pk}', 'global', 'sql-mig', '{}', 1, 'delivered', 'mcp', 2);
         UPDATE catalog_meta SET analyzer_version = 'old-analyzer', glossary_version = 'old-glossary'
          WHERE singleton = 1;",
        initial.key.version_hash
    ))?;
    drop(db);

    // Act
    publish_roots(&store, dir.path(), &[global])?;
    let updated = store
        .load_skill_record("/proj", "sql-mig")?
        .ok_or("missing updated skill")?;
    let versions = store.load_analyzer_versions()?;
    let snap = store
        .load_session_snapshot(&session, 10_000)?
        .ok_or("missing session snapshot")?;

    // Assert
    assert_eq!(versions, (ANALYZER_VERSION.into(), GLOSSARY_VERSION.into()));
    assert_eq!(updated.key.version_hash, initial.key.version_hash);
    assert_eq!(snap.bindings[0].status, BindingStatus::Delivered);
    Ok(())
}
