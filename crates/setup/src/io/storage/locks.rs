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
    let directory = root.join("skill-issue-setup-locks");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&directory)
        .map_err(|error| SetupError::io(&directory, error))?;
    Identity::directory(&directory)?;
    Ok(directory)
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
