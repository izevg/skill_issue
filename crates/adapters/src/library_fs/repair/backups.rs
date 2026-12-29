use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use skill_issue_application::{
    ApplicationError,
    ports::{BackupCreateRequest, GuardedReplaceRequest, SkillFileTarget},
};
use skill_issue_domain::safety::FileImage;

use crate::{digest::sha256_hex, files::sync_directory};

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Manifest {
    backup_id: String,
    scope_root_id: String,
    skill_id: String,
    canonical_path: PathBuf,
    pre_image_sha256: String,
    post_image_sha256: String,
    created_at_ms: u64,
}

fn component(name: &str) -> Result<String, ApplicationError> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0', '%']) {
        return Err(ApplicationError::InvalidArgs(
            "Invalid backup path segment".into(),
        ));
    }
    Ok(name.replace(':', "%3A"))
}

fn io(error: impl std::fmt::Display) -> ApplicationError {
    ApplicationError::IoError(error.to_string())
}

fn folder(
    root: &Path,
    category: &str,
    target: &SkillFileTarget,
) -> Result<PathBuf, ApplicationError> {
    if !root.is_absolute() {
        return Err(ApplicationError::InvalidArgs(
            "Backup directory must be absolute".into(),
        ));
    }
    match category {
        "repair" => Ok(root
            .join(category)
            .join(component(&target.scope_root_id)?)
            .join(component(&target.skill_id)?)),
        "setup" => Ok(root.join(category).join(component(&target.skill_id)?)),
        _ => Err(ApplicationError::InvalidArgs(
            "Unknown backup category".into(),
        )),
    }
}

pub(super) fn create(
    root: &Path,
    path: &Path,
    req: &BackupCreateRequest,
    now: u64,
) -> Result<String, ApplicationError> {
    let folder = folder(root, &req.backup_dir_label, &req.target)?;
    fs::create_dir_all(&folder).map_err(io)?;
    let prefix = format!("{now}-{}-", &req.pre_image_sha256[..12]);
    let mut backup = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".bak")
        .tempfile_in(&folder)
        .map_err(io)?;
    let backup_id = backup
        .path()
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| io("Backup ID is not UTF-8"))?
        .to_owned();
    let manifest = Manifest {
        backup_id: backup_id.clone(),
        scope_root_id: req.target.scope_root_id.clone(),
        skill_id: req.target.skill_id.clone(),
        canonical_path: path.to_owned(),
        pre_image_sha256: req.pre_image_sha256.clone(),
        post_image_sha256: req.post_image_sha256.clone(),
        created_at_ms: now,
    };
    backup
        .write_all(req.original_content.as_bytes())
        .map_err(io)?;
    backup.as_file().sync_all().map_err(io)?;
    backup.keep().map_err(io)?;
    write_manifest(&folder, &manifest)?;
    sync_backup_path(root, &folder).map(|()| backup_id)
}

fn sync_backup_path(root: &Path, folder: &Path) -> Result<(), ApplicationError> {
    for directory in folder
        .ancestors()
        .take_while(|directory| directory.starts_with(root))
    {
        sync_directory(directory).map_err(io)?;
    }
    Ok(())
}

fn write_manifest(folder: &Path, manifest: &Manifest) -> Result<(), ApplicationError> {
    let mut metadata = tempfile::NamedTempFile::new_in(folder).map_err(io)?;
    serde_json::to_writer(metadata.as_file_mut(), manifest).map_err(io)?;
    metadata.as_file().sync_all().map_err(io)?;
    metadata
        .persist_noclobber(folder.join(format!("{}.meta.json", manifest.backup_id)))
        .map_err(io)?;
    Ok(())
}

fn read_manifest(folder: &Path, backup_id: &str) -> Result<Manifest, ApplicationError> {
    let meta = fs::read(folder.join(format!("{backup_id}.meta.json"))).map_err(io)?;
    serde_json::from_slice(&meta).map_err(io)
}

pub(super) fn verify(
    root: &Path,
    path: &Path,
    req: &GuardedReplaceRequest,
    post_hash: &str,
) -> Result<(), ApplicationError> {
    if req.plan_id.is_empty() || component(&req.backup_id)? != req.backup_id {
        return Err(ApplicationError::InvalidArgs(
            "Missing repair plan or invalid backup ID".into(),
        ));
    }
    let folder = folder(root, "repair", &req.target)?;
    let manifest = read_manifest(&folder, &req.backup_id)?;
    let original = fs::read(folder.join(format!("{}.bak", req.backup_id))).map_err(io)?;
    verify_image(path, req, post_hash, &manifest, &original)
}

fn verify_image(
    path: &Path,
    req: &GuardedReplaceRequest,
    post_hash: &str,
    manifest: &Manifest,
    original: &[u8],
) -> Result<(), ApplicationError> {
    let pre = &req.expected_pre.image;
    let valid = (
        &manifest.backup_id,
        &manifest.scope_root_id,
        &manifest.skill_id,
        manifest.canonical_path.as_path(),
    ) == (
        &req.backup_id,
        &req.target.scope_root_id,
        &req.target.skill_id,
        path,
    ) && manifest.post_image_sha256 == post_hash
        && sha256_hex(original) == manifest.pre_image_sha256
        && matches!(pre, FileImage::Present { sha256, .. } if *sha256 == manifest.pre_image_sha256);
    if !valid {
        return Err(ApplicationError::PreImageMismatch(
            "Durable backup differs from the approved repair".into(),
        ));
    }
    Ok(())
}
