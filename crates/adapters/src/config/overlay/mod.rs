//! Guarded central `aliases.toml` store with durable fsynced backups outside cache and atomic replace.

mod backup;
mod codec;

#[cfg(test)]
mod tests;

use std::{
    fs,
    hash::{BuildHasher, RandomState},
    io::{self, Write},
    path::{Path, PathBuf},
};

use skill_issue_application::{
    ApplicationError,
    ports::{
        AliasOverlayStorePort, ClockPort, ImageDigests, OverlayBackupRequest,
        OverlayReplaceRequest, OverlayRollbackResult, StoredOverlaySnapshot,
    },
};
use skill_issue_domain::governance::AliasOverlayFile;
use skill_issue_domain::safety::PatchOutcome;

use super::{ensure_disjoint_from_cache, invalid, resolve_canonical_prefix};
use crate::{clock::SystemClock, digest::sha256_hex};

const MAX_OVERLAY_BYTES: usize = 2 * 1024 * 1024;

/// Guarded filesystem store for central `$XDG_CONFIG_HOME/skill-issue/aliases.toml`.
#[derive(Debug, Clone)]
pub struct CentralAliasOverlayStore {
    path: PathBuf,
    backups_dir: PathBuf,
    cache_dir: PathBuf,
}

impl CentralAliasOverlayStore {
    /// Constructs a validated central overlay store outside `.git` repos and outside `cache_dir`.
    pub fn new(
        path: impl Into<PathBuf>,
        backups_dir: impl Into<PathBuf>,
        cache_dir: impl Into<PathBuf>,
    ) -> Result<Self, ApplicationError> {
        let path = path.into();
        let backups_dir = backups_dir.into();
        let cache_dir = cache_dir.into();
        validate_overlay_path(&path, &cache_dir)?;
        ensure_disjoint_from_cache(&backups_dir, &cache_dir, "overlay_backups_dir")?;
        Ok(Self {
            path,
            backups_dir,
            cache_dir,
        })
    }

    fn backup_folder(&self) -> PathBuf {
        self.backups_dir.join("aliases")
    }

    fn canonical_target(&self) -> Result<PathBuf, ApplicationError> {
        validate_overlay_path(&self.path, &self.cache_dir)?;
        resolve_canonical_prefix(&self.path)
    }

    fn read_raw_if_exists(&self) -> Result<(bool, String, String), ApplicationError> {
        validate_overlay_path(&self.path, &self.cache_dir)?;
        match fs::read(&self.path) {
            Ok(bytes) => {
                if bytes.len() > MAX_OVERLAY_BYTES {
                    return Err(invalid("Central alias overlay exceeds 2 MiB size limit"));
                }
                let text = String::from_utf8(bytes)
                    .map_err(|_| invalid("Central alias overlay must be valid UTF-8"))?;
                let digest = sha256_hex(text.as_bytes());
                Ok((true, text, digest))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok((false, String::new(), sha256_hex(b"")))
            }
            Err(error) => Err(ApplicationError::IoError(error.to_string())),
        }
    }

    fn atomic_write(&self, bytes: &[u8]) -> Result<(), ApplicationError> {
        validate_overlay_path(&self.path, &self.cache_dir)?;
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("Overlay path must have a parent directory"))?;
        fs::create_dir_all(parent).map_err(|e| ApplicationError::IoError(e.to_string()))?;
        let nonce = RandomState::new().hash_one(SystemClock.now_ms());
        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("Overlay filename must be UTF-8"))?;
        let temp_path = parent.join(format!(".{file_name}.{nonce:x}.tmp"));
        write_temp_and_rename(&temp_path, &self.path, bytes)?;
        backup::sync_directory(parent)
    }

    fn check_replacement_preconditions(
        &self,
        req: &OverlayReplaceRequest,
    ) -> Result<Option<PatchOutcome>, ApplicationError> {
        if req.plan_id.is_empty() {
            return Ok(Some(PatchOutcome::GuardedWriteRequired));
        }
        let (_, _, live_sha) = self.read_raw_if_exists()?;
        if live_sha != req.digests.pre_image_sha256 {
            return Ok(Some(PatchOutcome::PreImageMismatch));
        }
        let bytes = req.proposed_content.as_bytes();
        if bytes.len() > MAX_OVERLAY_BYTES || sha256_hex(bytes) != req.digests.post_image_sha256 {
            return Ok(Some(PatchOutcome::PostImageMismatch));
        }
        if !codec::parse_toml(&req.proposed_content)?
            .malformed_entries
            .is_empty()
        {
            return Ok(Some(PatchOutcome::ParseFailed));
        }
        Ok(None)
    }

    fn restore_verified(
        &self,
        manifest: &backup::OverlayBackupManifest,
        original: &[u8],
    ) -> Result<(), ApplicationError> {
        let (exists, _, digest) = self.read_raw_if_exists()?;
        if exists != manifest.post_exists || digest != manifest.post_image_sha256 {
            return Err(ApplicationError::PreImageMismatch(
                self.overlay_path().to_owned(),
            ));
        }
        self.restore_overlay_state(manifest.existed, original)?;
        let (exists, _, digest) = self.read_raw_if_exists()?;
        if exists != manifest.existed || digest != manifest.pre_image_sha256 {
            return Err(ApplicationError::PostImageMismatch(
                self.overlay_path().to_owned(),
            ));
        }
        Ok(())
    }

    fn restore_overlay_state(
        &self,
        existed: bool,
        original: &[u8],
    ) -> Result<(), ApplicationError> {
        validate_overlay_path(&self.path, &self.cache_dir)?;
        if !existed {
            match fs::remove_file(&self.path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(ApplicationError::IoError(err.to_string())),
            }
            if let Some(parent) = self.path.parent() {
                backup::sync_directory(parent)?;
            }
            Ok(())
        } else {
            self.atomic_write(original)
        }
    }
}

fn write_temp_and_rename(
    temp_path: &Path,
    dest: &Path,
    bytes: &[u8],
) -> Result<(), ApplicationError> {
    let write_result = (|| -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(temp_path, dest)?;
        Ok(())
    })();
    if let Err(error) = write_result {
        cleanup_temp_file(temp_path, error)?;
    }
    Ok(())
}

fn cleanup_temp_file(temp_path: &Path, primary: io::Error) -> Result<(), ApplicationError> {
    if temp_path.exists()
        && let Err(clean_err) = fs::remove_file(temp_path)
    {
        return Err(ApplicationError::IoError(format!(
            "{primary}; cleanup failed: {clean_err}"
        )));
    }
    Err(ApplicationError::IoError(primary.to_string()))
}

pub(crate) fn validate_overlay_path(path: &Path, cache_dir: &Path) -> Result<(), ApplicationError> {
    if !path.is_absolute()
        || path
            .file_name()
            .is_none_or(|name| name.to_string_lossy().starts_with('.'))
    {
        return Err(invalid(
            "Central alias overlay must be an absolute non-dotfile path",
        ));
    }
    reject_symlink(path)?;
    let resolved = resolve_canonical_prefix(path)?;
    ensure_outside_repositories(&resolved)?;
    ensure_disjoint_from_cache(&resolved, cache_dir, "alias_overlay_file")
}

fn reject_symlink(path: &Path) -> Result<(), ApplicationError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => {
            return Err(invalid("Alias overlay must not be a symlink"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(ApplicationError::IoError(error.to_string())),
    }
    Ok(())
}

fn ensure_outside_repositories(resolved: &Path) -> Result<(), ApplicationError> {
    for ancestor in resolved.ancestors().skip(1) {
        match fs::symlink_metadata(ancestor.join(".git")) {
            Ok(_) => {
                return Err(invalid(
                    "Central alias overlay must reside outside project repositories",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(ApplicationError::IoError(error.to_string())),
        }
    }
    Ok(())
}

impl AliasOverlayStorePort for CentralAliasOverlayStore {
    fn overlay_path(&self) -> &str {
        self.path.to_str().unwrap_or_default()
    }

    fn read_overlay(&self) -> Result<StoredOverlaySnapshot, ApplicationError> {
        let (exists, raw_content, sha256) = self.read_raw_if_exists()?;
        let parsed = if !exists || raw_content.trim().is_empty() {
            AliasOverlayFile::default()
        } else {
            codec::parse_toml(&raw_content)?
        };
        Ok(StoredOverlaySnapshot {
            exists,
            raw_content,
            sha256,
            parsed,
        })
    }

    fn parse_untrusted_overlay(&self, raw: &str) -> Result<AliasOverlayFile, ApplicationError> {
        if raw.len() > MAX_OVERLAY_BYTES {
            return Err(invalid("Imported alias overlay exceeds 2 MiB size limit"));
        }
        codec::parse_untrusted(raw)
    }

    fn render_overlay(&self, file: &AliasOverlayFile) -> Result<String, ApplicationError> {
        codec::render_toml(file)
    }

    fn sha256_hex(&self, bytes: &[u8]) -> String {
        sha256_hex(bytes)
    }

    fn create_backup(&self, req: &OverlayBackupRequest) -> Result<String, ApplicationError> {
        let canonical_target = self.canonical_target()?;
        backup::create(
            &self.backup_folder(),
            &self.cache_dir,
            canonical_target,
            req,
        )
    }

    fn apply_replacement(
        &self,
        req: &OverlayReplaceRequest,
    ) -> Result<PatchOutcome, ApplicationError> {
        if let Some(early) = self.check_replacement_preconditions(req)? {
            return Ok(early);
        }
        let canonical_target = self.canonical_target()?;
        backup::verify(
            &self.backup_folder(),
            &self.cache_dir,
            &canonical_target,
            &req.backup_id,
            &req.digests,
        )?;
        self.atomic_write(req.proposed_content.as_bytes())?;
        let (_, _, after_sha) = self.read_raw_if_exists()?;
        Ok(if after_sha == req.digests.post_image_sha256 {
            PatchOutcome::Applied
        } else {
            PatchOutcome::PostImageMismatch
        })
    }

    fn rollback(
        &self,
        backup_id: Option<&str>,
        confirm: bool,
    ) -> Result<Option<OverlayRollbackResult>, ApplicationError> {
        let (exists, _, live_sha) = self.read_raw_if_exists()?;
        let canonical_target = self.canonical_target()?;
        let Some((manifest, original)) = backup::select_for_rollback(
            &self.backup_folder(),
            &self.cache_dir,
            &canonical_target,
            (exists, &live_sha),
            backup_id,
        )?
        else {
            return Ok(None);
        };
        let applied = confirm && backup_id.is_some();
        if applied {
            self.restore_verified(&manifest, &original)?;
        }
        Ok(Some(OverlayRollbackResult {
            applied,
            restored_exists: manifest.existed,
            backup_id: manifest.backup_id,
            digests: ImageDigests {
                pre_image_sha256: manifest.post_image_sha256,
                post_image_sha256: manifest.pre_image_sha256,
            },
        }))
    }
}
