use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::{create_lock_directory, private_directory};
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
