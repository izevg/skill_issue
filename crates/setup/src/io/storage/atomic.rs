use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Identity, Snapshot, metadata, parent};
use crate::{Result, SetupError};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
const MAX_TEMP_ATTEMPTS: usize = 64;

pub(crate) fn replace(path: &Path, before: &Snapshot, after: Option<&[u8]>) -> Result<()> {
    let directory = parent(path)?;
    let identity = Identity::directory(directory)?;
    let verify = || verify_entry(path, before, directory, &identity);
    match after {
        Some(bytes) => with_staged(directory, bytes, before.permissions.clone(), |temporary| {
            verify()?;
            publish(temporary, path, before)
        })?,
        None => {
            verify()?;
            fs::remove_file(path).map_err(|error| SetupError::io(path, error))?;
        }
    }
    verify_written(directory, path, after)
}

fn verify_entry(
    path: &Path,
    before: &Snapshot,
    directory: &Path,
    identity: &Identity,
) -> Result<()> {
    if *identity != Identity::directory(directory)? {
        return Err(SetupError::PreImage {
            path: path.into(),
            expected: before.image(),
            actual: "parent directory changed".into(),
        });
    }
    before.verify(path)
}

fn verify_written(directory: &Path, path: &Path, after: Option<&[u8]>) -> Result<()> {
    sync_directory(directory)?;
    if Snapshot::read(path)?.bytes.as_deref() != after {
        return Err(SetupError::PostImage(path.into()));
    }
    Ok(())
}

fn publish(temporary: &Path, path: &Path, before: &Snapshot) -> Result<()> {
    if before.bytes.is_some() {
        return fs::rename(temporary, path).map_err(|error| SetupError::io(path, error));
    }
    match fs::hard_link(temporary, path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(SetupError::PreImage {
            path: path.into(),
            expected: "absent".into(),
            actual: Snapshot::read(path)?.image(),
        }),
        Err(error) => Err(SetupError::io(path, error)),
    }
}

pub(crate) fn write_once(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(entry) = metadata(path)? {
        return if entry.is_file() {
            Ok(())
        } else {
            Err(SetupError::InvalidFileType(path.into()))
        };
    }
    let directory = parent(path)?;
    create_dirs(directory)?;
    with_staged(directory, bytes, None, |temporary| {
        link_backup(temporary, path, directory)
    })
}

fn link_backup(temporary: &Path, path: &Path, directory: &Path) -> Result<()> {
    match fs::hard_link(temporary, path) {
        Ok(()) => sync_directory(directory),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            let entry = fs::symlink_metadata(path).map_err(|error| SetupError::io(path, error))?;
            if entry.is_file() {
                Ok(())
            } else {
                Err(SetupError::InvalidFileType(path.into()))
            }
        }
        Err(error) => Err(SetupError::io(path, error)),
    }
}

pub(in crate::io) fn create_dirs(path: &Path) -> Result<()> {
    let missing = super::missing_parents(&path.join(".skill-issue-entry"))?;
    for directory in missing.iter().rev() {
        ensure_dir(directory)?;
    }
    Ok(())
}

fn ensure_dir(directory: &Path) -> Result<()> {
    match fs::create_dir(directory) {
        Ok(()) => sync_directory(parent(directory)?),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            Identity::directory(directory)?;
            Ok(())
        }
        Err(error) => Err(SetupError::io(directory, error)),
    }
}

fn with_staged(
    directory: &Path,
    bytes: &[u8],
    permissions: Option<Permissions>,
    commit: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let (path, mut file) = temp_file(directory)?;
    let result = write(&path, &mut file, bytes, permissions).and_then(|()| {
        drop(file);
        commit(&path)
    });
    finish_temp(&path, result)
}

fn finish_temp(path: &Path, result: Result<()>) -> Result<()> {
    let cleanup = match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(SetupError::io(path, error)),
    };
    match (result, cleanup) {
        (Err(operation), Err(rollback)) => Err(SetupError::Rollback {
            operation: Box::new(operation),
            rollback: Box::new(rollback),
        }),
        (result, cleanup) => result.and(cleanup),
    }
}

fn temp_file(directory: &Path) -> Result<(PathBuf, File)> {
    temp_file_with(directory, &NEXT_TEMP)
}

fn temp_file_with(directory: &Path, next: &AtomicU64) -> Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let sequence = next.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(
            ".skill-issue-{}-{sequence}.tmp",
            std::process::id()
        ));
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(SetupError::io(&path, error)),
        }
    }
    Err(SetupError::io(
        directory,
        std::io::Error::new(ErrorKind::AlreadyExists, "exhausted temporary file names"),
    ))
}

fn write(
    path: &Path,
    file: &mut File,
    bytes: &[u8],
    permissions: Option<Permissions>,
) -> Result<()> {
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)
            .map_err(|error| SetupError::io(path, error))?;
    }
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| SetupError::io(path, error))
}

pub(in crate::io) fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(not(windows))]
    let directory = File::open(path);
    #[cfg(windows)]
    let directory = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    };
    directory
        .and_then(|directory| directory.sync_all())
        .map_err(|error| SetupError::io(path, error))
}

#[cfg(test)]
mod tests;
