use std::path::{Path, PathBuf};

use super::HIDDEN_LEAF;
use crate::io::plan::manifest::{Entry, Manifest, directory, read, read_baseline};
use crate::io::plan::{Change, Operation, Plan, apply_confirmed};
use crate::io::storage::{Snapshot, canonical_target, metadata};
use crate::io::{Env, Scope, native_roots};
use crate::{HarnessId, Result, SetupError};

pub fn restore_library_isolate(
    env: &Env,
    project: &Path,
    backup_id: &str,
    confirm_maintenance: bool,
) -> Result<()> {
    if !confirm_maintenance {
        return Err(SetupError::GuardRequired);
    }
    let data = env.data_dir.as_deref().ok_or(SetupError::NoDataDir)?;
    let manifest = read(data, backup_id)?;
    let roots = allowed_roots(env, project, &manifest)?;
    let backup = directory(data, backup_id)?;
    let changes = restore_changes(&backup, &manifest.files, &roots)?;
    let plan = Plan::build(
        Operation::LibraryRestore,
        backup_id.into(),
        changes,
        env.data_dir.clone(),
    )?;
    apply_confirmed(&plan)
}

fn allowed_roots(env: &Env, project: &Path, manifest: &Manifest) -> Result<Vec<PathBuf>> {
    let (id, scope) = manifest_target(manifest)?;
    let library = crate::io::canonical_skill_library(env)?;
    let mut roots = Vec::new();
    for path in native_roots(env, project, id, scope)? {
        if metadata(&path)?.is_some_and(|entry| entry.is_dir()) {
            let root = dunce::canonicalize(&path).map_err(|error| SetupError::io(&path, error))?;
            if library
                .as_ref()
                .is_none_or(|library| !root.starts_with(library))
            {
                roots.push(root);
            }
        }
    }
    Ok(roots)
}

fn manifest_target(manifest: &Manifest) -> Result<(HarnessId, Scope)> {
    if manifest.operation != Operation::LibraryIsolate {
        return Err(SetupError::PlanMismatch);
    }
    let (id, scope) = manifest
        .selection
        .split_once(':')
        .ok_or(SetupError::PlanMismatch)?;
    let id = HarnessId::from_slug(id).ok_or(SetupError::PlanMismatch)?;
    let scope = match scope {
        "project" => Scope::Project,
        "user" => Scope::User,
        _ => return Err(SetupError::PlanMismatch),
    };
    Ok((id, scope))
}

fn restore_changes(backup: &Path, files: &[Entry], roots: &[PathBuf]) -> Result<Vec<Change>> {
    let mut changes = Vec::new();
    let (pairs, remainder) = files.as_chunks::<2>();
    if !remainder.is_empty() || pairs.is_empty() {
        return Err(SetupError::PlanMismatch);
    }
    for (index, [hidden, leaf]) in pairs.iter().enumerate() {
        verify_pair(hidden, leaf, roots)?;
        let visible = check_current(leaf)?;
        let archived = check_current(hidden)?;
        let original = read_baseline(backup, index * 2 + 1, &leaf.pre_image_sha256)?;
        changes.extend(Change::new(leaf.path.clone(), visible, original, false)?);
        changes.extend(Change::new(hidden.path.clone(), archived, None, false)?);
    }
    Ok(changes)
}

fn verify_pair(hidden: &Entry, leaf: &Entry, roots: &[PathBuf]) -> Result<()> {
    let rooted = roots.iter().any(|root| {
        leaf.path
            .strip_prefix(root)
            .is_ok_and(|relative| relative.components().count() == 2)
    });
    if !rooted
        || canonical_target(&leaf.path)? != leaf.path
        || leaf.path.file_name() != Some("SKILL.md".as_ref())
        || leaf.path.with_file_name(HIDDEN_LEAF) != hidden.path
        || leaf.pre_image_sha256 != hidden.post_image_sha256
        || hidden.pre_image_sha256 != "absent"
        || leaf.post_image_sha256 != "absent"
    {
        return Err(SetupError::PlanMismatch);
    }
    Ok(())
}

fn check_current(entry: &Entry) -> Result<Snapshot> {
    let live = Snapshot::read(&entry.path)?;
    let actual = live.image();
    if actual != entry.post_image_sha256 {
        return Err(SetupError::PreImage {
            path: entry.path.clone(),
            expected: entry.post_image_sha256.clone(),
            actual,
        });
    }
    Ok(live)
}
