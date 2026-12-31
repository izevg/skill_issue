//! Versioned SQLite schema migrations (v1..v8) and verified WAL/VACUUM cleanup (`R03`, `R04`, `R05`).

use rusqlite::{Connection, ErrorCode, params};
use skill_issue_application::{ApplicationError, ports::LexicalAnalyzerPort};
use skill_issue_domain::retrieval::{ANALYZER_VERSION, DocumentTextFields, GLOSSARY_VERSION};

use super::{SqliteStore, session, sql_error};
use crate::lexical::Phase2LexicalAnalyzer;

#[cfg(test)]
#[path = "connection/migration_cleanup.rs"]
mod cleanup_tests;

pub(super) fn run(db: &Connection, now_ms: i64) -> Result<(), ApplicationError> {
    let version = db
        .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
        .map_err(sql_error)?;
    if version > 8 {
        return Err(ApplicationError::StoreUnavailable(format!(
            "Unsupported SQLite schema version {version}"
        )));
    }
    if version == 0 {
        return init_v8_schema(db);
    }
    upgrade(db, version, now_ms)
}

fn upgrade(db: &Connection, version: u32, now_ms: i64) -> Result<(), ApplicationError> {
    upgrade_legacy(db, version, now_ms)?;
    if version < 5 {
        migrate_v5(db, now_ms.cast_unsigned())?;
    }
    upgrade_v6_and_v7(db, version)?;
    if version < 8 {
        migrate_v8(db)?;
    }
    Ok(())
}

fn upgrade_v6_and_v7(db: &Connection, version: u32) -> Result<(), ApplicationError> {
    if version < 6 {
        migrate_v6(db)?;
    } else if missing_overlay_column(db)? {
        migrate_preview_overlay(db)?;
    }
    if version < 7 {
        migrate_v7(db)?;
    } else {
        ensure_current_analysis(db)?;
    }
    Ok(())
}

fn missing_overlay_column(db: &Connection) -> Result<bool, ApplicationError> {
    db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM pragma_table_info('catalog_meta') WHERE name = 'overlay_json')",
        [],
        |row| row.get::<_, bool>(0),
    )
    .map_err(sql_error)
}

fn upgrade_legacy(db: &Connection, version: u32, now_ms: i64) -> Result<(), ApplicationError> {
    if version < 2 {
        migrate_v2(db)?;
    }
    if version < 3 {
        migrate_v3(db)?;
    }
    if version < 4 {
        migrate_v4(db, now_ms)?;
    }
    Ok(())
}

pub(super) fn pending_cleanup(db: &Connection) -> Result<bool, ApplicationError> {
    db.query_row(
        "SELECT pending_cleanup != 0 FROM catalog_meta WHERE singleton = 1",
        [],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn run_vacuum(db: &Connection) -> Result<bool, ApplicationError> {
    match db.execute_batch("VACUUM;") {
        Ok(()) => Ok(true),
        Err(err)
            if matches!(
                err.sqlite_error_code(),
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
            ) =>
        {
            eprintln!("skill-issue: sqlite_cleanup_incomplete stage=vacuum busy=1");
            Ok(false)
        }
        Err(err) => Err(sql_error(err)),
    }
}

fn run_wal_truncate(db: &Connection) -> Result<bool, ApplicationError> {
    let (busy, log, checkpointed): (i64, i64, i64) = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(sql_error)?;
    // In TRUNCATE mode an incomplete checkpoint reports SQLITE_BUSY in the
    // first column, even if all frames were copied and only truncation is blocked.
    if busy != 0 {
        eprintln!(
            "skill-issue: sqlite_cleanup_incomplete stage=checkpoint busy={busy} log={log} checkpointed={checkpointed}"
        );
        return Ok(false);
    }
    Ok(true)
}

pub(super) fn try_finish_cleanup(store: &SqliteStore) -> Result<bool, ApplicationError> {
    if !store.read(pending_cleanup)? {
        return Ok(true);
    }
    let db = store.connect()?;
    if !run_vacuum(&db)? || !run_wal_truncate(&db)? {
        return Ok(false);
    }
    store.write(|tx| {
        tx.execute(
            "UPDATE catalog_meta SET pending_cleanup = 0 WHERE singleton = 1",
            [],
        )
        .map_err(sql_error)?;
        Ok(())
    })?;
    Ok(true)
}

fn init_v8_schema(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(include_str!("schema.sql"))
        .map_err(sql_error)?;
    db.execute(
        "UPDATE catalog_meta SET analyzer_version = ?1, glossary_version = ?2 WHERE singleton = 1",
        params![ANALYZER_VERSION, GLOSSARY_VERSION],
    )
    .map_err(sql_error)?;
    db.execute_batch("PRAGMA user_version = 8;")
        .map_err(sql_error)
}

fn migrate_v2(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(
        "ALTER TABLE sessions ADD COLUMN last_admitted_batch_json TEXT;
         UPDATE skills SET file_sha256 = 'sha256:' || file_sha256 WHERE length(file_sha256) = 64;
         UPDATE session_skill_states SET pending_file_sha256 = 'sha256:' || pending_file_sha256
          WHERE length(pending_file_sha256) = 64;
         CREATE INDEX IF NOT EXISTS idx_touch_history_session ON touch_history(session_pk, touch_seq);
         PRAGMA user_version = 2;",
    )
    .map_err(sql_error)
}

fn migrate_v3(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(
        "UPDATE sessions SET last_admitted_batch_key = NULL, last_admitted_ms = -1,
            last_admitted_batch_json = NULL;
         ALTER TABLE sessions DROP COLUMN last_admitted_batch_json;
         ALTER TABLE turn_reservations ADD COLUMN owner_expires_ms INTEGER;
         ALTER TABLE turn_reservations ADD COLUMN substantive INTEGER NOT NULL DEFAULT 1
            CHECK (substantive IN (0, 1));
         ALTER TABLE turn_reservations ADD COLUMN reset_pending INTEGER NOT NULL DEFAULT 0
            CHECK (reset_pending IN (0, 1));",
    )
    .map_err(sql_error)?;
    session::migrate_session_pks_v3(db)?;
    db.execute_batch("PRAGMA user_version = 3;")
        .map_err(sql_error)
}

fn migrate_v4(db: &Connection, now_ms: i64) -> Result<(), ApplicationError> {
    db.execute_batch(
        "ALTER TABLE catalog_meta ADD COLUMN pending_cleanup INTEGER NOT NULL DEFAULT 0
            CHECK (pending_cleanup IN (0, 1));
         UPDATE catalog_meta SET pending_cleanup = 1 WHERE singleton = 1;
         UPDATE sessions SET semantic_anchor_json = NULL, last_topic_sig_json = NULL,
            topic_reset_pending = 1;
         DROP INDEX IF EXISTS idx_touch_history_session;
         DROP TABLE IF EXISTS touch_history;
         CREATE TABLE IF NOT EXISTS endpoint_clocks (
            endpoint_key TEXT PRIMARY KEY,
            last_clock_ms INTEGER NOT NULL CHECK (last_clock_ms >= 0)
         );
         INSERT OR IGNORE INTO endpoint_clocks (endpoint_key, last_clock_ms)
            SELECT endpoint_key, MAX(charged_ms) FROM endpoint_debits GROUP BY endpoint_key;
         INSERT INTO endpoint_clocks (endpoint_key, last_clock_ms)
            SELECT endpoint_key, MAX(updated_at_ms, 0) FROM circuit_breaker WHERE true
            ON CONFLICT(endpoint_key) DO UPDATE SET last_clock_ms = MAX(last_clock_ms, excluded.last_clock_ms);
         ALTER TABLE permit_clock DROP COLUMN last_clock_ms;",
    )
    .map_err(sql_error)?;
    session::rekey_lifecycle_receipts_v4(db)?;
    session::fence_legacy_owners_v4(db, now_ms)?;
    db.execute_batch("PRAGMA user_version = 4;")
        .map_err(sql_error)
}

fn migrate_v5(db: &Connection, now: u64) -> Result<(), ApplicationError> {
    db.execute_batch(
        "ALTER TABLE skills ADD COLUMN indexed_token_count INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE skills ADD COLUMN is_recommendable INTEGER NOT NULL DEFAULT 1;
         CREATE VIRTUAL TABLE IF NOT EXISTS skills_fts_vocab USING fts5vocab(skills_fts, instance);
         DROP TRIGGER IF EXISTS trg_skills_fts_update;
         CREATE TRIGGER trg_skills_fts_update AFTER UPDATE OF scope_root_id, skill_id, name, description, search_keywords, search_headings, search_body ON skills BEGIN
             DELETE FROM skills_fts WHERE rowid = old.rowid_id;
             INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name, description, keywords, headings, body_text)
             VALUES (new.rowid_id, new.scope_root_id, new.skill_id, new.name, new.description,
                     new.search_keywords, new.search_headings, new.search_body);
         END;",
    )
    .map_err(sql_error)?;
    let mut registry = session::registry(db)?;
    let previous = registry.catalog.clone();
    restore_availability(db)?;
    super::catalog::backfill_indexed_token_counts(db)?;
    let mut next = super::catalog::active_catalog(db)?;
    if next.entries != previous.entries {
        let current = previous.revision;
        next.revision = current
            .checked_add(1)
            .ok_or_else(|| ApplicationError::StoreCorrupt("Catalog revision exhausted".into()))?;
        if registry.apply_catalog_updated(current, &previous, next)
            != skill_issue_domain::session::TransitionOutcome::Applied
        {
            return Err(ApplicationError::StoreCorrupt(
                "Invalid migrated catalog".into(),
            ));
        }
        super::catalog::persist_publication(db, &registry, now)?;
    }
    db.execute_batch("PRAGMA user_version = 5;")
        .map_err(sql_error)
}

fn restore_availability(db: &Connection) -> Result<(), ApplicationError> {
    // Read the preimage before updating the table. Only changed flags need writes.
    let flags = super::rows(
        db,
        "SELECT rowid_id, description, is_active FROM skills",
        [],
        |row| {
            let blank = row.get::<_, String>(1)?.trim().is_empty();
            Ok((row.get::<_, i64>(0)?, blank, row.get::<_, bool>(2)?))
        },
    )?;
    let mut update = db
        .prepare("UPDATE skills SET is_active = ?1, is_recommendable = ?2 WHERE rowid_id = ?3")
        .map_err(sql_error)?;
    for (id, blank, active) in flags {
        if blank || !active {
            update
                .execute(rusqlite::params![active || blank, active && !blank, id])
                .map_err(sql_error)?;
        }
    }
    Ok(())
}

fn migrate_preview_overlay(db: &Connection) -> Result<(), ApplicationError> {
    // Early v6 builds recorded synthetic fixture runs against an unrelated live catalog.
    db.execute_batch(
        "ALTER TABLE catalog_meta ADD COLUMN overlay_json TEXT;
         DELETE FROM local_replay_attestations;
         UPDATE skills SET evidence_status = 'stale_unverified'
         WHERE evidence_status = 'local_replay_verified';",
    )
    .map_err(sql_error)
}

fn migrate_v6(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(
        "ALTER TABLE skill_roots ADD COLUMN portable_namespace TEXT;
         UPDATE skill_roots SET portable_namespace = 'global'
          WHERE scope_kind = 'global' AND portable_namespace IS NULL;
         ALTER TABLE catalog_meta ADD COLUMN alias_set_digest TEXT NOT NULL DEFAULT '';
         ALTER TABLE catalog_meta ADD COLUMN overlay_json TEXT;
         ALTER TABLE skills ADD COLUMN text_digest TEXT NOT NULL DEFAULT '';
         UPDATE skills SET text_digest = file_sha256 WHERE text_digest = '';
         ALTER TABLE skills ADD COLUMN roles_json TEXT NOT NULL DEFAULT '[]';
         ALTER TABLE skills ADD COLUMN domain TEXT;
         ALTER TABLE skills ADD COLUMN aliases_json TEXT NOT NULL DEFAULT '[]';
         ALTER TABLE skills ADD COLUMN overlay_status TEXT NOT NULL DEFAULT 'none'
            CHECK (overlay_status IN ('none', 'active', 'quarantined'));
         ALTER TABLE skills ADD COLUMN evidence_status TEXT;
         CREATE TABLE local_replay_attestations (
            singleton       INTEGER PRIMARY KEY CHECK (singleton = 1),
            corpus_digest   TEXT NOT NULL,
            rules_digest    TEXT NOT NULL,
            alias_digest    TEXT NOT NULL,
            test_set_digest TEXT NOT NULL,
            attested_at_ms  INTEGER NOT NULL CHECK (attested_at_ms >= 0)
         );
         PRAGMA user_version = 6;",
    )
    .map_err(sql_error)
}

fn migrate_v7(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(
        "ALTER TABLE catalog_meta ADD COLUMN analyzer_version TEXT NOT NULL DEFAULT '';
         ALTER TABLE catalog_meta ADD COLUMN glossary_version TEXT NOT NULL DEFAULT '';
         ALTER TABLE skills ADD COLUMN search_analysis TEXT NOT NULL DEFAULT '';
         DROP TRIGGER IF EXISTS trg_skills_fts_insert;
         DROP TRIGGER IF EXISTS trg_skills_fts_update;
         DROP TRIGGER IF EXISTS trg_skills_fts_delete;
         DROP TABLE IF EXISTS skills_fts_vocab;
         DROP TABLE IF EXISTS skills_fts;
         CREATE VIRTUAL TABLE skills_fts USING fts5(
             scope_root_id UNINDEXED,
             skill_id UNINDEXED,
             name,
             description,
             keywords,
             headings,
             body_text,
             analysis,
             tokenize = 'unicode61 remove_diacritics 2'
         );
         CREATE VIRTUAL TABLE skills_fts_vocab USING fts5vocab(skills_fts, instance);
         CREATE TRIGGER trg_skills_fts_insert AFTER INSERT ON skills BEGIN
             INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name, description, keywords, headings, body_text, analysis)
             VALUES (new.rowid_id, new.scope_root_id, new.skill_id, new.name, new.description,
                     new.search_keywords, new.search_headings, new.search_body, new.search_analysis);
         END;
         CREATE TRIGGER trg_skills_fts_update AFTER UPDATE OF scope_root_id, skill_id, name, description, search_keywords, search_headings, search_body, search_analysis ON skills BEGIN
             DELETE FROM skills_fts WHERE rowid = old.rowid_id;
             INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name, description, keywords, headings, body_text, analysis)
             VALUES (new.rowid_id, new.scope_root_id, new.skill_id, new.name, new.description,
                     new.search_keywords, new.search_headings, new.search_body, new.search_analysis);
         END;
         CREATE TRIGGER trg_skills_fts_delete AFTER DELETE ON skills BEGIN
             DELETE FROM skills_fts WHERE rowid = old.rowid_id;
         END;
         INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name, description, keywords, headings, body_text, analysis)
         SELECT rowid_id, scope_root_id, skill_id, name, description, search_keywords, search_headings, search_body, search_analysis
         FROM skills;
         PRAGMA user_version = 7;",
    )
    .map_err(sql_error)?;
    backfill_search_analysis(db)
}

fn migrate_v8(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_delivery_tokens (
             token               TEXT PRIMARY KEY,
             session_pk          TEXT NOT NULL,
             context_generation  INTEGER NOT NULL CHECK (context_generation >= 1),
             created_at_ms       INTEGER NOT NULL,
             UNIQUE (session_pk, context_generation),
             FOREIGN KEY (session_pk) REFERENCES sessions(session_pk) ON DELETE CASCADE
         );
         CREATE INDEX IF NOT EXISTS idx_session_delivery_tokens_session
             ON session_delivery_tokens(session_pk, context_generation);
         PRAGMA user_version = 8;",
    )
    .map_err(sql_error)
}

fn ensure_current_analysis(db: &Connection) -> Result<(), ApplicationError> {
    let (analyzer_ver, glossary_ver): (String, String) = db
        .query_row(
            "SELECT analyzer_version, glossary_version FROM catalog_meta WHERE singleton = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(sql_error)?;
    if analyzer_ver == ANALYZER_VERSION && glossary_ver == GLOSSARY_VERSION {
        return Ok(());
    }
    backfill_search_analysis(db)
}

struct SkillTextRow {
    rowid_id: i64,
    name: String,
    description: String,
    keywords: String,
    headings: String,
    body: String,
}

fn read_skill_text_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SkillTextRow> {
    Ok(SkillTextRow {
        rowid_id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        keywords: row.get(3)?,
        headings: row.get(4)?,
        body: row.get(5)?,
    })
}

fn backfill_search_analysis(db: &Connection) -> Result<(), ApplicationError> {
    let analyzer = Phase2LexicalAnalyzer::shared()?;
    let skills = super::rows(
        db,
        "SELECT rowid_id, name, description, search_keywords, search_headings, search_body FROM skills",
        [],
        read_skill_text_row,
    )?;
    let mut update = db
        .prepare("UPDATE skills SET search_analysis = ?1 WHERE rowid_id = ?2")
        .map_err(sql_error)?;
    for row in &skills {
        let encoded = analyzer
            .analyze_document(&DocumentTextFields {
                name: &row.name,
                description: &row.description,
                keywords: &row.keywords,
                headings: &row.headings,
                body: &row.body,
            })
            .encoded_analysis_text;
        update
            .execute(params![encoded, row.rowid_id])
            .map_err(sql_error)?;
    }
    db.execute(
        "UPDATE catalog_meta SET analyzer_version = ?1, glossary_version = ?2 WHERE singleton = 1",
        params![ANALYZER_VERSION, GLOSSARY_VERSION],
    )
    .map_err(sql_error)?;
    Ok(())
}
