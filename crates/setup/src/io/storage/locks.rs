use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use super::{Identity, hash, metadata};
use crate::{Result, SetupError};

pub(in crate::io) fn lock_all(paths: impl Iterator<Item = PathBuf>) -> Result<Vec<File>> {
    let mut paths: Vec<PathBuf> = paths.collect();
    paths.sort_unstable();
    paths.dedup();
    let directory = lock_directory()?;
    paths.iter().map(|path| lock(&directory, path)).collect()
}

fn lock_directory() -> Result<PathBuf> {
    let root = std::env::temp_dir();
    let root = dunce::canonicalize(&root).map_err(|error| SetupError::io(&root, error))?;
    private_directory(&root)
}

#[cfg(unix)]
fn private_directory(root: &Path) -> Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let probe = tempfile::tempfile_in(root).map_err(|error| SetupError::io(root, error))?;
    let uid = probe
        .metadata()
        .map_err(|error| SetupError::io(root, error))?
        .uid();
    let directory = root.join(format!("skill-issue-setup-locks-{uid}"));
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    create_lock_directory(&builder, &directory)?;
    let entry =
        fs::symlink_metadata(&directory).map_err(|error| SetupError::io(&directory, error))?;
    if !entry.is_dir() || entry.uid() != uid || entry.mode() & 0o7777 != 0o700 {
        return Err(SetupError::InvalidFileType(directory));
    }
    Ok(directory)
}

#[cfg(not(unix))]
fn private_directory(root: &Path) -> Result<PathBuf> {
    let directory = root.join("skill-issue-setup-locks");
    create_lock_directory(&fs::DirBuilder::new(), &directory)?;
    Identity::directory(&directory)?;
    Ok(directory)
}

fn create_lock_directory(builder: &fs::DirBuilder, path: &Path) -> Result<()> {
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(SetupError::io(path, error)),
    }
}

fn lock(directory: &Path, target: &Path) -> Result<File> {
    let key = hash(target.as_os_str().as_encoded_bytes());
    let path = directory.join(key);
    if metadata(&path)?.is_some_and(|entry| !entry.is_file()) {
        return Err(SetupError::InvalidFileType(path));
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| SetupError::io(&path, error))?;
    file.lock().map_err(|error| SetupError::io(&path, error))?;
    verify_lock(&path, &file)?;
    Ok(file)
}

fn verify_lock(path: &Path, file: &File) -> Result<()> {
    let handle = file
        .metadata()
        .map_err(|error| SetupError::io(path, error))?;
    let entry = fs::symlink_metadata(path).map_err(|error| SetupError::io(path, error))?;
    if !entry.is_file()
        || Identity::from_metadata(path, &entry)? != Identity::from_metadata(path, &handle)?
    {
        return Err(SetupError::InvalidFileType(path.into()));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests;
