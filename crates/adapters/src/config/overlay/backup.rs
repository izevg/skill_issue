//! Fsync-backed durable overlay backup creation, verification, and rollback target selection.

use std::{
    fs,
    hash::{BuildHasher, RandomState},
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use skill_issue_application::{
    ApplicationError,
    ports::{ClockPort, ImageDigests, OverlayBackupRequest},
};

use super::super::{ensure_disjoint_from_cache, invalid};
use crate::{clock::SystemClock, digest::sha256_hex};

#[cfg(test)]
#[path = "tests/backup.rs"]
mod tests;

#[derive(Deserialize, Serialize)]
pub(super) struct OverlayBackupManifest {
    pub(super) backup_id: String,
    pub(super) overlay_path: PathBuf,
    pub(super) existed: bool,
    // Backups predating explicit rollback compensation always guarded a present file.
    #[serde(default = "present")]
    pub(super) post_exists: bool,
    pub(super) pre_image_sha256: String,
    pub(super) post_image_sha256: String,
    pub(super) created_at_ms: u64,
}

fn present() -> bool {
    true
}

#[cfg(unix)]
pub(super) fn sync_directory(dir: &Path) -> Result<(), ApplicationError> {
    fs::File::open(dir)
        .and_then(|file| file.sync_all())
        .map_err(|e| ApplicationError::IoError(e.to_string()))
}

#[cfg(not(unix))]
pub(super) fn sync_directory(_dir: &Path) -> Result<(), ApplicationError> {
    Ok(())
}

fn write_synced_new(path: &Path, bytes: &[u8]) -> Result<(), ApplicationError> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| ApplicationError::IoError(e.to_string()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| ApplicationError::IoError(e.to_string()))
}

fn validate_backup_id(id: &str) -> Result<(), ApplicationError> {
    if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\', '\0']) {
        return Err(invalid("Invalid overlay backup ID"));
    }
    Ok(())
}

pub(super) fn create(
    folder: &Path,
    cache_dir: &Path,
    canonical_target: PathBuf,
    req: &OverlayBackupRequest,
) -> Result<String, ApplicationError> {
    if sha256_hex(req.original_content.as_bytes()) != req.digests.pre_image_sha256 {
        return Err(ApplicationError::PreImageMismatch(
            "Overlay backup content does not match pre_image_sha256".into(),
        ));
    }
    ensure_disjoint_from_cache(folder, cache_dir, "overlay_backups_dir")?;
    fs::create_dir_all(folder).map_err(|e| ApplicationError::IoError(e.to_string()))?;
    let now = SystemClock.now_ms();
    let nonce = RandomState::new().hash_one(now);
    let prefix = &req.digests.pre_image_sha256[..req.digests.pre_image_sha256.len().min(12)];
    let backup_id = format!("alias-{now}-{prefix}-{nonce:x}");
    let manifest = OverlayBackupManifest {
        backup_id: backup_id.clone(),
        overlay_path: canonical_target,
        existed: req.existed,
        post_exists: req.post_exists,
        pre_image_sha256: req.digests.pre_image_sha256.clone(),
        post_image_sha256: req.digests.post_image_sha256.clone(),
        created_at_ms: now,
    };
    write_synced_new(
        &folder.join(format!("{backup_id}.bak")),
        req.original_content.as_bytes(),
    )?;
    let meta =
        serde_json::to_vec(&manifest).map_err(|e| ApplicationError::IoError(e.to_string()))?;
    write_synced_new(&folder.join(format!("{backup_id}.meta.json")), &meta)?;
    sync_directory(folder)?;
    Ok(backup_id)
}

fn manifest_matches_plan(
    manifest: &OverlayBackupManifest,
    backup_id: &str,
    canonical_target: &Path,
    digests: &ImageDigests,
    bak_bytes: &[u8],
) -> bool {
    manifest.backup_id == backup_id
        && manifest.overlay_path == canonical_target
        && manifest.pre_image_sha256 == digests.pre_image_sha256
        && manifest.post_image_sha256 == digests.post_image_sha256
        && sha256_hex(bak_bytes) == digests.pre_image_sha256
}

pub(super) fn verify(
    folder: &Path,
    cache_dir: &Path,
    canonical_target: &Path,
    backup_id: &str,
    digests: &ImageDigests,
) -> Result<(), ApplicationError> {
    validate_backup_id(backup_id)?;
    ensure_disjoint_from_cache(folder, cache_dir, "overlay_backups_dir")?;
    let manifest_bytes = fs::read(folder.join(format!("{backup_id}.meta.json")))
        .map_err(|e| ApplicationError::IoError(e.to_string()))?;
    let manifest: OverlayBackupManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| ApplicationError::IoError(e.to_string()))?;
    let bak_bytes = fs::read(folder.join(format!("{backup_id}.bak")))
        .map_err(|e| ApplicationError::IoError(e.to_string()))?;
    if !manifest_matches_plan(&manifest, backup_id, canonical_target, digests, &bak_bytes) {
        return Err(ApplicationError::PreImageMismatch(
            "Overlay backup differs from the approved plan or target path".into(),
        ));
    }
    Ok(())
}

fn check_candidate_match(
    manifest: &OverlayBackupManifest,
    id: &str,
    canonical_target: &Path,
    live: (bool, &str),
    explicit: bool,
) -> Result<bool, ApplicationError> {
    if manifest.backup_id != id || manifest.overlay_path != canonical_target {
        if explicit {
            return Err(ApplicationError::PreImageMismatch(
                "Overlay backup does not belong to the active central overlay target".into(),
            ));
        }
        return Ok(false);
    }
    if manifest.post_exists != live.0 || manifest.post_image_sha256 != live.1 {
        if explicit {
            return Err(ApplicationError::PreImageMismatch(
                "Live overlay file differs from the rollback backup".into(),
            ));
        }
        return Ok(false);
    }
    Ok(true)
}

fn read_manifest_candidate(
    entry: &fs::DirEntry,
    canonical_target: &Path,
    live: (bool, &str),
    backup_id: Option<&str>,
) -> Result<Option<OverlayBackupManifest>, ApplicationError> {
    let name = entry.file_name();
    let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".meta.json")) else {
        return Ok(None);
    };
    if backup_id.is_some_and(|want| want != id) {
        return Ok(None);
    }
    let bytes = fs::read(entry.path()).map_err(|e| ApplicationError::IoError(e.to_string()))?;
    let manifest: OverlayBackupManifest =
        serde_json::from_slice(&bytes).map_err(|e| ApplicationError::IoError(e.to_string()))?;
    if !check_candidate_match(&manifest, id, canonical_target, live, backup_id.is_some())? {
        return Ok(None);
    }
    Ok(Some(manifest))
}

fn find_matching_manifest(
    folder: &Path,
    canonical_target: &Path,
    live: (bool, &str),
    backup_id: Option<&str>,
) -> Result<Option<OverlayBackupManifest>, ApplicationError> {
    let mut selected: Option<OverlayBackupManifest> = None;
    for entry in fs::read_dir(folder).map_err(|e| ApplicationError::IoError(e.to_string()))? {
        let entry = entry.map_err(|e| ApplicationError::IoError(e.to_string()))?;
        let Some(manifest) = read_manifest_candidate(&entry, canonical_target, live, backup_id)?
        else {
            continue;
        };
        if selected.as_ref().is_none_or(|prev| {
            (manifest.created_at_ms, manifest.backup_id.as_str())
                .cmp(&(prev.created_at_ms, prev.backup_id.as_str()))
                .is_gt()
        }) {
            selected = Some(manifest);
        }
    }
    Ok(selected)
}

pub(super) fn select_for_rollback(
    folder: &Path,
    cache_dir: &Path,
    canonical_target: &Path,
    live: (bool, &str),
    backup_id: Option<&str>,
) -> Result<Option<(OverlayBackupManifest, Vec<u8>)>, ApplicationError> {
    if let Some(id) = backup_id {
        validate_backup_id(id)?;
    }
    if !folder
        .try_exists()
        .map_err(|e| ApplicationError::IoError(e.to_string()))?
    {
        return Ok(None);
    }
    ensure_disjoint_from_cache(folder, cache_dir, "overlay_backups_dir")?;
    let Some(manifest) = find_matching_manifest(folder, canonical_target, live, backup_id)? else {
        return Ok(None);
    };
    let original = fs::read(folder.join(format!("{}.bak", manifest.backup_id)))
        .map_err(|e| ApplicationError::IoError(e.to_string()))?;
    if sha256_hex(&original) != manifest.pre_image_sha256 {
        return Err(ApplicationError::PreImageMismatch(
            "Overlay rollback backup bytes failed checksum verification".into(),
        ));
    }
    Ok(Some((manifest, original)))
}
