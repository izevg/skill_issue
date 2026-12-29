use std::{
    fs,
    path::{Path, PathBuf},
};

use skill_issue_application::{
    ApplicationError,
    ports::{GuardedReplaceRequest, LibraryFsPort},
};
use skill_issue_domain::safety::PatchOutcome;

use crate::{Library, TestResult, library, repair_request};

struct Repair {
    lib: Library,
    request: GuardedReplaceRequest,
    target: PathBuf,
    original: Vec<u8>,
    backup: PathBuf,
}

impl Repair {
    fn approved() -> TestResult<Self> {
        let lib = library()?;
        fs::create_dir(lib.home.path().join("cache"))?;
        let request = repair_request(&lib)?;
        let target = Path::new(&lib.root.root_path).join(&request.target.target_rel_path);
        let original = fs::read(&target)?;
        let backup = lib
            .home
            .path()
            .join("data/backups/repair/global/format")
            .join(format!("{}.bak", request.backup_id));
        Ok(Self {
            lib,
            request,
            target,
            original,
            backup,
        })
    }

    fn change_manifest(&self, field: &str, value: &str) -> TestResult {
        let path = self.backup.with_extension("meta.json");
        let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        *manifest.get_mut(field).ok_or("Missing backup field")? = value.into();
        fs::write(path, serde_json::to_vec(&manifest)?)?;
        Ok(())
    }

    fn apply(&self) -> Result<PatchOutcome, ApplicationError> {
        self.lib.adapter.apply_guarded_replacement(&self.request)
    }
}

#[test]
fn repair_succeeds_with_an_existing_disjoint_cache() -> TestResult {
    // Arrange
    let repair = Repair::approved()?;
    // Act
    let result = repair.apply()?;
    let after = fs::read(&repair.target)?;
    let saved = fs::read(&repair.backup)?;
    // Assert
    assert_eq!(result, PatchOutcome::Applied);
    assert_eq!(after, repair.request.proposed_content.as_bytes());
    assert_eq!(saved, repair.original);
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn repair_rejects_an_ancestor_reached_through_the_data_volume() -> TestResult {
    // Arrange
    // macOS exposes /private through two distinct paths to the same directories.
    let data = tempfile::tempdir_in("/private/tmp")?;
    let alias = Path::new("/System/Volumes/Data").join(data.path().strip_prefix("/")?);
    let mut lib = library()?;
    lib.adapter = super::ContainedLibraryFs::new([lib.root.clone()], data.path().join("backups"))?
        .with_cache_dir(lib.home.path().join("cache"))?;
    let request = repair_request(&lib)?;
    let target = Path::new(&lib.root.root_path).join(&request.target.target_rel_path);
    let original = fs::read(&target)?;
    let adapter = lib.adapter.with_cache_dir(alias)?;
    // Act
    let result = adapter.apply_guarded_replacement(&request);
    let after = fs::read(target)?;
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    assert_eq!(after, original);
    Ok(())
}

#[test]
fn changed_backup_bytes_leave_the_skill_untouched() -> TestResult {
    // Arrange
    let repair = Repair::approved()?;
    fs::write(&repair.backup, b"unapproved bytes")?;
    // Act
    let result = repair.apply();
    let after = fs::read(&repair.target)?;
    // Assert
    assert!(matches!(result, Err(ApplicationError::PreImageMismatch(_))));
    assert_eq!(after, repair.original);
    Ok(())
}

#[test]
fn matching_backup_and_manifest_cannot_replace_the_approved_preimage() -> TestResult {
    // Arrange
    let repair = Repair::approved()?;
    let other = b"unapproved bytes";
    fs::write(&repair.backup, other)?;
    repair.change_manifest("pre_image_sha256", &repair.lib.adapter.sha256_hex(other))?;
    // Act
    let result = repair.apply();
    let after = fs::read(&repair.target)?;
    // Assert
    assert!(matches!(result, Err(ApplicationError::PreImageMismatch(_))));
    assert_eq!(after, repair.original);
    Ok(())
}

macro_rules! mismatched_manifest {
    ($test:ident, $field:literal, $value:expr) => {
        #[test]
        fn $test() -> TestResult {
            // Arrange
            let repair = Repair::approved()?;
            repair.change_manifest($field, $value)?;
            // Act
            let result = repair.apply();
            let after = fs::read(&repair.target)?;
            // Assert
            assert!(matches!(result, Err(ApplicationError::PreImageMismatch(_))));
            assert_eq!(after, repair.original);
            Ok(())
        }
    };
}

mismatched_manifest!(
    rejects_another_postimage,
    "post_image_sha256",
    &"0".repeat(64)
);
mismatched_manifest!(rejects_another_backup, "backup_id", "other");
mismatched_manifest!(rejects_another_root, "scope_root_id", "project");
mismatched_manifest!(rejects_another_skill, "skill_id", "other");
mismatched_manifest!(rejects_another_target, "canonical_path", "/other/SKILL.md");
mismatched_manifest!(
    rejects_another_relative_target,
    "target_rel_path",
    "other/SKILL.md"
);
