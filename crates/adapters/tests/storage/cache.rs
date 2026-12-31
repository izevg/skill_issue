use std::fs;

use skill_issue_adapters::scorer_cache::SqliteScorerCache;
use skill_issue_application::{
    ports::ScorerCachePort, scoring::key_builder::scope_digest_for_bound,
};
use skill_issue_domain::governor::{
    AbstractCacheKey, CacheBatch, CachedObservation, ChoiceGroup, OrderedCandidateKey,
};

use super::{TestResult, session};

pub(super) fn key(scope: String) -> AbstractCacheKey {
    AbstractCacheKey {
        schema_version: 2,
        endpoint_key: "endpoint".into(),
        model_pin: "model@1".into(),
        policy_revision: 1,
        scope_digest: scope,
        catalog_fingerprint: "catalog-v1".into(),
        mode: "noul".into(),
        template_revision: 1,
        rendered_state: "Approved judge state".into(),
        ordered_candidates: vec![OrderedCandidateKey {
            handle: 0,
            scope_root_id: "global".into(),
            skill_id: "skill".into(),
            fingerprint: "fingerprint".into(),
            approved_prompt: "Scoped metadata".into(),
        }],
        authorized_request_bodies: vec!["{\"questions\":{}}".into()],
        choice_groups: Vec::new(),
    }
}

fn batch(key: AbstractCacheKey) -> CacheBatch {
    CacheBatch {
        key,
        created_ms: 1_000,
        ttl_ms: 300_000,
        observations: vec![CachedObservation {
            handle: 0,
            score_bps: 6_501,
            group_id: 0,
            none_bps: None,
        }],
    }
}

#[test]
fn cache_round_trips_numeric_batch_from_missing_nested_parent_dir() -> TestResult {
    // Arrange
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("missing/nested/scores.sqlite3");
    let expected = batch(key("unbound".into()));
    SqliteScorerCache::new(&path)
        .put_cached_batch(&expected)
        .map_err(|error| error.detail)?;
    // Act
    let read = SqliteScorerCache::new(path)
        .get_cached_batch(&expected.key)
        .map_err(|error| error.detail)?;
    // Assert
    assert_eq!(read, Some(expected));
    Ok(())
}

#[test]
fn cache_keys_partition_by_session_generation_and_unbound_scope() -> TestResult {
    // Arrange
    let directory = tempfile::tempdir()?;
    let cache = SqliteScorerCache::new(directory.path().join("scores.sqlite3"));
    let bound = session()?;
    let mut next_generation = bound.clone();
    next_generation.generation += 1;
    let mut other_session = bound.clone();
    other_session.key.host =
        skill_issue_domain::session::HostIdentity::Root("other-session".into());
    cache
        .put_cached_batch(&batch(key(scope_digest_for_bound(&bound))))
        .map_err(|error| error.detail)?;
    // Act
    let reads = [
        cache.get_cached_batch(&key(scope_digest_for_bound(&next_generation))),
        cache.get_cached_batch(&key(scope_digest_for_bound(&other_session))),
        cache.get_cached_batch(&key("unbound".into())),
    ];
    // Assert
    assert_eq!(reads, [Ok(None), Ok(None), Ok(None)]);
    Ok(())
}

#[test]
fn cache_misses_when_only_candidate_identity_or_wire_body_or_groups_differ() -> TestResult {
    // Arrange
    let directory = tempfile::tempdir()?;
    let cache = SqliteScorerCache::new(directory.path().join("scores.sqlite3"));
    let base = key("unbound".into());
    cache
        .put_cached_batch(&batch(base.clone()))
        .map_err(|error| error.detail)?;

    let mut diff_fingerprint = base.clone();
    diff_fingerprint.ordered_candidates[0].fingerprint = "fingerprint-v2".into();

    let mut diff_root = base.clone();
    diff_root.ordered_candidates[0].scope_root_id = "project:repo".into();

    let mut diff_body = base.clone();
    diff_body.authorized_request_bodies = vec!["{\"questions\":{\"s0\":\"other\"}}".into()];

    let mut diff_groups = base;
    diff_groups.choice_groups = vec![ChoiceGroup {
        id: 0,
        handles: vec![0],
    }];

    // Act
    let reads = [
        cache.get_cached_batch(&diff_fingerprint),
        cache.get_cached_batch(&diff_root),
        cache.get_cached_batch(&diff_body),
        cache.get_cached_batch(&diff_groups),
    ];

    // Assert
    assert_eq!(reads, [Ok(None), Ok(None), Ok(None), Ok(None)]);
    Ok(())
}

#[test]
fn corrupt_cache_returns_a_read_error_without_touching_durable_state() -> TestResult {
    // Arrange
    let (directory, store, _clock) = super::database()?;
    let path = directory.path().join("scores.sqlite3");
    fs::write(&path, "not a SQLite database")?;
    let cache = SqliteScorerCache::new(path);
    // Act
    let read = cache.get_cached_batch(&key("unbound".into()));
    let durable = skill_issue_application::ports::StateStorePort::health_check(&store)?;
    // Assert
    assert!(read.is_err());
    assert!(durable.wal_and_fts_ok);
    Ok(())
}

#[test]
fn cache_lookup_distinguishes_missing_file_from_non_notfound_io_error() -> TestResult {
    // Arrange
    let directory = tempfile::tempdir()?;
    let missing = SqliteScorerCache::new(directory.path().join("missing/scores.sqlite3"));
    let blocker = directory.path().join("not-a-dir");
    fs::write(&blocker, "file")?;
    let invalid_parent = SqliteScorerCache::new(blocker.join("scores.sqlite3"));
    let lookup_key = key("unbound".into());
    // Act
    let miss = missing.get_cached_batch(&lookup_key);
    let io_err = invalid_parent.get_cached_batch(&lookup_key);
    // Assert
    assert_eq!(miss, Ok(None));
    assert!(io_err.is_err());
    Ok(())
}
