use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use super::private_directory;
use crate::{Result, SetupError};

#[test]
fn setup_refuses_a_lock_directory_with_shared_permissions() -> Result<()> {
    // Arrange
    let temporary = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let root = temporary.path();
    let uid = fs::metadata(root)
        .map_err(|error| SetupError::io(root, error))?
        .uid();
    let directory = root.join(format!("skill-issue-setup-locks-{uid}"));
    fs::create_dir(&directory).map_err(|error| SetupError::io(&directory, error))?;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755))
        .map_err(|error| SetupError::io(&directory, error))?;

    // Act
    let result = private_directory(root);

    // Assert
    assert!(matches!(result, Err(SetupError::InvalidFileType(path)) if path == directory));
    Ok(())
}
