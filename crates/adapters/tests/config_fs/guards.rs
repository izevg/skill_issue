use std::{fs, path::Path};

use skill_issue_adapters::library_fs::ContainedLibraryFs;
use skill_issue_application::{
    ApplicationError,
    ports::{BackupCreateRequest, ConfigPort, LibraryFsPort, SkillFileTarget},
};

use super::{TestResult, central, library};

#[path = "backup_images.rs"]
mod backup_images;
#[path = "hygiene/mod.rs"]
mod hygiene;

#[test]
fn project_override_keys_keep_distinct_canonical_directories() -> TestResult {
    // Arrange
    let root = tempfile::tempdir()?;
    let first = root.path().join("first");
    let second = root.path().join("second");
    fs::create_dir(&first)?;
    fs::create_dir(&second)?;
    let one = serde_json::to_string(&dunce::canonicalize(&first)?)?;
    let two = serde_json::to_string(&dunce::canonicalize(&second)?)?;
    let config = central(
        root.path(),
        &format!(
            "[projects.{one}.scorer.invocation]\nmax_posts_per_turn = 2\n[projects.{two}.scorer.invocation]\nmax_posts_per_turn = 3\n"
        ),
    )?;
    // Act
    let first = config.load_project_override(first.to_str().ok_or("Expected UTF-8 path")?)?;
    let second = config.load_project_override(second.to_str().ok_or("Expected UTF-8 path")?)?;
    // Assert
    assert_ne!(first, second);
    Ok(())
}

#[test]
fn endpoint_privacy_uses_its_explicit_opt_ins_and_denials() -> TestResult {
    // Arrange
    let root = tempfile::tempdir()?;
    let config = central(
        root.path(),
        r#"[scorer.privacy."judge"]
policy_revision = 17
allow_current_request = false
allow_catalog_metadata = false
allow_project_instructions = true
allow_dialogue_history = true
allow_changed_paths = true
allow_read_signals = true
allow_doctor_probe = false
allow_auth = false
extra_secrets = ["fixture-secret"]
"#,
    )?;
    // Act
    let policy = config.load_endpoint_privacy("judge")?;
    // Assert
    assert_eq!(
        policy,
        skill_issue_application::ports::EndpointPrivacyPolicy {
            policy_revision: 17,
            allow_current_request: false,
            allow_catalog_metadata: false,
            allow_project_instructions: true,
            allow_dialogue_history: true,
            allow_changed_paths: true,
            allow_read_signals: true,
            allow_doctor_probe: false,
            allow_auth: false,
            extra_secrets: vec!["fixture-secret".into()],
        }
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn a_broken_and_an_escaping_sibling_leave_the_healthy_skill_indexable() -> TestResult {
    // Arrange
    let lib = library()?;
    let root = Path::new(&lib.root.root_path);
    std::os::unix::fs::symlink("missing", root.join("broken"))?;
    std::os::unix::fs::symlink(lib.home.path(), root.join("escape"))?;
    // Act
    let entries = lib.adapter.scan_root(&lib.root)?;
    // Assert
    assert_eq!(
        entries
            .iter()
            .map(|file| file.rel_path.as_str())
            .collect::<Vec<_>>(),
        ["skills/format/SKILL.md"]
    );
    Ok(())
}

#[test]
fn guarded_skill_target_refuses_a_directory_in_place_of_skill_md() -> TestResult {
    // Arrange
    let lib = library()?;
    let unexpected = Path::new(&lib.root.root_path).join("skills/format/SKILL.md");
    fs::remove_file(&unexpected)?;
    fs::create_dir(&unexpected)?;
    // Act
    let result = lib
        .adapter
        .probe_target("global", "format", "skills/format/SKILL.md");
    // Assert
    assert!(matches!(
        result,
        Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            ..
        })
    ));
    Ok(())
}

#[test]
fn durable_backup_requires_an_absolute_directory() -> TestResult {
    // Arrange
    let lib = library()?;
    let fs = ContainedLibraryFs::new([lib.root.clone()], "relative-backups")?;
    let path = "skills/format/SKILL.md";
    let read = fs.read_contained_file(&lib.root, path)?;
    let req = BackupCreateRequest {
        target: SkillFileTarget {
            scope_root_id: lib.root.scope_root_id,
            skill_id: "format".into(),
            target_rel_path: path.into(),
        },
        original_content: read.content,
        pre_image_sha256: read.sha256.clone(),
        post_image_sha256: read.sha256,
        backup_dir_label: "repair".into(),
    };
    // Act
    let result = fs.create_durable_backup(&req);
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[test]
fn repair_backup_refuses_unconfigured_cache_directory_and_leaves_original_untouched() -> TestResult
{
    // Arrange
    let lib = library()?;
    let unconfigured =
        ContainedLibraryFs::new([lib.root.clone()], lib.home.path().join("data/backups"))?;
    let path = "skills/format/SKILL.md";
    let read = unconfigured.read_contained_file(&lib.root, path)?;
    let req = BackupCreateRequest {
        target: SkillFileTarget {
            scope_root_id: lib.root.scope_root_id.clone(),
            skill_id: "format".into(),
            target_rel_path: path.into(),
        },
        original_content: read.content.clone(),
        pre_image_sha256: read.sha256.clone(),
        post_image_sha256: read.sha256,
        backup_dir_label: "repair".into(),
    };
    // Act
    let result = unconfigured.create_durable_backup(&req);
    let untouched = fs::read_to_string(Path::new(&lib.root.root_path).join(path))?;
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    assert_eq!(untouched, read.content);
    Ok(())
}

#[test]
#[cfg(unix)]
fn repair_backup_refuses_aliased_child_symlink_into_cache_directory() -> TestResult {
    // Arrange
    let lib = library()?;
    let cache_dir = lib.home.path().join("cache");
    let backup_root = lib.home.path().join("data/backups");
    fs::create_dir_all(&cache_dir)?;
    fs::create_dir_all(&backup_root)?;
    std::os::unix::fs::symlink(&cache_dir, backup_root.join("repair"))?;
    let path = "skills/format/SKILL.md";
    let read = lib.adapter.read_contained_file(&lib.root, path)?;
    let req = BackupCreateRequest {
        target: SkillFileTarget {
            scope_root_id: lib.root.scope_root_id.clone(),
            skill_id: "format".into(),
            target_rel_path: path.into(),
        },
        original_content: read.content.clone(),
        pre_image_sha256: read.sha256.clone(),
        post_image_sha256: read.sha256,
        backup_dir_label: "repair".into(),
    };
    // Act
    let result = lib.adapter.create_durable_backup(&req);
    let untouched = fs::read_to_string(Path::new(&lib.root.root_path).join(path))?;
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    assert_eq!(untouched, read.content);
    Ok(())
}

#[cfg(unix)]
mod images {
    use skill_issue_domain::safety::{FileImage, PatchOutcome};

    use super::{LibraryFsPort, TestResult, library};
    use crate::{prepare_repair, repair_request};

    #[test]
    fn a_wrong_postimage_is_refused_even_when_content_fits() -> TestResult {
        // Arrange
        let lib = library()?;
        let mut req = repair_request(&lib)?;
        req.expected_post.image = FileImage::Absent;
        // Act
        let result = lib.adapter.apply_guarded_replacement(&req)?;
        // Assert
        assert_eq!(result, PatchOutcome::PostImageMismatch);
        Ok(())
    }

    #[test]
    fn replacement_at_the_size_limit_is_allowed() -> TestResult {
        // Arrange
        let lib = library()?;
        let req = prepare_repair(&lib, |_| "x".repeat(4 * 1024 * 1024))?;
        // Act
        let result = lib.adapter.apply_guarded_replacement(&req)?;
        // Assert
        assert_eq!(result, PatchOutcome::Applied);
        Ok(())
    }

    #[test]
    fn replacement_over_the_size_limit_is_refused_with_a_matching_digest() -> TestResult {
        // Arrange
        let lib = library()?;
        let req = prepare_repair(&lib, |_| "x".repeat(4 * 1024 * 1024 + 1))?;
        // Act
        let result = lib.adapter.apply_guarded_replacement(&req)?;
        // Assert
        assert_eq!(result, PatchOutcome::PostImageMismatch);
        Ok(())
    }
}

#[cfg(unix)]
#[test]
fn repair_refuses_a_replaced_backup_directory_even_with_copied_images() -> TestResult {
    // Arrange
    let lib = library()?;
    let req = crate::repair_request(&lib)?;
    let path = Path::new(&lib.root.root_path).join(&req.target.target_rel_path);
    let original = fs::read(&path)?;
    let folder = lib.home.path().join("data/backups/repair/global/format");
    let old = folder.with_file_name("previous");
    fs::rename(&folder, &old)?;
    fs::create_dir(&folder)?;
    let payload = format!("{}.bak", req.backup_id);
    let manifest = format!("{}.meta.json", req.backup_id);
    fs::copy(old.join(&payload), folder.join(&payload))?;
    fs::copy(old.join(&manifest), folder.join(&manifest))?;
    // Act
    let result = lib.adapter.apply_guarded_replacement(&req);
    let after = fs::read(path)?;
    // Assert
    assert!(matches!(result, Err(ApplicationError::PreImageMismatch(_))));
    assert_eq!(after, original);
    Ok(())
}

#[cfg(unix)]
#[test]
fn cache_identity_lookup_failure_refuses_repair_before_replacement() -> TestResult {
    // Arrange
    let lib = library()?;
    let req = crate::repair_request(&lib)?;
    let path = Path::new(&lib.root.root_path).join(&req.target.target_rel_path);
    let original = fs::read(&path)?;
    fs::write(lib.home.path().join("cache"), "not a directory")?;
    // Act
    let result = lib.adapter.apply_guarded_replacement(&req);
    let after = fs::read(path)?;
    // Assert
    assert!(matches!(
        result,
        Err(ApplicationError::ContainmentDenied { .. })
    ));
    assert_eq!(after, original);
    Ok(())
}

#[test]
fn regular_skills_file_does_not_expand_global_scope() -> TestResult {
    // Arrange
    let lib = library()?;
    let root = Path::new(&lib.root.root_path);
    fs::rename(root.join("skills"), root.join("unrelated"))?;
    fs::write(root.join("skills"), "not a directory")?;

    // Act
    let result = lib.adapter.scan_root(&lib.root);

    // Assert
    assert!(matches!(
        result,
        Err(ApplicationError::ContainmentDenied { .. })
    ));
    Ok(())
}

#[test]
#[cfg(unix)]
fn broken_skills_directory_does_not_expand_global_scope() -> TestResult {
    // Arrange
    let lib = library()?;
    let root = Path::new(&lib.root.root_path);
    fs::rename(root.join("skills"), root.join("unrelated"))?;
    std::os::unix::fs::symlink("missing", root.join("skills"))?;

    // Act
    let result = lib.adapter.scan_root(&lib.root);

    // Assert
    assert!(matches!(
        result,
        Err(ApplicationError::ContainmentDenied { .. })
    ));
    Ok(())
}
