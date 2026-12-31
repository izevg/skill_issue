#[path = "migrations/counts.rs"]
mod counts;
#[path = "../../support/sidecar.rs"]
mod sidecar;
#[path = "migrations/v5.rs"]
mod v5;
#[path = "migrations/v6/mod.rs"]
mod v6;
#[path = "migrations/v8.rs"]
mod v8;

use std::{collections::BTreeMap, fs, path::Path};

use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::{
    LifecycleCommitOutcome, LifecycleTransition, PromptReservationOutcome, ReservePromptRequest,
    SessionEventMeta, StateStorePort,
};
use skill_issue_domain::session::{
    HarnessNamespace, SESSION_RETIRE_TTL_MS, ScopeKey, SessionKey, SessionRef,
};

use super::{TestResult, catalog::inspect_canonical_schema, database, session};
use crate::TestClock;

const V1_SCHEMA: &str = include_str!("fixtures/v1_schema.sql");

fn legacy_pk(key: &SessionKey) -> String {
    let raw = format!("{:?}:{:?}", key.harness, key.host);
    let digest = Sha256::digest(raw.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn create_v2_db(path: &Path) -> TestResult<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;",
    )?;
    db.execute_batch(V1_SCHEMA)?;
    db.execute_batch(
        "ALTER TABLE sessions ADD COLUMN last_admitted_batch_json TEXT;
         CREATE INDEX idx_touch_history_session ON touch_history(session_pk, touch_seq);
         PRAGMA user_version = 2;",
    )?;
    Ok(db)
}

fn seed_v2_sessions_and_receipts(
    db: &Connection,
    parent: &SessionRef,
    child: &SessionRef,
    retired: &SessionRef,
    secret_marker: &str,
) -> TestResult {
    let parent_pk = legacy_pk(&parent.key);
    let child_pk = legacy_pk(&child.key);
    let retired_pk = legacy_pk(&retired.key);
    let legacy_anchor = format!(r#"{{"topic_terms":["{secret_marker}"]}}"#);
    let legacy_batch = format!(r#"{{"prompt":"{secret_marker}"}}"#);
    db.execute(
        "INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, semantic_anchor_json, last_admitted_batch_json, created_at_ms, updated_at_ms)
         VALUES (?1, '\"Codex\"', '{\"Root\":\"host-session\"}', '/project', '/project/worktree', 2, ?2, ?3, 100, 200)",
        params![parent_pk, legacy_anchor, legacy_batch],
    )?;
    db.execute(
        "INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, parent_session_pk, created_at_ms, updated_at_ms)
         VALUES (?1, '\"Codex\"', '{\"Child\":\"child-1\"}', '/project', '/project/worktree', 1, ?2, 110, 110)",
        params![child_pk, parent_pk],
    )?;
    db.execute(
        "INSERT INTO retired_sessions(harness_id, host_session_id)
         VALUES ('\"Codex\"', '{\"Root\":\"retired-1\"}')",
        [],
    )?;
    db.execute(
        "INSERT INTO touch_history(session_pk, event_json) VALUES (?1, '{}')",
        params![parent_pk],
    )?;
    let compact_src = serde_json::to_string(&("compact-1", 1_u64))?;
    let plain_occ = serde_json::to_string(&(
        ("/project", "/project/worktree"),
        100_i64,
        None::<(u64, &str, &str)>,
    ))?;
    let fork_occ = serde_json::to_string(&(
        ("/project", "/project/worktree"),
        100_i64,
        Some((1_u64, "/project", "/project/worktree")),
    ))?;
    let receipt_rows = [
        (
            serde_json::to_string(&("start", &parent_pk, 1_u64, "start-parent"))?,
            plain_occ.clone(),
        ),
        (
            serde_json::to_string(&("fork", &child_pk, 1_u64, &parent_pk))?,
            fork_occ,
        ),
        (
            serde_json::to_string(&("compact", &parent_pk, 1_u64, compact_src))?,
            plain_occ.clone(),
        ),
        (
            serde_json::to_string(&("retire", &retired_pk, 1_u64, "retire-1"))?,
            plain_occ,
        ),
    ];
    for (key, occ) in receipt_rows {
        db.execute(
            "INSERT INTO lifecycle_receipts(event_key, occurrence) VALUES (?1, ?2)",
            params![key, occ],
        )?;
    }
    Ok(())
}

fn stored_vs_vocab_token_counts(
    db: &Connection,
) -> TestResult<(BTreeMap<i64, i64>, BTreeMap<i64, i64>)> {
    let stored: BTreeMap<i64, i64> = db
        .prepare("SELECT rowid_id, indexed_token_count FROM skills")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let vocab_raw: BTreeMap<i64, i64> = db
        .prepare("SELECT doc, COUNT(*) FROM skills_fts_vocab WHERE col != 'analysis' GROUP BY doc")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut expected: BTreeMap<i64, i64> = stored.keys().map(|&doc| (doc, 0)).collect();
    expected.extend(vocab_raw);
    Ok((stored, expected))
}

#[test]
fn genuine_populated_v1_migrates_to_v5_with_exact_canonical_schema_parity() -> TestResult {
    // Arrange
    let (clean_dir, clean_store, _) = database()?;
    let clean_schema = inspect_canonical_schema(&Connection::open(clean_store.path())?)?;
    let v1_path = clean_dir.path().join("legacy-v1.db");
    let db = Connection::open(&v1_path)?;
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
    db.execute_batch(V1_SCHEMA)?;
    db.execute_batch(
        "INSERT INTO skill_roots VALUES ('global', 'global', NULL, '/skills', 10, 100);
         INSERT INTO skills(scope_root_id, skill_id, rel_path, canonical_dir, name, description,
            content_fingerprint, file_sha256, body_bytes, token_estimate, mtime_ns, indexed_at_ms)
         VALUES ('global', 'fmt', 'fmt/SKILL.md', '/skills/fmt', 'fmt', 'format',
            'sha256:aaa', '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
            12, 3, 1, 100);
         PRAGMA user_version = 1;",
    )?;
    drop(db);
    let clock = TestClock::new(500);
    // Act
    let upgraded = SqliteStore::open_with_clock(&v1_path, clock)?;
    let upgraded_db = Connection::open(upgraded.path())?;
    let migrated_schema = inspect_canonical_schema(&upgraded_db)?;
    let sha: String = upgraded_db.query_row(
        "SELECT file_sha256 FROM skills WHERE skill_id = 'fmt'",
        [],
        |r| r.get(0),
    )?;
    let (stored_counts, expected_counts) = stored_vs_vocab_token_counts(&upgraded_db)?;
    let pending = upgraded.cleanup_pending()?;
    // Assert
    assert_eq!(migrated_schema, clean_schema);
    assert_eq!(
        sha,
        "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    );
    assert_eq!(stored_counts, expected_counts);
    assert_eq!(stored_counts.values().copied().collect::<Vec<_>>(), [2]);
    assert!(!pending);
    Ok(())
}

#[test]
fn populated_v2_upgrade_matches_the_complete_clean_v5_catalog() -> TestResult {
    // Arrange
    let (dir, clean, clock) = database()?;
    let path = dir.path().join("populated-v2.db");
    let parent = session()?;
    let child = SessionRef::try_child(HarnessNamespace::Codex, parent.scope.clone(), "child-1")?;
    let retired = SessionRef::try_root(HarnessNamespace::Codex, parent.scope.clone(), "retired-1")?;
    let old = create_v2_db(&path)?;
    seed_v2_sessions_and_receipts(&old, &parent, &child, &retired, "old-topic")?;
    old.execute_batch(
        "INSERT INTO skill_roots VALUES ('global', 'global', NULL, '/skills', 10, 100);
         INSERT INTO skills(scope_root_id, skill_id, rel_path, canonical_dir, name, description,
            search_keywords, search_headings, search_body, content_fingerprint, file_sha256,
            body_bytes, token_estimate, mtime_ns, indexed_at_ms)
         VALUES ('global', 'multi', 'multi/SKILL.md', '/skills/multi', 'alpha alpha', 'beta',
            'gamma', 'delta', 'epsilon epsilon', 'sha256:m1', 'sha256:f1', 20, 5, 1, 100);",
    )?;
    drop(old);
    // Act
    let upgraded = SqliteStore::open_with_clock(&path, clock)?;
    let db = Connection::open(upgraded.path())?;
    let version: u64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let actual = inspect_canonical_schema(&db)?;
    let expected = inspect_canonical_schema(&Connection::open(clean.path())?)?;
    let (stored_counts, expected_counts) = stored_vs_vocab_token_counts(&db)?;
    // Assert
    assert_eq!(version, 8);
    assert_eq!(actual, expected);
    assert_eq!(stored_counts, expected_counts);
    assert_eq!(stored_counts.values().copied().collect::<Vec<_>>(), [7]);
    Ok(())
}

#[test]
fn v2_lifecycle_receipts_rekey_so_start_fork_compact_and_retire_replays_stay_valid() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("legacy-v2-receipts.db");
    let parent = session()?;
    let child = SessionRef::try_child(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project/worktree"),
        "child-1",
    )?;
    let retired = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project/worktree"),
        "retired-1",
    )?;
    let db = create_v2_db(&path)?;
    seed_v2_sessions_and_receipts(&db, &parent, &child, &retired, "orchidmarzipan")?;
    drop(db);
    let clock = TestClock::new(500);
    // Act
    let upgraded = SqliteStore::open_with_clock(&path, clock)?;
    let start_replay = upgraded.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: parent.clone(),
        source_id: "start-parent".into(),
        event_ts_ms: 100,
    }))?;
    let fork_replay = upgraded.apply_lifecycle(&LifecycleTransition::Fork {
        parent: parent.clone(),
        child: child.clone(),
        event_ts_ms: 100,
    })?;
    let compact_replay = upgraded.apply_lifecycle(&LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: parent,
            source_id: "compact-1".into(),
            event_ts_ms: 100,
        },
        expected_gen: 1,
    })?;
    let retire_replay =
        upgraded.apply_lifecycle(&LifecycleTransition::Retire(SessionEventMeta {
            session: retired,
            source_id: "retire-1".into(),
            event_ts_ms: 100,
        }))?;
    // Assert
    assert_eq!(start_replay, LifecycleCommitOutcome::CommittedReplay);
    assert_eq!(fork_replay, LifecycleCommitOutcome::CommittedReplay);
    assert_eq!(compact_replay, LifecycleCommitOutcome::CommittedReplay);
    assert_eq!(retire_replay, LifecycleCommitOutcome::CommittedReplay);
    Ok(())
}

#[test]
fn v2_abandoned_legacy_owner_is_fenced_on_upgrade_without_refunding_debits() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("legacy-v2-owner.db");
    let target = session()?;
    let old_pk = legacy_pk(&target.key);
    let db = create_v2_db(&path)?;
    db.execute(
        "INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, next_turn_seq, created_at_ms, updated_at_ms)
         VALUES (?1, '\"Codex\"', '{\"Root\":\"host-session\"}', '/project', '/project/worktree', 1, 2, 100, 100)",
        params![old_pk],
    )?;
    db.execute(
        "INSERT INTO turn_reservations(session_pk, context_generation, turn_key, turn_seq,
            prompt_event_id, event_ts_ms, request_sha256, scorer_owner, catalog_revision, finalized, turn_posts_sent)
         VALUES (?1, 1, 'syn:legacy', 1, 'p-legacy', 100, 'dig', 'crashed-v2-owner', 1, 0, 1)",
        params![old_pk],
    )?;
    db.execute(
        "INSERT INTO endpoint_debits VALUES ('https://scorer.example', 100, 'op-1', 0, 1, '{}', '{}', 1, NULL)",
        [],
    )?;
    drop(db);
    let clock = TestClock::new(500);
    // Act
    let upgraded = SqliteStore::open_with_clock(&path, clock.clone())?;
    let next = upgraded.reserve_and_claim_prompt(&ReservePromptRequest {
        session: target,
        prompt_id: "p-after-v4".into(),
        host_turn_id: None,
        owner_token: "tok-v4".into(),
        request_digest: "dig-v4".into(),
        event_ts_ms: 500,
        substantive: true,
        reset_pending: false,
    })?;
    let conn = Connection::open(&path)?;
    let debits: u64 = conn.query_row("SELECT COUNT(*) FROM endpoint_debits", [], |r| r.get(0))?;
    let remaining_owners: u64 = conn.query_row(
        "SELECT COUNT(*) FROM turn_reservations WHERE scorer_owner IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    clock.set(u64::try_from(500 + SESSION_RETIRE_TTL_MS)?);
    let pruned = upgraded.prune_sessions()?;
    // Assert
    assert!(matches!(
        next,
        PromptReservationOutcome::Reserved { turn_seq: 2, .. }
    ));
    assert_eq!(debits, 1);
    assert_eq!(remaining_owners, 0);
    assert_eq!(pruned, 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_broken_wal_parent_cannot_pass_as_an_absent_sidecar() -> TestResult {
    // Arrange
    let parent = tempfile::NamedTempFile::new()?;
    let path = parent.path().join("state.db");
    // Act
    let result = sidecar::read_if_present(&path, "-wal").map_err(|error| error.kind());
    // Assert
    assert_eq!(result, Err(std::io::ErrorKind::NotADirectory));
    Ok(())
}

#[test]
fn v2_held_reader_defers_cleanup_until_retry_and_scrubs_legacy_prompt_bytes() -> TestResult {
    // Arrange
    let marker = "orchidmarzipan_v2_secret";
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("legacy-v2-cleanup.db");
    let parent = session()?;
    let child = SessionRef::try_child(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project/worktree"),
        "child-1",
    )?;
    let retired = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/project", "/project/worktree"),
        "retired-1",
    )?;
    let db = create_v2_db(&path)?;
    seed_v2_sessions_and_receipts(&db, &parent, &child, &retired, marker)?;
    drop(db);
    let reader = Connection::open(&path)?;
    reader.execute_batch("BEGIN DEFERRED; SELECT COUNT(*) FROM sessions;")?;
    let clock = TestClock::new(500);
    // Act
    let upgraded =
        SqliteStore::open_with_timeout_and_clock(&path, std::time::Duration::ZERO, clock.clone())?;
    let pending_while_held = upgraded.cleanup_pending()?;
    let finished_while_held = upgraded.finish_pending_cleanup()?;
    reader.execute_batch("COMMIT;")?;
    drop(reader);
    let finished_after_release = upgraded.finish_pending_cleanup()?;
    let reopened = SqliteStore::open_with_clock(&path, clock)?;
    let pending_after_retry = reopened.cleanup_pending()?;
    let db_bytes = fs::read(&path)?;
    let wal_bytes = sidecar::read_if_present(&path, "-wal")?;
    // Assert
    assert!(pending_while_held);
    assert!(!finished_while_held);
    assert!(finished_after_release);
    assert!(!pending_after_retry);
    assert!(
        !db_bytes
            .windows(marker.len())
            .any(|w| w == marker.as_bytes())
    );
    assert!(
        !wal_bytes
            .windows(marker.len())
            .any(|w| w == marker.as_bytes())
    );
    Ok(())
}
