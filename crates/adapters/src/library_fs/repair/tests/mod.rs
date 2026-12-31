use std::{fs, path::PathBuf};

use skill_issue_application::ports::SkillFileTarget;

use super::*;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) struct Fixture {
    _home: tempfile::TempDir,
    pub root: PathBuf,
    pub cache: PathBuf,
    pub directory: PathBuf,
    pub path: PathBuf,
    pub skill: SkillFileTarget,
}

impl Fixture {
    pub(super) fn new() -> TestResult<Self> {
        let home = tempfile::tempdir()?;
        let root = home.path().join("library");
        fs::create_dir(&root)?;
        let path = dunce::canonicalize(&root)?.join("SKILL.md");
        fs::write(&path, "live")?;
        Ok(Self {
            cache: home.path().join("cache"),
            directory: home.path().join("backups"),
            _home: home,
            root,
            path,
            skill: SkillFileTarget {
                scope_root_id: "global".into(),
                skill_id: "format".into(),
                target_rel_path: "SKILL.md".into(),
            },
        })
    }

    pub(super) fn create_backup(&self, original: &str, now: u64) -> TestResult<String> {
        Ok(backups::create(
            &self.directory,
            &self.cache,
            &self.path,
            &BackupCreateRequest {
                target: self.skill.clone(),
                original_content: original.into(),
                pre_image_sha256: sha256_hex(original.as_bytes()),
                post_image_sha256: sha256_hex(b"live"),
                backup_dir_label: "repair".into(),
            },
            now,
        )?)
    }

    pub(super) fn destination(&self) -> TestResult<backups::Destination> {
        let folder = backups::folder(&self.directory, "repair", &self.skill)?;
        Ok(backups::Destination::open(
            &self.directory,
            folder,
            &self.cache,
        )?)
    }

    pub(super) fn request(
        &self,
        expected_pre: GuardedTargetSnapshot,
        backup_id: String,
    ) -> GuardedReplaceRequest {
        GuardedReplaceRequest {
            target: self.skill.clone(),
            expected_post: expected_pre.clone(),
            expected_pre,
            backup_id,
            plan_id: "approved".into(),
            proposed_content: "live".into(),
        }
    }
}

#[test]
fn pre_rename_verification_detects_a_changed_live_file() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    let (original, _) = probe(Node::anchor(&repair.root)?, "SKILL.md")?;
    let request = repair.request(original, repair.create_backup("before", 1)?);
    let destination = repair.destination()?;
    fs::write(&repair.path, "changed")?;
    // Act
    let result = verify_before_rename(
        Node::anchor(&repair.root)?,
        &request,
        &destination,
        &repair.cache,
    )?;
    // Assert
    assert!(!result);
    Ok(())
}

#[test]
fn pruning_refuses_a_regular_file_in_place_of_a_scope_directory() -> TestResult {
    // Arrange
    let repair = Fixture::new()?;
    let revisions = repair.directory.join("repair");
    fs::create_dir_all(&revisions)?;
    fs::write(revisions.join("global"), b"ordinary file")?;
    // Act
    let result = prune_backups(&repair.directory, &repair.cache);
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
