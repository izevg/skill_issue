mod diff;
pub(crate) mod provenance;
mod transaction;

pub(crate) mod manifest;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::storage::{
    Identity, Snapshot, existing_directory, hash, image, missing_parents, parent,
};
use crate::{Result, SetupError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Setup,
    Uninstall,
    LibraryIsolate,
    LibraryRestore,
    CompanionInstall,
    CompanionUninstall,
}

#[derive(Debug, Clone, Copy)]
pub struct ApplyGuard<'a> {
    pub plan_id: &'a str,
    pub expect_sha256: &'a str,
    pub confirm_maintenance: bool,
}

/// A dry-run preview and its exact, executable plan.
pub struct Plan {
    operation: Operation,
    selection: String,
    id: String,
    pre_image: String,
    edits: Vec<Change>,
    auxiliary: Vec<Change>,
    prune: Vec<PathBuf>,
    data_dir: Option<PathBuf>,
    divergent: Vec<PathBuf>,
}

impl Plan {
    pub fn operation(&self) -> Operation {
        self.operation
    }

    pub fn plan_id(&self) -> &str {
        &self.id
    }

    /// For multiple files, SHA-256 of the ordered path and pre-image pairs.
    pub fn pre_image_sha256(&self) -> &str {
        &self.pre_image
    }

    pub fn changes(&self) -> impl ExactSizeIterator<Item = &Change> {
        self.edits.iter()
    }

    pub fn divergent_skill_roots(&self) -> &[PathBuf] {
        &self.divergent
    }

    pub(crate) fn build(
        operation: Operation,
        selection: String,
        edits: Vec<Change>,
        data_dir: Option<PathBuf>,
    ) -> Result<Self> {
        let pre_image = match edits.as_slice() {
            [change] => change.pre_image_sha256(),
            [] => "absent".into(),
            _ => fingerprint(
                edits
                    .iter()
                    .map(|edit| (&edit.path, edit.pre_image_sha256())),
            ),
        };
        let data_dir = data_dir
            .as_deref()
            .map(super::storage::canonical_target)
            .transpose()?;
        let mut key = format!("{operation:?}\n{selection:?}\n{pre_image}\n{data_dir:?}\n");
        key.push_str(&fingerprint(
            edits.iter().map(|edit| (&edit.path, edit.planned_image())),
        ));
        Ok(Self {
            operation,
            selection,
            id: hash(key.as_bytes()),
            pre_image,
            edits,
            data_dir,
            auxiliary: Vec::new(),
            prune: Vec::new(),
            divergent: Vec::new(),
        })
    }

    pub(crate) fn with_setup_metadata(
        mut self,
        auxiliary: Vec<Change>,
        prune: Vec<PathBuf>,
        divergent: Vec<PathBuf>,
    ) -> Self {
        self.auxiliary = auxiliary;
        self.prune = prune;
        self.divergent = divergent;
        self
    }

    pub(crate) fn with_pruned_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.prune = dirs;
        self
    }
}

fn fingerprint(pairs: impl Iterator<Item = (impl AsRef<Path>, String)>) -> String {
    use sha2::{Digest, Sha256};
    let mut state = Sha256::new();
    for (path, image) in pairs {
        let name = path.as_ref().as_os_str().as_encoded_bytes();
        state.update(name.len().to_be_bytes());
        state.update(name);
        state.update(image.as_bytes());
    }
    super::storage::hex(&state.finalize())
}

pub struct Change {
    path: PathBuf,
    before: Snapshot,
    after: Option<Vec<u8>>,
    backup: bool,
    anchor: PathBuf,
    anchor_identity: Identity,
    missing: Vec<PathBuf>,
}

impl Change {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn before(&self) -> &Snapshot {
        &self.before
    }

    pub fn pre_image_sha256(&self) -> String {
        self.before.image()
    }

    pub fn post_image_sha256(&self) -> String {
        image(self.after.as_deref())
    }

    pub fn unified_diff(&self) -> String {
        diff::unified(
            &self.path,
            self.before.bytes.as_deref(),
            self.after.as_deref(),
        )
    }

    pub(crate) fn new(
        path: PathBuf,
        before: Snapshot,
        after: Option<Vec<u8>>,
        backup: bool,
    ) -> Result<Option<Self>> {
        if before.bytes == after {
            return Ok(None);
        }
        let anchor = existing_directory(parent(&path)?)?.to_path_buf();
        let anchor_identity = Identity::directory(&anchor)?;
        let missing = missing_parents(&path)?;
        Ok(Some(Self {
            path,
            before,
            after,
            backup,
            anchor,
            anchor_identity,
            missing,
        }))
    }

    pub(super) fn missing_dirs(&self) -> &[PathBuf] {
        &self.missing
    }

    fn planned_image(&self) -> String {
        format!(
            "{} {:?} {:?} {:?}",
            self.post_image_sha256(),
            self.before.identity,
            self.before.permissions,
            self.anchor_identity
        )
    }
}

pub fn apply(plan: &Plan, guard: ApplyGuard<'_>) -> Result<()> {
    if !guard.confirm_maintenance {
        return Err(SetupError::GuardRequired);
    }
    if plan.pre_image != guard.expect_sha256 {
        let path = plan
            .edits
            .first()
            .map_or_else(PathBuf::new, |change| change.path.clone());
        return Err(SetupError::PreImage {
            path,
            expected: guard.expect_sha256.into(),
            actual: plan.pre_image.clone(),
        });
    }
    if guard.plan_id != plan.id {
        return Err(SetupError::PlanMismatch);
    }
    transaction::apply(plan)
}

pub(crate) fn apply_confirmed(plan: &Plan) -> Result<()> {
    apply(
        plan,
        ApplyGuard {
            plan_id: plan.plan_id(),
            expect_sha256: plan.pre_image_sha256(),
            confirm_maintenance: true,
        },
    )
}
