//! Disposable, independently opened SQLite numeric score cache.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use skill_issue_application::ports::{CacheLookupError, ScorerCachePort};
use skill_issue_domain::governor::{
    AbstractCacheKey, CacheBatch, CachedObservation, batch_complete_and_valid,
};

#[derive(Debug, Clone)]
pub struct SqliteScorerCache {
    path: PathBuf,
}

impl SqliteScorerCache {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "CachedObservation")]
struct NumericObservation {
    handle: u32,
    score_bps: u16,
    group_id: u32,
    none_bps: Option<u16>,
}

#[derive(Serialize, Deserialize)]
struct NumericRow(#[serde(with = "NumericObservation")] CachedObservation);

fn cache_error(error: impl std::fmt::Display) -> CacheLookupError {
    CacheLookupError {
        detail: error.to_string(),
    }
}

#[cfg(windows)]
fn check_missing_ancestors(path: &Path, not_found: &io::Error) -> Result<(), CacheLookupError> {
    for ancestor in path.ancestors().skip(1) {
        match fs::metadata(ancestor) {
            Ok(meta) if !meta.is_dir() => return Err(cache_error(not_found)),
            Ok(_) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(cache_error(err)),
        }
    }
    Ok(())
}

fn cache_file_exists(path: &Path) -> Result<bool, CacheLookupError> {
    match fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            #[cfg(windows)]
            check_missing_ancestors(path, &error)?;
            Ok(false)
        }
        Err(error) => Err(cache_error(error)),
    }
}

impl ScorerCachePort for SqliteScorerCache {
    fn batch_key_digest(&self, key: &AbstractCacheKey) -> String {
        batch_key_digest(key)
    }

    fn hash_topic_token(&self, scope_key: &str, token: &str) -> String {
        let mut preimage = Vec::with_capacity(16 + scope_key.len() + token.len());
        skill_issue_domain::identity::encode_length_framed(&mut preimage, b"topic-v1");
        skill_issue_domain::identity::encode_length_framed(&mut preimage, scope_key.as_bytes());
        skill_issue_domain::identity::encode_length_framed(&mut preimage, token.as_bytes());
        format!("t1:{}", crate::digest::sha256_hex(&preimage))
    }

    fn get_cached_batch(
        &self,
        key: &AbstractCacheKey,
    ) -> Result<Option<CacheBatch>, CacheLookupError> {
        if !cache_file_exists(&self.path)? {
            return Ok(None);
        }
        let connection = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(cache_error)?;
        connection
            .busy_timeout(Duration::from_millis(500))
            .map_err(cache_error)?;
        let row = connection
            .query_row(
                "SELECT created_ms, ttl_ms, observations FROM score_batches WHERE key = ?1",
                [key_hash(key)],
                |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?)),
            )
            .optional()
            .map_err(cache_error)?;
        row.map(|(created_ms, ttl_ms, json)| decode_batch(key, created_ms, ttl_ms, &json))
            .transpose()
    }

    fn put_cached_batch(&self, batch: &CacheBatch) -> Result<(), CacheLookupError> {
        if !batch_complete_and_valid(&batch.observations, &batch.key) {
            return Err(cache_error("Incomplete or invalid score batch"));
        }
        if let Some(parent) = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(cache_error)?;
        }
        let mut connection = Connection::open(&self.path).map_err(cache_error)?;
        connection
            .busy_timeout(Duration::from_millis(500))
            .map_err(cache_error)?;
        let tx = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(cache_error)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS score_batches (
                key BLOB PRIMARY KEY, created_ms INTEGER NOT NULL,
                ttl_ms INTEGER NOT NULL, observations TEXT NOT NULL
            ) STRICT;",
        )
        .map_err(cache_error)?;
        let observations = batch
            .observations
            .iter()
            .cloned()
            .map(NumericRow)
            .collect::<Vec<_>>();
        let json = serde_json::to_string(&observations).map_err(cache_error)?;
        tx.execute(
            "INSERT INTO score_batches VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET created_ms = excluded.created_ms,
               ttl_ms = excluded.ttl_ms, observations = excluded.observations
             WHERE score_batches.created_ms <= excluded.created_ms",
            params![key_hash(&batch.key), batch.created_ms, batch.ttl_ms, json],
        )
        .map_err(cache_error)?;
        tx.commit().map_err(cache_error)
    }
}

fn decode_batch(
    key: &AbstractCacheKey,
    created_ms: u64,
    ttl_ms: u64,
    json: &str,
) -> Result<CacheBatch, CacheLookupError> {
    let observations = serde_json::from_str::<Vec<NumericRow>>(json)
        .map_err(cache_error)?
        .into_iter()
        .map(|row| row.0)
        .collect::<Vec<_>>();
    if !batch_complete_and_valid(&observations, key) {
        return Err(cache_error("Invalid cached score batch"));
    }
    Ok(CacheBatch {
        key: key.clone(),
        created_ms,
        ttl_ms,
        observations,
    })
}

fn field(hash: &mut Sha256, value: impl AsRef<[u8]>) {
    let bytes = value.as_ref();
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
}

fn candidates_hash(key: &AbstractCacheKey) -> [u8; 32] {
    let mut candidates = Sha256::new();
    candidates.update((key.ordered_candidates.len() as u64).to_be_bytes());
    for item in &key.ordered_candidates {
        field(&mut candidates, item.handle.to_be_bytes());
        for value in [
            &item.scope_root_id,
            &item.skill_id,
            &item.fingerprint,
            &item.approved_prompt,
        ] {
            field(&mut candidates, value);
        }
    }
    candidates.finalize().into()
}

fn body_hash(key: &AbstractCacheKey) -> [u8; 32] {
    let mut bodies = Sha256::new();
    bodies.update((key.authorized_request_bodies.len() as u64).to_be_bytes());
    for body in &key.authorized_request_bodies {
        field(&mut bodies, body);
    }
    bodies.update((key.choice_groups.len() as u64).to_be_bytes());
    for group in &key.choice_groups {
        field(&mut bodies, group.id.to_be_bytes());
        bodies.update((group.handles.len() as u64).to_be_bytes());
        for handle in &group.handles {
            field(&mut bodies, handle.to_be_bytes());
        }
    }
    bodies.finalize().into()
}

pub(crate) fn batch_key_digest(key: &AbstractCacheKey) -> String {
    format!("v2:{}", crate::digest::hex(&key_hash(key)))
}

pub(crate) fn key_hash(key: &AbstractCacheKey) -> [u8; 32] {
    let mut hash = Sha256::new();
    field(&mut hash, key.schema_version.to_be_bytes());
    field(&mut hash, &key.endpoint_key);
    field(&mut hash, &key.model_pin);
    field(&mut hash, key.policy_revision.to_be_bytes());
    for value in [&key.scope_digest, &key.catalog_fingerprint, &key.mode] {
        field(&mut hash, value);
    }
    field(&mut hash, key.template_revision.to_be_bytes());
    field(&mut hash, Sha256::digest(key.rendered_state.as_bytes()));
    field(&mut hash, candidates_hash(key));
    field(&mut hash, body_hash(key));
    hash.finalize().into()
}

#[cfg(all(test, windows))]
mod tests {
    use std::{fs, io};

    use super::check_missing_ancestors;

    #[test]
    fn check_missing_ancestors_rejects_file_ancestor_and_allows_missing_dir()
    -> Result<(), Box<dyn std::error::Error>> {
        // Arrange
        let dir = tempfile::tempdir()?;
        let missing = dir.path().join("missing/scores.sqlite3");
        let blocker = dir.path().join("not-a-dir");
        fs::write(&blocker, "file")?;
        let direct = blocker.join("scores.sqlite3");
        let nested = blocker.join("nested/scores.sqlite3");
        let not_found = io::Error::new(io::ErrorKind::NotFound, "not found");

        // Act
        let missing_res = check_missing_ancestors(&missing, &not_found);
        let direct_res = check_missing_ancestors(&direct, &not_found);
        let nested_res = check_missing_ancestors(&nested, &not_found);

        // Assert
        assert_eq!(missing_res, Ok(()));
        assert!(direct_res.is_err());
        assert!(nested_res.is_err());
        Ok(())
    }
}
