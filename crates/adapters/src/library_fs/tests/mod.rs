use std::{error::Error, fs};

use skill_issue_application::ports::RootKind;

use super::*;

mod scan;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn library(dir: &Path, scope: &str) -> TestResult<(ContainedLibraryFs, ScopedSkillRoot)> {
    let context = ScopedSkillRoot {
        scope_root_id: scope.into(),
        scope_kind: RootKind::Extra,
        project_key: None,
        root_path: dir.to_str().ok_or("UTF-8 library path")?.into(),
        priority: 50,
        portable_namespace: None,
    };
    let library = ContainedLibraryFs::new([context.clone()], dir.join("backups"))?;
    Ok((library, context))
}

fn read_error(result: Result<ReadFileResult, ApplicationError>) -> Option<&'static str> {
    match result {
        Err(ApplicationError::ContainmentDenied { code, .. }) => Some(code),
        _ => None,
    }
}

#[test]
fn advertised_paths_exclude_the_root_and_enforce_directory_suffixes() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (adapter, root) = library(dir.path(), "extra")?;
    fs::create_dir(dir.path().join("nested"))?;
    fs::write(dir.path().join("item"), "text")?;
    // Act
    let outcomes = [".", "nested/", "item/"].map(|path| adapter.path_exists_in_root(&root, path));
    // Assert
    let [anchor, nested, regular] = outcomes;
    assert_eq!([anchor?, nested?, regular?], [false, true, false]);
    Ok(())
}

#[test]
fn resource_read_rejects_a_replaced_skill_directory_identity() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (adapter, root) = library(dir.path(), "extra")?;
    let skill = dir.path().join("skill");
    fs::create_dir(&skill)?;
    let original = Node::anchor(&skill)?.id;
    fs::rename(&skill, dir.path().join("old"))?;
    fs::create_dir(&skill)?;
    fs::write(skill.join("reference.md"), "replacement")?;
    let request = SkillResourceReadRequest {
        root,
        skill_dir_rel_path: "skill".into(),
        skill_dir_id: original,
        resource_rel_path: "reference.md".into(),
    };
    // Act
    let result = adapter.read_skill_resource_file(&request);
    // Assert
    assert_eq!(read_error(result), Some("SYMLINK_ESCAPE"));
    Ok(())
}

#[test]
fn skill_documents_and_resources_have_different_read_budgets() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (adapter, root) = library(dir.path(), "extra")?;
    let bytes = vec![b'x'; 4_194_305];
    fs::write(dir.path().join("SKILL.md"), &bytes)?;
    fs::write(dir.path().join("resource.txt"), &bytes)?;
    // Act
    let skill = adapter.read_contained_file(&root, "SKILL.md");
    let resource = adapter.read_contained_file(&root, "resource.txt");
    // Assert
    assert_eq!(read_error(skill), Some("FILE_TOO_LARGE"));
    assert_eq!(resource?.content.as_bytes(), bytes);
    Ok(())
}

#[test]
fn containment_retains_specific_os_failure_categories() {
    // Arrange
    let kinds = [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied];
    // Act
    let errors = kinds.map(|kind| read_error(Err(contain_io(kind.into()))));
    // Assert
    assert_eq!(errors, [Some("BROKEN_SYMLINK"), Some("PERMISSION_DENIED")]);
}
