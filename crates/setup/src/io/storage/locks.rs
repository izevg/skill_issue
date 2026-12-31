use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use super::{Identity, hash, metadata};
use crate::{Result, SetupError};

pub(in crate::io) fn lock_all(paths: impl Iterator<Item = PathBuf>) -> Result<Vec<File>> {
    let directory = lock_directory()?;
    lock_paths(&directory, paths, hash)
        .iter()
        .map(|path| lock(path))
        .collect()
}

fn lock_paths(
    directory: &Path,
    targets: impl Iterator<Item = PathBuf>,
    key: impl Fn(&[u8]) -> String,
) -> Vec<PathBuf> {
    // Keep the target order used by older setup processes sharing these locks.
    let mut targets: Vec<_> = targets.collect();
    targets.sort_unstable();
    let mut seen = HashSet::new();
    targets
        .into_iter()
        .map(|target| directory.join(key(target.as_os_str().as_encoded_bytes())))
        .filter(|path| seen.insert(path.clone()))
        .collect()
}

fn lock_directory() -> Result<PathBuf> {
    let root = lock_root(std::env::var_os("XDG_RUNTIME_DIR"));
    let root = dunce::canonicalize(&root).map_err(|error| SetupError::io(&root, error))?;
    private_directory(&root)
}

fn lock_root(runtime_dir: Option<std::ffi::OsString>) -> PathBuf {
    runtime_dir
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
}

fn private_directory(root: &Path) -> Result<PathBuf> {
    #[cfg(unix)]
    let (name, builder, uid) = unix_lock_options(root)?;
    #[cfg(not(unix))]
    let (name, builder) = ("skill-issue-setup-locks", fs::DirBuilder::new());
    let directory = root.join(name);
    create_lock_directory(&builder, &directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        let entry =
            fs::symlink_metadata(&directory).map_err(|error| SetupError::io(&directory, error))?;
        if !entry.is_dir() || entry.uid() != uid || entry.mode() & 0o7777 != 0o700 {
            return Err(SetupError::InvalidFileType(directory));
        }
    }
    #[cfg(not(unix))]
    Identity::directory(&directory)?;
    Ok(directory)
}

#[cfg(unix)]
fn unix_lock_options(root: &Path) -> Result<(String, fs::DirBuilder, u32)> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let probe = tempfile::tempfile_in(root).map_err(|error| SetupError::io(root, error))?;
    let uid = probe
        .metadata()
        .map_err(|error| SetupError::io(root, error))?
        .uid();
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    Ok((format!("skill-issue-setup-locks-{uid}"), builder, uid))
}

fn create_lock_directory(builder: &fs::DirBuilder, path: &Path) -> Result<()> {
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(SetupError::io(path, error)),
    }
}

fn lock(path: &Path) -> Result<File> {
    if metadata(path)?.is_some_and(|entry| !entry.is_file()) {
        return Err(SetupError::InvalidFileType(path.into()));
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|error| SetupError::io(path, error))?;
    file.lock().map_err(|error| SetupError::io(path, error))?;
    verify_lock(path, &file)?;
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
