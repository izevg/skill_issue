use std::path::{Path, PathBuf};

use super::provenance::suffix;
use super::{Change, Plan, manifest};
use crate::io::storage::{
    Identity, Snapshot, canonical_target, create_dirs, lock_all, metadata, parent, prune_dirs,
    replace, write_once,
};
use crate::{Result, SetupError};

pub(super) fn apply(plan: &Plan) -> Result<()> {
    if plan.edits.is_empty() {
        if plan.prune.is_empty() {
            return Ok(());
        }
        let _locks = lock_all(plan.prune.iter().cloned())?;
        return prune_dirs(plan.prune.clone());
    }
    let all: Vec<&Change> = plan.edits.iter().chain(&plan.auxiliary).collect();
    let paths = all
        .iter()
        .flat_map(|change| [change.path.clone(), change.anchor.clone()]);
    let _locks = lock_all(paths)?;
    verify_all(&all)?;
    manifest::save(plan)?;
    save_adjacent_backups(&plan.edits)?;
    if let Err(error) = commit(&all) {
        return report_failure(plan, error);
    }
    prune_dirs(plan.prune.clone())
}

fn report_failure(plan: &Plan, error: SetupError) -> Result<()> {
    if let SetupError::PostImage(path) = &error
        && let Err(archive) = manifest::archive_conflict(plan, path)
    {
        return Err(SetupError::ConflictArchive {
            mismatch: Box::new(error),
            archive: Box::new(archive),
        });
    }
    Err(error)
}

fn verify_all(changes: &[&Change]) -> Result<()> {
    for change in changes {
        let check = canonical_target(&change.path)? == change.path
            && Identity::directory(&change.anchor)? == change.anchor_identity;
        if !check {
            return Err(stale_parent(change));
        }
        for path in &change.missing {
            if metadata(path)?.is_some() {
                return Err(stale_parent(change));
            }
        }
        change.before.verify(&change.path)?;
    }
    Ok(())
}

fn stale_parent(change: &Change) -> SetupError {
    SetupError::PreImage {
        path: change.path.clone(),
        expected: change.pre_image_sha256(),
        actual: "parent directory changed".into(),
    }
}

fn save_adjacent_backups(changes: &[Change]) -> Result<()> {
    for change in changes {
        if change.backup
            && let Some(bytes) = change.before.bytes.as_deref()
        {
            write_once(&suffix(&change.path, ".skill-issue.bak"), bytes)?;
        }
    }
    Ok(())
}

fn commit(changes: &[&Change]) -> Result<()> {
    for (index, change) in changes.iter().enumerate() {
        if let Err(operation) = commit_one(change) {
            return recover(operation, &changes[..index], change);
        }
    }
    Ok(())
}

fn commit_one(change: &Change) -> Result<()> {
    if canonical_target(&change.path)? != change.path
        || Identity::directory(&change.anchor)? != change.anchor_identity
    {
        return Err(stale_parent(change));
    }
    create_dirs(parent(&change.path)?)?;
    replace(&change.path, &change.before, change.after.as_deref())
}

fn recover(operation: SetupError, previous: &[&Change], current: &Change) -> Result<()> {
    if matches!(
        operation,
        SetupError::PreImage { .. } | SetupError::PostImage(_)
    ) {
        return Err(operation);
    }
    let result = undo(current, true).and_then(|()| {
        for change in previous.iter().rev() {
            undo(change, false)?;
        }
        let dirs = previous
            .iter()
            .copied()
            .chain([current])
            .flat_map(|change| change.missing.iter().cloned())
            .collect::<Vec<PathBuf>>();
        prune_dirs(dirs)
    });
    match result {
        Ok(()) => Err(operation),
        Err(rollback) => Err(SetupError::Rollback {
            operation: Box::new(operation),
            rollback: Box::new(rollback),
        }),
    }
}

fn undo(change: &Change, may_be_unwritten: bool) -> Result<()> {
    let path: &Path = &change.path;
    let live = Snapshot::read(path)?;
    if may_be_unwritten && live.bytes == change.before.bytes {
        return change.before.verify(path);
    }
    if live.bytes != change.after {
        return Err(SetupError::PreImage {
            path: path.into(),
            expected: change.post_image_sha256(),
            actual: live.image(),
        });
    }
    replace(path, &live, change.before.bytes.as_deref())
}
