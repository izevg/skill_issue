use std::path::Path;

use skill_issue_application::{
    ApplicationError,
    ports::{BackupCreateRequest, GuardedReplaceRequest, SkillFileTarget},
};
use skill_issue_domain::safety::{FileImage, GuardedTargetSnapshot, PatchOutcome};

use super::{Node, SKILL_LIMIT, backup, backups, replace, target, walk};
use crate::digest::sha256_hex;

#[cfg(test)]
#[path = "tests/rollback.rs"]
mod tests;

#[derive(Debug)]
pub struct RollbackRepair {
    pub applied: bool,
    pub backup_id: String,
    pub pre_image_sha256: String,
    pub post_image_sha256: String,
}

pub(in crate::library_fs) fn rollback(
    root: Node,
    dirs: (&Path, &Path),
    skill: &SkillFileTarget,
    backup_id: Option<&str>,
    confirm: bool,
) -> Result<Option<RollbackRepair>, ApplicationError> {
    let live = target(root.duplicate()?, &skill.target_rel_path)?;
    let bytes = live.file.read(SKILL_LIMIT)?;
    let sha256 = sha256_hex(&bytes);
    let Some((selected, original)) =
        verified_backup(dirs, skill, &live.file.path, &sha256, backup_id)?
    else {
        return Ok(None);
    };
    let applied = confirm && backup_id.is_some();
    let result = RollbackRepair {
        applied,
        backup_id: selected.backup_id,
        pre_image_sha256: selected.post_image_sha256,
        post_image_sha256: selected.pre_image_sha256,
    };
    if applied {
        let current = String::from_utf8(bytes).map_err(backups::io)?;
        let image = GuardedTargetSnapshot {
            parent_dir_identity: live.parent.id,
            image: FileImage::Present {
                identity: live.file.id,
                sha256,
            },
        };
        drop(live.file);
        restore(root, dirs, skill, image, &result, (current, original))?;
    }
    Ok(Some(result))
}

fn verified_backup(
    dirs: (&Path, &Path),
    skill: &SkillFileTarget,
    path: &Path,
    sha256: &str,
    backup_id: Option<&str>,
) -> Result<Option<(backups::Manifest, String)>, ApplicationError> {
    let folder = backups::folder(dirs.0, "repair", skill)?;
    if !folder.try_exists().map_err(backups::io)? {
        return Ok(None);
    }
    let destination = backups::Destination::open(dirs.0, folder, dirs.1)?;
    let _lock = destination.lock(true)?;
    let Some(selected) = select(&destination, skill, path, sha256, backup_id)? else {
        return Ok(None);
    };
    let content = original(&destination, &selected)?;
    destination.revalidate(dirs.1)?;
    Ok(Some((selected, content)))
}

fn select(
    destination: &backups::Destination,
    skill: &SkillFileTarget,
    path: &Path,
    sha256: &str,
    backup_id: Option<&str>,
) -> Result<Option<backups::Manifest>, ApplicationError> {
    let mut selection: Option<backups::Manifest> = None;
    for file in walk::list(&destination.node)? {
        let Some(id) = file.strip_suffix(".meta.json") else {
            continue;
        };
        if backup_id.is_some_and(|expected| id != expected) {
            continue;
        }
        let manifest = destination.manifest(id)?;
        if !same_target(&manifest, id, skill, path) {
            continue;
        }
        if manifest.post_image_sha256 != sha256 {
            if backup_id.is_some() {
                return Err(ApplicationError::PreImageMismatch(
                    "Live image differs from the rollback backup".into(),
                ));
            }
            continue;
        }
        if selection.as_ref().is_none_or(|prev| {
            (manifest.created_at_ms, id)
                .cmp(&(prev.created_at_ms, prev.backup_id.as_str()))
                .is_gt()
        }) {
            selection = Some(manifest);
        }
    }
    Ok(selection)
}

fn same_target(
    manifest: &backups::Manifest,
    id: &str,
    skill: &SkillFileTarget,
    path: &Path,
) -> bool {
    manifest.backup_id == id
        && manifest.scope_root_id == skill.scope_root_id
        && manifest.skill_id == skill.skill_id
        && manifest.canonical_path == path
        && manifest
            .target_rel_path
            .as_ref()
            .is_none_or(|relative| relative == &skill.target_rel_path)
}

fn original(
    destination: &backups::Destination,
    manifest: &backups::Manifest,
) -> Result<String, ApplicationError> {
    let bytes = destination.read(&format!("{}.bak", manifest.backup_id), SKILL_LIMIT)?;
    if sha256_hex(&bytes) != manifest.pre_image_sha256 {
        return Err(ApplicationError::PreImageMismatch(
            "Rollback backup bytes failed verification".into(),
        ));
    }
    String::from_utf8(bytes).map_err(backups::io)
}

fn restore(
    root: Node,
    dirs: (&Path, &Path),
    skill: &SkillFileTarget,
    before: GuardedTargetSnapshot,
    approved: &RollbackRepair,
    images: (String, String),
) -> Result<(), ApplicationError> {
    let FileImage::Present { identity, .. } = before.image else {
        return Err(ApplicationError::PreImageMismatch(
            "Rollback target was absent".into(),
        ));
    };
    let (directory, cache) = dirs;
    let backup_id = backup(
        root.duplicate()?,
        directory,
        cache,
        &BackupCreateRequest {
            target: skill.clone(),
            original_content: images.0,
            pre_image_sha256: approved.pre_image_sha256.clone(),
            post_image_sha256: approved.post_image_sha256.clone(),
            backup_dir_label: "repair".into(),
        },
    )?;
    let expected_post = GuardedTargetSnapshot {
        parent_dir_identity: before.parent_dir_identity,
        image: FileImage::Present {
            identity,
            sha256: approved.post_image_sha256.clone(),
        },
    };
    let result = replace(
        root,
        directory,
        cache,
        &GuardedReplaceRequest {
            target: skill.clone(),
            backup_id,
            plan_id: approved.backup_id.as_str().into(),
            expected_pre: before,
            expected_post,
            proposed_content: images.1,
        },
    )?;
    match result {
        PatchOutcome::Applied => Ok(()),
        PatchOutcome::GuardedWriteRequired => Err(ApplicationError::GuardedWriteRequired(
            skill.target_rel_path.clone(),
        )),
        PatchOutcome::PreImageMismatch => Err(ApplicationError::PreImageMismatch(
            skill.target_rel_path.clone(),
        )),
        PatchOutcome::PostImageMismatch | PatchOutcome::ParseFailed => Err(
            ApplicationError::PostImageMismatch(skill.target_rel_path.clone()),
        ),
    }
}
