//! Durable, content-verified pre-images for guarded setup operations.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::{Operation, Plan};
use crate::io::storage::{Snapshot, checked_child, hash, image, write_once};
use crate::{Result, SetupError};

#[derive(Deserialize, Serialize)]
pub(crate) struct Manifest {
    pub(crate) id: String,
    pub(crate) operation: Operation,
    pub(crate) selection: String,
    created_unix_secs: u64,
    pub(crate) files: Vec<Entry>,
}

#[derive(Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct Entry {
    pub(crate) path: PathBuf,
    pub(crate) pre_image_sha256: String,
    pub(crate) post_image_sha256: String,
}

pub(super) fn save(plan: &Plan) -> Result<()> {
    let Some(data_dir) = plan.data_dir.as_deref() else {
        return Ok(());
    };
    let directory = directory(data_dir, &plan.id)?;
    let path = directory.join("manifest.json");
    let manifest = describe(plan, &path)?;
    save_baselines(plan, &directory)?;
    let bytes =
        serde_json::to_vec_pretty(&manifest).map_err(|error| SetupError::parse(&path, error))?;
    write_once(&path, &bytes)?;
    let existing = read(data_dir, &plan.id)?;
    verify_saved(&manifest, &existing, &path)
}

fn describe(plan: &Plan, path: &Path) -> Result<Manifest> {
    let created_unix_secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|error| SetupError::parse(path, error))?
        .as_secs();
    let files = plan
        .edits
        .iter()
        .map(|change| Entry {
            path: change.path.clone(),
            pre_image_sha256: change.pre_image_sha256(),
            post_image_sha256: change.post_image_sha256(),
        })
        .collect();
    Ok(Manifest {
        id: plan.id.clone(),
        operation: plan.operation,
        selection: plan.selection.clone(),
        created_unix_secs,
        files,
    })
}

fn save_baselines(plan: &Plan, directory: &Path) -> Result<()> {
    for (index, change) in plan.edits.iter().enumerate() {
        if let Some(bytes) = change.before.bytes.as_deref() {
            let path = baseline_path(directory, index);
            write_once(&path, bytes)?;
            read_baseline(directory, index, &change.pre_image_sha256())?;
        }
    }
    Ok(())
}

pub(super) fn archive_conflict(plan: &Plan, path: &Path) -> Result<()> {
    let Some(data) = plan.data_dir.as_deref() else {
        return Ok(());
    };
    let directory = directory(data, &plan.id)?;
    let key = hash(path.as_os_str().as_encoded_bytes());
    let observed = Snapshot::read(path)?;
    let observed_hash = observed.image();
    if let Some(bytes) = observed.bytes.as_deref() {
        write_once(
            &directory.join(format!("{key}.{observed_hash}.observed")),
            bytes,
        )?;
    }
    if let Some(desired) = plan.edits.iter().find(|change| change.path == path)
        && let Some(bytes) = desired.after.as_deref()
    {
        write_once(&directory.join(format!("{key}.planned")), bytes)?;
    }
    write_once(
        &directory.join(format!("{key}.{observed_hash}.sha256")),
        observed_hash.as_bytes(),
    )
}

pub(crate) fn directory(data_dir: &Path, id: &str) -> Result<PathBuf> {
    if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(SetupError::BackupNotFound(id.into()));
    }
    checked_child(data_dir, &Path::new("backups/setup").join(id))
}

pub(crate) fn read(data_dir: &Path, id: &str) -> Result<Manifest> {
    let path = directory(data_dir, id)?.join("manifest.json");
    let manifest = Snapshot::read(&path)?;
    let bytes = manifest
        .bytes
        .ok_or_else(|| SetupError::BackupNotFound(id.into()))?;
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|error| SetupError::parse(&path, error))?;
    if manifest.id != id {
        return Err(SetupError::PlanMismatch);
    }
    Ok(manifest)
}

pub(crate) fn read_baseline(
    directory: &Path,
    index: usize,
    expected: &str,
) -> Result<Option<Vec<u8>>> {
    let path = baseline_path(directory, index);
    let bytes = Snapshot::read(&path)?.bytes;
    let actual = image(bytes.as_deref());
    if actual != expected {
        return Err(SetupError::PreImage {
            path,
            expected: expected.into(),
            actual,
        });
    }
    Ok(bytes)
}

fn baseline_path(directory: &Path, index: usize) -> PathBuf {
    directory.join(format!("{index}.before"))
}

fn verify_saved(new: &Manifest, existing: &Manifest, path: &Path) -> Result<()> {
    if new.operation != existing.operation
        || new.selection != existing.selection
        || new.files != existing.files
    {
        return Err(SetupError::PostImage(path.into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
