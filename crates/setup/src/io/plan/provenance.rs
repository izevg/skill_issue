use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Change;
use crate::io::storage::{Snapshot, canonical_target, hash, image};
use crate::{Result, SetupError};

#[derive(Deserialize, Serialize)]
struct Record {
    initial: Option<Vec<u8>>,
    installed: String,
    created_dirs: Vec<PathBuf>,
    restore_exact: bool,
}

pub(crate) struct Provenance {
    storage: Option<(PathBuf, Snapshot)>,
    record: Option<Record>,
}

impl Provenance {
    pub(crate) fn read(target: &Path, data_dir: Option<&Path>) -> Result<Self> {
        let Some(dir) = data_dir else {
            return Ok(Self {
                storage: None,
                record: None,
            });
        };
        let path = dir
            .join("backups/setup/active")
            .join(hash(target.as_os_str().as_encoded_bytes()));
        let path = canonical_target(&path)?;
        let snapshot = Snapshot::read(&path)?;
        let record = snapshot
            .bytes
            .as_deref()
            .map(|bytes| {
                serde_json::from_slice(bytes).map_err(|error| SetupError::parse(&path, error))
            })
            .transpose()?;
        Ok(Self {
            storage: Some((path, snapshot)),
            record,
        })
    }

    pub(crate) fn initial(&self) -> Option<&[u8]> {
        self.record.as_ref()?.initial.as_deref()
    }

    pub(crate) fn original_text(&self, path: &Path) -> Result<Option<&str>> {
        self.initial()
            .map(std::str::from_utf8)
            .transpose()
            .map_err(|error| SetupError::parse(path, error))
    }

    pub(crate) fn was_created(&self) -> bool {
        self.record
            .as_ref()
            .is_some_and(|record| record.initial.is_none())
    }

    pub(crate) fn exact_installation(&self, before: &Snapshot) -> bool {
        self.record
            .as_ref()
            .is_some_and(|record| record.restore_exact && record.installed == before.image())
    }

    pub(in crate::io) fn created_dirs(&self, target: &Path) -> Vec<PathBuf> {
        self.record.as_ref().map_or_else(Vec::new, |record| {
            record
                .created_dirs
                .iter()
                .filter(|dir| target.starts_with(dir) && dir != &target)
                .cloned()
                .collect()
        })
    }

    pub(crate) fn installed(self, change: &Change, contains_owned: bool) -> Result<Option<Change>> {
        let Some((path, snapshot)) = self.storage else {
            return Ok(None);
        };
        let installed = image(change.after.as_deref());
        let record = match self.record {
            Some(record) if contains_owned || record.installed == change.before.image() => {
                let restore_exact =
                    record.restore_exact && record.installed == change.before.image();
                Record {
                    installed,
                    restore_exact,
                    ..record
                }
            }
            _ => Record {
                initial: change.before.bytes.clone(),
                installed,
                created_dirs: change.missing_dirs().to_vec(),
                restore_exact: true,
            },
        };
        let bytes = serde_json::to_vec(&record).map_err(|error| SetupError::parse(&path, error))?;
        Change::new(path, snapshot, Some(bytes), false)
    }

    pub(crate) fn removed(self) -> Result<Option<Change>> {
        match self.storage {
            Some((path, snapshot)) => Change::new(path, snapshot, None, false),
            None => Ok(None),
        }
    }
}

pub(super) fn suffix(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(extension);
    PathBuf::from(name)
}
