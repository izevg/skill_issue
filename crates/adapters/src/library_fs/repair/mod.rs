mod backups;
mod prune;
mod rollback;

#[cfg(test)]
mod tests;

pub use prune::prune_backups;
pub use rollback::RollbackRepair;
pub(super) use rollback::rollback;

use skill_issue_application::{
    ApplicationError,
    ports::{BackupCreateRequest, ClockPort, GuardedReplaceRequest},
};
use skill_issue_domain::safety::{
    FileImage, GuardedTargetSnapshot, PatchOutcome, ReplacementCapability, WalkOutcome,
};
use std::path::Path;

use super::{Node, SKILL_LIMIT, denied, walk};
use crate::{clock::SystemClock, digest::sha256_hex};

struct Target {
    parent: Node,
    file: Node,
}

fn target(root: Node, rel: &str) -> Result<Target, ApplicationError> {
    let (directory, name) = rel.rsplit_once('/').unwrap_or((".", rel));
    if name != "SKILL.md" {
        return Err(denied(WalkOutcome::InvalidFileType));
    }
    let parent = walk::resolve(root, directory)?.node;
    if !parent.is_dir {
        return Err(denied(WalkOutcome::InvalidFileType));
    }
    let file = regular_child(&parent)?;
    Ok(Target { parent, file })
}

fn regular_child(parent: &Node) -> Result<Node, ApplicationError> {
    match walk::lookup(parent, "SKILL.md")? {
        walk::Entry::Node(file) if !file.is_dir && file.id.dev == parent.id.dev => Ok(file),
        _ => Err(denied(WalkOutcome::EscapeDenied)),
    }
}

fn snapshot(parent: &Node, file: &Node) -> Result<GuardedTargetSnapshot, ApplicationError> {
    let sha256 = sha256_hex(&file.read(SKILL_LIMIT)?);
    Ok(GuardedTargetSnapshot {
        parent_dir_identity: parent.id,
        image: FileImage::Present {
            identity: file.id,
            sha256,
        },
    })
}

pub(super) fn canonical_path(root: Node, rel: &str) -> Result<String, ApplicationError> {
    Ok(target(root, rel)?.file.path.to_string_lossy().into_owned())
}

pub(super) fn probe(
    root: Node,
    rel: &str,
) -> Result<(GuardedTargetSnapshot, ReplacementCapability), ApplicationError> {
    let target = target(root, rel)?;
    let capability = if walk::REPLACEMENT_AVAILABLE {
        ReplacementCapability::Conditional
    } else {
        ReplacementCapability::Unavailable
    };
    Ok((snapshot(&target.parent, &target.file)?, capability))
}

pub(super) fn backup(
    root: Node,
    directory: &Path,
    cache_dir: &Path,
    req: &BackupCreateRequest,
) -> Result<String, ApplicationError> {
    let target = target(root, &req.target.target_rel_path)?;
    if sha256_hex(req.original_content.as_bytes()) != req.pre_image_sha256 {
        return Err(ApplicationError::PreImageMismatch(
            req.target.target_rel_path.clone(),
        ));
    }
    backups::create(
        directory,
        cache_dir,
        &target.file.path,
        req,
        SystemClock.now_ms(),
    )
}

pub(super) fn replace(
    root: Node,
    directory: &Path,
    cache_dir: &Path,
    req: &GuardedReplaceRequest,
) -> Result<PatchOutcome, ApplicationError> {
    if !walk::REPLACEMENT_AVAILABLE {
        return Ok(PatchOutcome::GuardedWriteRequired);
    }
    let target = target(root.duplicate()?, &req.target.target_rel_path)?;
    let parent = &target.parent;
    drop(target.file);
    let _lock = parent.write_lock(directory, false)?;
    replace_locked(root, parent, (directory, cache_dir), req)
}

fn replace_locked(
    root: Node,
    parent: &Node,
    dirs: (&Path, &Path),
    req: &GuardedReplaceRequest,
) -> Result<PatchOutcome, ApplicationError> {
    let (directory, cache_dir) = dirs;
    let path = &req.target.target_rel_path;
    if !verify_preimage(root.duplicate()?, path, &req.expected_pre)? {
        return Ok(PatchOutcome::PreImageMismatch);
    }
    let file = regular_child(parent)?;
    let bytes = req.proposed_content.as_bytes();
    let hash = sha256_hex(bytes);
    let proposed = GuardedTargetSnapshot {
        parent_dir_identity: parent.id,
        image: FileImage::Present {
            identity: file.id,
            sha256: hash.clone(),
        },
    };
    if bytes.len() as u64 > SKILL_LIMIT || proposed != req.expected_post {
        return Ok(PatchOutcome::PostImageMismatch);
    }
    let (backup, _backup_lock) = backups::verify(directory, cache_dir, &file.path, req, &hash)?;
    let recheck = || verify_before_rename(root, req, &backup, cache_dir);
    let Some(staged) = walk::replace(parent, "SKILL.md", file, bytes, recheck)? else {
        return Ok(PatchOutcome::PreImageMismatch);
    };
    verify_postimage(
        parent,
        FileImage::Present {
            identity: staged,
            sha256: hash,
        },
    )
}

fn verify_before_rename(
    root: Node,
    req: &GuardedReplaceRequest,
    backup: &backups::Destination,
    cache_dir: &Path,
) -> Result<bool, ApplicationError> {
    let unchanged = verify_preimage(root, &req.target.target_rel_path, &req.expected_pre)?;
    backup.revalidate(cache_dir)?;
    Ok(unchanged)
}

fn verify_preimage(
    root: Node,
    path: &str,
    before: &GuardedTargetSnapshot,
) -> Result<bool, ApplicationError> {
    let current = target(root, path)?;
    snapshot(&current.parent, &current.file).map(|live| live == *before)
}

fn verify_postimage(parent: &Node, expected: FileImage) -> Result<PatchOutcome, ApplicationError> {
    let replaced = regular_child(parent)?;
    snapshot(parent, &replaced).map(|after| {
        if after.image == expected {
            PatchOutcome::Applied
        } else {
            PatchOutcome::PostImageMismatch
        }
    })
}
