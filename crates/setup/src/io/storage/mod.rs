mod atomic;
mod locks;
mod snapshot;

use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{Result, SetupError};

pub(super) use atomic::{create_dirs, sync_directory};
pub(crate) use atomic::{replace, write_once};
pub(super) use locks::lock_all;
pub(super) use snapshot::Identity;
pub(crate) use snapshot::Snapshot;

pub(crate) fn hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub(super) fn hex(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 15)]));
    }
    encoded
}

pub(crate) fn image(bytes: Option<&[u8]>) -> String {
    bytes.map_or_else(|| "absent".into(), hash)
}

pub(crate) fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(SetupError::io(path, error)),
    }
}

pub(crate) fn canonical_target(path: &Path) -> Result<PathBuf> {
    reject_parent_components(path)?;
    let path = std::path::absolute(path).map_err(|error| SetupError::io(path, error))?;
    reject_parent_components(&path)?;
    let parent = parent(&path)?;
    let existing = existing_directory(parent)?;
    let anchor = dunce::canonicalize(existing).map_err(|error| SetupError::io(existing, error))?;
    let suffix = path
        .strip_prefix(existing)
        .map_err(|_| SetupError::InvalidPath(path.clone()))?;
    Ok(anchor.join(suffix))
}

pub(crate) fn checked_child(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(SetupError::InvalidPath(relative.into()));
    }
    let mut path = root.to_path_buf();
    for part in relative.components() {
        path.push(part);
        if metadata(&path)?.is_some_and(|entry| entry.is_symlink()) {
            return Err(SetupError::InvalidFileType(path));
        }
    }
    Ok(path)
}

fn reject_parent_components(path: &Path) -> Result<()> {
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(SetupError::InvalidPath(path.into()));
    }
    Ok(())
}

pub(crate) fn parent(path: &Path) -> Result<&Path> {
    path.parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| SetupError::InvalidPath(path.into()))
}

pub(super) fn existing_directory(path: &Path) -> Result<&Path> {
    for candidate in path.ancestors() {
        match metadata(candidate)? {
            Some(entry) if entry.is_dir() || entry.is_symlink() => return Ok(candidate),
            Some(_) => return Err(SetupError::InvalidFileType(candidate.into())),
            None => {}
        }
    }
    Err(SetupError::InvalidPath(path.into()))
}

pub(super) fn missing_parents(path: &Path) -> Result<Vec<PathBuf>> {
    let parent = parent(path)?;
    let present = existing_directory(parent)?;
    Ok(parent
        .ancestors()
        .take_while(|ancestor| *ancestor != present)
        .map(Path::to_path_buf)
        .collect())
}

pub(super) fn prune_dirs(mut dirs: Vec<PathBuf>) -> Result<()> {
    dirs.sort_unstable_by_key(|path| std::cmp::Reverse(path.components().count()));
    for dir in dirs {
        match fs::remove_dir(&dir) {
            Ok(()) => sync_directory(parent(&dir)?)?,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound
                ) => {}
            Err(error) => return Err(SetupError::io(&dir, error)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
