use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use skill_issue_application::ApplicationError;

use crate::eval::fixtures::hash;

/// Metadata-only fixture cache. Generation advances only when the observed bytes change.
pub struct ReplayCache {
    directory: PathBuf,
    entries: BTreeMap<(ArtifactKind, String), Entry>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArtifactKind {
    Project,
    Skill,
}

impl ArtifactKind {
    fn label(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Skill => "skill",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub digest: String,
    pub generation: u64,
    pub observed_at: u64,
}

impl ReplayCache {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            entries: BTreeMap::new(),
        }
    }

    pub fn observe(
        &mut self,
        kind: ArtifactKind,
        key: &str,
        sequence: u64,
        path: &Path,
    ) -> Result<Entry, ApplicationError> {
        let bytes = fs::read(path).map_err(io)?;
        let digest = hash(&bytes);
        let index = (kind, key.to_owned());
        let previous = self.entries.get(&index);
        if let Some(previous) = previous
            && previous.digest == digest
        {
            self.verify(kind, key, previous)?;
            return Ok(previous.clone());
        }
        let generation = previous.map_or(1, |entry| entry.generation.saturating_add(1));
        let next = Entry {
            digest,
            generation,
            observed_at: sequence,
        };
        self.persist(kind, key, &next)?;
        self.entries.insert(index, next.clone());
        Ok(next)
    }

    pub fn retained(
        &self,
        kind: ArtifactKind,
        sequence: u64,
    ) -> Result<Vec<String>, ApplicationError> {
        self.entries
            .iter()
            .filter(|((target, _), entry)| *target == kind && entry.observed_at == sequence)
            .map(|((kind, key), entry)| self.verify(*kind, key, entry).map(|()| key.clone()))
            .collect()
    }

    fn path(&self, kind: ArtifactKind, key: &str) -> PathBuf {
        let digest = hash(key.as_bytes());
        let digest = digest.trim_start_matches("sha256:");
        self.directory
            .join(format!("{}-{digest}.json", kind.label()))
    }

    fn persist(
        &self,
        kind: ArtifactKind,
        key: &str,
        entry: &Entry,
    ) -> Result<(), ApplicationError> {
        let path = self.path(kind, key);
        fs::create_dir_all(&self.directory).map_err(io)?;
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, serde_json::to_vec(entry).map_err(io)?).map_err(io)?;
        fs::rename(temporary, path).map_err(io)
    }

    fn verify(&self, kind: ArtifactKind, key: &str, entry: &Entry) -> Result<(), ApplicationError> {
        let actual: Entry =
            serde_json::from_slice(&fs::read(self.path(kind, key)).map_err(io)?).map_err(io)?;
        if &actual != entry {
            return Err(ApplicationError::FingerprintMismatch(
                "Replay cache entry changed unexpectedly".into(),
            ));
        }
        Ok(())
    }
}

fn io(error: impl std::fmt::Display) -> ApplicationError {
    ApplicationError::IoError(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::TestResult;

    #[test]
    fn distinct_artifact_kinds_keep_independent_metadata_for_identical_keys() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let mut cache = ReplayCache::new(dir.path().join("cache"));
        let project = dir.path().join("AGENTS.md");
        let skill = dir.path().join("SKILL.md");
        fs::write(&project, "Workspace guidance")?;
        fs::write(&skill, "Skill guidance")?;

        // Act
        cache.observe(ArtifactKind::Project, "shared", 5, &project)?;
        cache.observe(ArtifactKind::Skill, "shared", 6, &skill)?;
        let projects = cache.retained(ArtifactKind::Project, 5)?;
        let skills = cache.retained(ArtifactKind::Skill, 6)?;

        // Assert
        assert_eq!(
            (projects, skills),
            (vec![String::from("shared")], vec![String::from("shared")])
        );
        Ok(())
    }

    #[test]
    fn unchanged_content_still_requires_its_persisted_cache_metadata() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        let directory = dir.path().join("cache");
        let artifact = dir.path().join("AGENTS.md");
        fs::write(&artifact, "Workspace guidance")?;
        let mut cache = ReplayCache::new(directory.clone());
        cache.observe(ArtifactKind::Project, "alpha", 1, &artifact)?;
        let persisted = fs::read_dir(directory)?
            .next()
            .ok_or("No persisted metadata")??;
        fs::write(
            persisted.path(),
            r#"{"digest":"different","generation":1,"observed_at":1}"#,
        )?;

        // Act
        let result = cache.observe(ArtifactKind::Project, "alpha", 2, &artifact);

        // Assert
        assert!(matches!(
            result,
            Err(ApplicationError::FingerprintMismatch(_))
        ));
        Ok(())
    }
}
