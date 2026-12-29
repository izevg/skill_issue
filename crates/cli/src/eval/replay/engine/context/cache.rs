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
