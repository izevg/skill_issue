use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::AtomicU64;

use super::{
    Snapshot, ensure_dir, finish_temp, link_backup, publish, replace, sync_directory,
    temp_file_with, verify_written,
};
use crate::{Result, SetupError};

#[test]
fn replace_rejects_target_modified_after_snapshot() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let path = root.path().join("config.json");
    fs::write(&path, b"original").map_err(|error| SetupError::io(&path, error))?;
    let before = Snapshot::read(&path)?;
    fs::write(&path, b"raced").map_err(|error| SetupError::io(&path, error))?;

    // Act
    let result = replace(&path, &before, Some(b"planned"));
    let live = fs::read(&path).map_err(|error| SetupError::io(&path, error))?;

    // Assert
    assert!(matches!(result, Err(SetupError::PreImage { .. })));
    assert_eq!(live, b"raced");
    Ok(())
}

#[test]
fn verify_written_reports_post_image_mismatch() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let path = root.path().join("config.json");
    fs::write(&path, b"actual").map_err(|error| SetupError::io(&path, error))?;

    // Act
    let result = verify_written(root.path(), &path, Some(b"expected"));

    // Assert
    assert!(matches!(result, Err(SetupError::PostImage(failed)) if failed == path));
    Ok(())
}

#[test]
fn publish_reports_pre_image_conflict_when_absent_target_already_exists() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let temp = root.path().join("staged.tmp");
    let target = root.path().join("target.json");
    fs::write(&temp, b"new").map_err(|error| SetupError::io(&temp, error))?;
    fs::write(&target, b"raced").map_err(|error| SetupError::io(&target, error))?;

    // Act
    let result = publish(&temp, &target, &Snapshot::default());

    // Assert
    assert!(matches!(
        result,
        Err(SetupError::PreImage { path, expected, .. }) if path == target && expected == "absent"
    ));
    Ok(())
}

#[test]
fn publish_reports_io_error_when_staged_file_is_missing() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let missing_temp = root.path().join("missing.tmp");
    let target = root.path().join("target.json");

    // Act
    let result = publish(&missing_temp, &target, &Snapshot::default());

    // Assert
    assert!(matches!(
        result,
        Err(SetupError::Io { path, source }) if path == target && source.kind() == ErrorKind::NotFound
    ));
    Ok(())
}

#[test]
fn link_backup_keeps_existing_regular_file_and_rejects_non_file() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let temp = root.path().join("staged.tmp");
    let existing_file = root.path().join("backup.bak");
    let existing_dir = root.path().join("backup-dir");
    fs::write(&temp, b"new").map_err(|error| SetupError::io(&temp, error))?;
    fs::write(&existing_file, b"original")
        .map_err(|error| SetupError::io(&existing_file, error))?;
    fs::create_dir(&existing_dir).map_err(|error| SetupError::io(&existing_dir, error))?;

    // Act
    link_backup(&temp, &existing_file, root.path())?;
    let dir_result = link_backup(&temp, &existing_dir, root.path());
    let preserved =
        fs::read(&existing_file).map_err(|error| SetupError::io(&existing_file, error))?;

    // Assert
    assert_eq!(preserved, b"original");
    assert!(matches!(dir_result, Err(SetupError::InvalidFileType(path)) if path == existing_dir));
    Ok(())
}

#[test]
fn link_backup_reports_io_error_when_staged_file_is_missing() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let missing_temp = root.path().join("missing.tmp");
    let existing_file = root.path().join("backup.bak");
    fs::write(&existing_file, b"original")
        .map_err(|error| SetupError::io(&existing_file, error))?;

    // Act
    let result = link_backup(&missing_temp, &existing_file, root.path());

    // Assert
    assert!(matches!(
        result,
        Err(SetupError::Io { path, source })
            if path == existing_file && source.kind() == ErrorKind::NotFound
    ));
    Ok(())
}

#[test]
fn ensure_dir_accepts_existing_directory_and_rejects_file_or_missing_parent() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let existing_dir = root.path().join("dir");
    let existing_file = root.path().join("file");
    let missing_parent_child = root.path().join("absent/child");
    fs::create_dir(&existing_dir).map_err(|error| SetupError::io(&existing_dir, error))?;
    fs::write(&existing_file, b"x").map_err(|error| SetupError::io(&existing_file, error))?;

    // Act
    ensure_dir(&existing_dir)?;
    let file_result = ensure_dir(&existing_file);
    let missing_result = ensure_dir(&missing_parent_child);

    // Assert
    assert!(matches!(file_result, Err(SetupError::InvalidFileType(path)) if path == existing_file));
    assert!(matches!(
        missing_result,
        Err(SetupError::Io { path, source })
            if path == missing_parent_child && source.kind() == ErrorKind::NotFound
    ));
    Ok(())
}

#[cfg(unix)]
#[test]
fn ensure_dir_preserves_permission_denied_error_kind() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let locked = root.path().join("locked");
    let child = locked.join("child");
    fs::create_dir(&locked).map_err(|error| SetupError::io(&locked, error))?;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500))
        .map_err(|error| SetupError::io(&locked, error))?;

    // Act
    let result = ensure_dir(&child);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700))
        .map_err(|error| SetupError::io(&locked, error))?;

    // Assert
    assert!(matches!(
        result,
        Err(SetupError::Io { path, source })
            if path == child && source.kind() == ErrorKind::PermissionDenied
    ));
    Ok(())
}

#[test]
fn finish_temp_surfaces_non_not_found_removal_errors() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let directory = root.path().join("not-a-file");
    fs::create_dir(&directory).map_err(|error| SetupError::io(&directory, error))?;

    // Act
    let result = finish_temp(&directory, Ok(()));

    // Assert
    assert!(matches!(result, Err(SetupError::Io { path, .. }) if path == directory));
    Ok(())
}

#[test]
fn temp_file_retries_past_existing_collision_and_fails_fast_on_missing_dir() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let collision = root
        .path()
        .join(format!(".skill-issue-{}-0.tmp", std::process::id()));
    fs::write(&collision, b"busy").map_err(|error| SetupError::io(&collision, error))?;
    let counter = AtomicU64::new(0);
    let missing_dir = root.path().join("absent");

    // Act
    let (created_path, _file) = temp_file_with(root.path(), &counter)?;
    let missing_result = temp_file_with(&missing_dir, &AtomicU64::new(0));

    // Assert
    assert_ne!(created_path, collision);
    assert!(created_path.is_file());
    assert!(matches!(
        missing_result,
        Err(SetupError::Io { source, .. }) if source.kind() == ErrorKind::NotFound
    ));
    Ok(())
}

#[test]
fn sync_directory_reports_io_error_for_missing_path() -> Result<()> {
    // Arrange
    let root = tempfile::tempdir().map_err(|error| SetupError::io(Path::new("."), error))?;
    let missing = root.path().join("missing-dir");

    // Act
    let result = sync_directory(&missing);

    // Assert
    assert!(matches!(
        result,
        Err(SetupError::Io { path, source }) if path == missing && source.kind() == ErrorKind::NotFound
    ));
    Ok(())
}
