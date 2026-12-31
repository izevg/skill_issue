use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn manifest(path: &Path, id: &str, created_at_ms: u64) -> OverlayBackupManifest {
    OverlayBackupManifest {
        backup_id: id.into(),
        overlay_path: path.into(),
        existed: true,
        post_exists: true,
        pre_image_sha256: sha256_hex(b"before"),
        post_image_sha256: sha256_hex(b"after"),
        created_at_ms,
    }
}

fn write_manifest(folder: &Path, record: &OverlayBackupManifest) -> TestResult {
    fs::write(
        folder.join(format!("{}.meta.json", record.backup_id)),
        serde_json::to_vec(record)?,
    )?;
    fs::write(folder.join(format!("{}.bak", record.backup_id)), b"before")?;
    Ok(())
}

#[test]
fn legacy_overlay_backups_expect_a_present_post_image() -> TestResult {
    // Arrange
    let record = manifest(Path::new("aliases.toml"), "legacy", 1);
    let mut raw = serde_json::to_value(record)?;
    raw.as_object_mut()
        .ok_or("manifest must be an object")?
        .remove("post_exists");
    // Act
    let legacy: OverlayBackupManifest = serde_json::from_value(raw)?;
    // Assert
    assert!(legacy.post_exists);
    Ok(())
}

#[test]
fn verification_rejects_a_backup_for_a_different_overlay() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let record = manifest(&dir.path().join("other.toml"), "backup", 1);
    write_manifest(dir.path(), &record)?;
    let digests = ImageDigests {
        pre_image_sha256: record.pre_image_sha256,
        post_image_sha256: record.post_image_sha256,
    };
    // Act
    let result = verify(
        dir.path(),
        &dir.path().with_extension("cache"),
        &dir.path().join("aliases.toml"),
        "backup",
        &digests,
    );
    // Assert
    assert!(matches!(result, Err(ApplicationError::PreImageMismatch(_))));
    Ok(())
}

#[test]
fn verification_rejects_changed_backup_bytes() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("aliases.toml");
    let record = manifest(&target, "backup", 1);
    write_manifest(dir.path(), &record)?;
    fs::write(dir.path().join("backup.bak"), b"changed")?;
    let digests = ImageDigests {
        pre_image_sha256: record.pre_image_sha256,
        post_image_sha256: record.post_image_sha256,
    };
    // Act
    let result = verify(
        dir.path(),
        &dir.path().with_extension("cache"),
        &target,
        "backup",
        &digests,
    );
    // Assert
    assert!(matches!(result, Err(ApplicationError::PreImageMismatch(_))));
    Ok(())
}

#[test]
fn rollback_rejects_empty_dot_and_path_backup_ids() {
    // Arrange
    let ids = ["", ".", "..", "subdir/backup"];
    // Act
    let results = ids.map(validate_backup_id);
    // Assert
    assert!(
        results
            .into_iter()
            .all(|result| matches!(result, Err(ApplicationError::InvalidArgs(_))))
    );
}

#[test]
fn rollback_prefers_timestamp_and_breaks_ties_by_backup_id() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("aliases.toml");
    let latest = manifest(&target, "z-current", 20);
    write_manifest(dir.path(), &manifest(&target, "zz-old", 19))?;
    write_manifest(dir.path(), &manifest(&target, "a-current", 20))?;
    write_manifest(dir.path(), &latest)?;
    // Act
    let selected =
        find_matching_manifest(dir.path(), &target, (true, &latest.post_image_sha256), None)?;
    // Assert
    assert_eq!(
        selected.as_ref().map(|record| record.backup_id.as_str()),
        Some("z-current")
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn backup_sync_propagates_a_missing_directory() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("missing");
    // Act
    let result = sync_directory(&missing);
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    Ok(())
}
