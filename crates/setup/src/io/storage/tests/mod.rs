use std::fs;
use std::path::Path;

use super::{canonical_target, existing_directory, prune_dirs};
use crate::{Result, SetupError};

#[test]
fn hex_encodes_lowercase_nibbles_and_preserves_leading_zeroes() {
    // Arrange
    let digest = [0x01, 0x23, 0xab, 0xef];

    // Act
    let encoded = super::hex(&digest);

    // Assert
    assert_eq!(encoded, "0123abef");
}

#[cfg(unix)]
#[test]
fn metadata_surfaces_non_not_found_io_errors() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let file = root.path().join("regular");
    fs::write(&file, b"content").map_err(|error| SetupError::io(&file, error))?;
    let impossible_child = file.join("child");

    // Act
    let result = super::metadata(&impossible_child);

    // Assert
    assert!(matches!(result, Err(SetupError::Io { path, .. }) if path == impossible_child));
    Ok(())
}

#[test]
fn canonical_target_rejects_parent_directory_components() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let traversal = root.path().join("sub/../config.json");

    // Act
    let result = canonical_target(&traversal);

    // Assert
    assert!(matches!(result, Err(SetupError::InvalidPath(_))));
    Ok(())
}

#[test]
fn existing_directory_rejects_a_regular_file_ancestor() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let file = root.path().join("regular");
    fs::write(&file, b"content").map_err(|error| SetupError::io(&file, error))?;

    // Act
    let result = existing_directory(&file);

    // Assert
    assert!(matches!(result, Err(SetupError::InvalidFileType(path)) if path == file));
    Ok(())
}

#[test]
fn prune_dirs_surfaces_non_empty_or_not_found_errors_such_as_regular_files() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let file = root.path().join("not-a-dir");
    fs::write(&file, b"content").map_err(|error| SetupError::io(&file, error))?;

    // Act
    let result = prune_dirs(vec![file.clone()]);

    // Assert
    assert!(matches!(result, Err(SetupError::Io { path, .. }) if path == file));
    Ok(())
}
