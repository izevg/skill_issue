use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::{
    create_lock_directory, lock_all, lock_directory, lock_paths, lock_root, private_directory,
    verify_lock,
};
use crate::{Result, SetupError};

#[test]
fn setup_refuses_a_lock_directory_with_shared_permissions() -> Result<()> {
    // Arrange
    let (temporary, directory) = test_lock_root()?;
    fs::create_dir(&directory).map_err(|error| SetupError::io(&directory, error))?;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755))
        .map_err(|error| SetupError::io(&directory, error))?;

    // Act
    let result = private_directory(temporary.path());

    // Assert
    assert!(matches!(result, Err(SetupError::InvalidFileType(path)) if path == directory));
    Ok(())
}

#[test]
fn setup_creates_a_private_lock_directory_in_an_empty_root() -> Result<()> {
    // Arrange
    let (temporary, expected) = test_lock_root()?;

    // Act
    let directory = private_directory(temporary.path())?;
    let entry =
        fs::symlink_metadata(&directory).map_err(|error| SetupError::io(&directory, error))?;

    // Assert
    assert_eq!(directory, expected);
    assert!(entry.is_dir());
    assert_eq!(entry.mode() & 0o7777, 0o700);
    Ok(())
}

#[test]
fn setup_refuses_an_owner_only_regular_file_at_the_lock_directory_path() -> Result<()> {
    // Arrange
    let (temporary, directory) = test_lock_root()?;
    fs::write(&directory, b"keep").map_err(|error| SetupError::io(&directory, error))?;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
        .map_err(|error| SetupError::io(&directory, error))?;

    // Act
    let result = private_directory(temporary.path());
    let bytes = fs::read(&directory).map_err(|error| SetupError::io(&directory, error))?;

    // Assert
    assert!(matches!(result, Err(SetupError::InvalidFileType(path)) if path == directory));
    assert_eq!(bytes, b"keep");
    Ok(())
}

#[test]
fn creating_the_lock_directory_reports_a_missing_parent() -> Result<()> {
    // Arrange
    let (_temporary, absent_parent) = test_lock_root()?;
    let path = absent_parent.join("child");
    let builder = fs::DirBuilder::new();

    // Act
    let result = create_lock_directory(&builder, &path);

    // Assert
    assert!(
        matches!(result, Err(SetupError::Io { path: failed, source })
        if failed == path && source.kind() == std::io::ErrorKind::NotFound)
    );
    Ok(())
}

fn test_lock_root() -> Result<(TempDir, PathBuf)> {
    let temporary = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let root = temporary.path();
    let uid = fs::metadata(root)
        .map_err(|error| SetupError::io(root, error))?
        .uid();
    let directory = root.join(format!("skill-issue-setup-locks-{uid}"));
    Ok((temporary, directory))
}

#[test]
fn lock_all_acquires_deduplicated_exclusive_handles() -> Result<()> {
    // Arrange
    let temporary = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let first = temporary.path().join("first.json");
    let second = temporary.path().join("second.json");

    // Act
    let locks = lock_all([first.clone(), first, second].into_iter())?;

    // Assert
    assert_eq!(locks.len(), 2);
    Ok(())
}

#[test]
fn colliding_target_keys_share_one_lock_path() {
    // Arrange
    let directory = Path::new("locks");
    let targets = ["first.json", "second.json"].map(PathBuf::from);

    // Act
    let paths = lock_paths(directory, targets.into_iter(), |_| "shared-key".into());

    // Assert
    assert_eq!(paths, [directory.join("shared-key")]);
}

#[test]
fn lock_paths_preserve_target_order_when_keys_sort_differently() {
    // Arrange
    let directory = Path::new("locks");
    let targets = ["second.json", "first.json"].map(PathBuf::from);
    let keys = std::collections::HashMap::from([
        (b"first.json".as_slice(), "last-key"),
        (b"second.json".as_slice(), "first-key"),
    ]);

    // Act
    let paths = lock_paths(directory, targets.into_iter(), |target| keys[target].into());

    // Assert
    assert_eq!(
        paths,
        [directory.join("last-key"), directory.join("first-key")]
    );
}

#[test]
fn lock_directory_returns_an_existing_absolute_directory() -> Result<()> {
    // Arrange
    // Process runtime or temp directory is already available.

    // Act
    let directory = lock_directory()?;

    // Assert
    assert!(directory.is_absolute());
    assert!(directory.is_dir());
    Ok(())
}

#[test]
fn lock_root_uses_absolute_runtime_dir_and_falls_back_otherwise() {
    // Arrange
    let absolute = PathBuf::from("/tmp/skill-issue-runtime-test");

    // Act
    let chosen = lock_root(Some(OsString::from(&absolute)));
    let from_relative = lock_root(Some(OsString::from("relative/runtime")));
    let from_empty = lock_root(Some(OsString::from("")));
    let from_none = lock_root(None);

    // Assert
    assert_eq!(chosen, absolute);
    assert_eq!(from_relative, std::env::temp_dir());
    assert_eq!(from_empty, std::env::temp_dir());
    assert_eq!(from_none, std::env::temp_dir());
}

#[test]
fn verify_lock_rejects_a_replaced_lock_file_inode() -> Result<()> {
    // Arrange
    let temporary = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let path = temporary.path().join("entry.lock");
    let handle = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| SetupError::io(&path, error))?;
    fs::remove_file(&path).map_err(|error| SetupError::io(&path, error))?;
    fs::write(&path, b"new-inode").map_err(|error| SetupError::io(&path, error))?;

    // Act
    let result = verify_lock(&path, &handle);

    // Assert
    assert!(matches!(result, Err(SetupError::InvalidFileType(failed)) if failed == path));
    Ok(())
}
