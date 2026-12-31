use std::error::Error;

use super::*;

mod codec;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn store(dir: &Path) -> Result<CentralAliasOverlayStore, ApplicationError> {
    CentralAliasOverlayStore::new(
        dir.join("aliases.toml"),
        dir.join("backups"),
        dir.join("cache"),
    )
}

#[test]
fn a_directory_at_the_overlay_path_is_an_io_error() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = store(dir.path())?;
    fs::create_dir(store.overlay_path())?;
    // Act
    let result = store.read_overlay();
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    Ok(())
}

#[test]
fn overlay_construction_rejects_relative_and_repository_locations() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join(".git"))?;
    let cache = dir.path().join("cache");
    let backups = dir.path().join("backups");
    let paths = [
        PathBuf::from("relative.toml"),
        dir.path().join("aliases.toml"),
    ];
    // Act
    let results = paths.map(|path| CentralAliasOverlayStore::new(path, &backups, &cache));
    // Assert
    assert!(
        results
            .into_iter()
            .all(|result| matches!(result, Err(ApplicationError::InvalidArgs(_))))
    );
    Ok(())
}

#[test]
fn overlay_construction_rejects_an_absolute_dotfile() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".aliases.toml");

    // Act
    let result =
        CentralAliasOverlayStore::new(path, dir.path().join("backups"), dir.path().join("cache"));

    // Assert
    assert!(matches!(
        result,
        Err(ApplicationError::InvalidArgs(detail))
            if detail == "Central alias overlay must be an absolute non-dotfile path"
    ));
    Ok(())
}

#[cfg(unix)]
#[test]
fn overlay_path_does_not_follow_a_symbolic_link() -> TestResult {
    // Arrange
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir()?;
    let store = store(dir.path())?;
    let target = dir.path().join("real.toml");
    fs::write(&target, "schema_version = 1\n")?;
    symlink(target, store.overlay_path())?;
    // Act
    let result = store.read_overlay();
    // Assert
    assert!(
        matches!(result, Err(ApplicationError::InvalidArgs(detail)) if detail.contains("symlink"))
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn repository_check_propagates_non_missing_marker_errors() -> TestResult {
    // Arrange
    let file = tempfile::NamedTempFile::new()?;
    let path = file.path().join("aliases.toml");
    // Act
    let result = ensure_outside_repositories(&path);
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    Ok(())
}

#[cfg(unix)]
#[test]
fn overlay_link_check_propagates_non_missing_metadata_errors() -> TestResult {
    // Arrange
    let file = tempfile::NamedTempFile::new()?;
    let path = file.path().join("aliases.toml");
    // Act
    let result = reject_symlink(&path);
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    Ok(())
}

#[test]
fn failed_overlay_rename_reports_error_and_removes_staged_file() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let staged = dir.path().join(".aliases.tmp");
    let destination = dir.path().join("aliases.toml");
    fs::create_dir(&destination)?;
    // Act
    let result = write_temp_and_rename(&staged, &destination, b"schema_version = 1");
    let staged_present = staged.try_exists()?;
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    assert!(!staged_present);
    Ok(())
}

#[test]
fn rollback_removal_distinguishes_missing_file_from_failed_removal() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let missing = store(dir.path())?;
    let occupied_dir = tempfile::tempdir()?;
    let occupied = store(occupied_dir.path())?;
    fs::create_dir(occupied.overlay_path())?;
    // Act
    let absent = missing.restore_overlay_state(false, b"");
    let failure = occupied.restore_overlay_state(false, b"");
    // Assert
    assert!(absent.is_ok());
    assert!(matches!(failure, Err(ApplicationError::IoError(_))));
    Ok(())
}

#[test]
fn rollback_checks_presence_independently_of_the_empty_content_digest() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let store = store(dir.path())?;
    let mut manifest = backup::OverlayBackupManifest {
        backup_id: "empty".into(),
        overlay_path: dir.path().join("aliases.toml"),
        existed: false,
        post_exists: true,
        pre_image_sha256: sha256_hex(b""),
        post_image_sha256: sha256_hex(b""),
        created_at_ms: 1,
    };
    // Act
    let stale = store.restore_verified(&manifest, b"");
    manifest.post_exists = false;
    manifest.pre_image_sha256 = sha256_hex(b"incorrect restoration");
    let invalid = store.restore_verified(&manifest, b"");
    // Assert
    assert!(matches!(stale, Err(ApplicationError::PreImageMismatch(_))));
    assert!(matches!(
        invalid,
        Err(ApplicationError::PostImageMismatch(_))
    ));
    Ok(())
}
