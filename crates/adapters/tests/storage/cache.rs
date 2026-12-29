use std::fs;

use skill_issue_adapters::scorer_cache::SqliteScorerCache;
use skill_issue_application::{
    ports::ScorerCachePort, scoring::key_builder::scope_digest_for_bound,
};
use skill_issue_domain::governor::{
    AbstractCacheKey, CacheBatch, CachedObservation, OrderedCandidateKey,
};

use super::{TestResult, session};

pub(super) fn key(scope: String) -> AbstractCacheKey {
    AbstractCacheKey {
        schema_version: 1,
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
fn cache_round_trips_numeric_batch_from_disk() -> TestResult {
    // Arrange
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("scores.sqlite3");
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
fn corrupt_cache_returns_a_read_error_without_touching_durable_state() -> TestResult {
    // Arrange
    let (directory, store) = super::database()?;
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
