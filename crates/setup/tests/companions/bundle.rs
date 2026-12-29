use std::fs;

use skill_issue_setup::{SetupError, install_bundle_files, remove_bundle_files};

use super::super::TestResult;
use super::super::fixture::Sandbox;

const FILES: &[(&str, &[u8])] = &[("entry.js", b"bundled")];

#[test]
fn bundle_conflicts_and_removal_respects_force() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let file = sandbox.write("project/plugin/entry.js", "local")?;
    let root = sandbox.path("project/plugin");

    // Act
    let install = install_bundle_files(&root, FILES);
    let remove = remove_bundle_files(&root, FILES, false);
    let retained = fs::read_to_string(&file)?;
    remove_bundle_files(&root, FILES, true)?;

    // Assert
    assert!(matches!(install, Err(SetupError::Conflict(path)) if path.ends_with("entry.js")));
    assert!(matches!(remove, Err(SetupError::ModifiedPlugin(path)) if path.ends_with("entry.js")));
    assert_eq!(retained, "local");
    assert!(!root.exists());
    Ok(())
}

#[test]
fn duplicate_paths_fail_before_installing_any_bundle_file() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let root = sandbox.path("project/plugin");
    let bundle: &[(&str, &[u8])] = &[("entry.js", b"first"), ("entry.js", b"second")];

    // Act
    let result = install_bundle_files(&root, bundle);

    // Assert
    assert!(matches!(result, Err(SetupError::InvalidPath(path)) if path.ends_with("entry.js")));
    assert!(!root.exists());
    Ok(())
}

#[test]
fn empty_and_explicit_root_bundle_paths_are_rejected() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let root = sandbox.path("project/plugin");

    // Act
    let empty = install_bundle_files(&root, &[("", b"bad")]);
    let dot = install_bundle_files(&root, &[(".", b"bad")]);

    // Assert
    assert!(matches!(empty, Err(SetupError::InvalidPath(_))));
    assert!(matches!(dot, Err(SetupError::InvalidPath(_))));
    assert!(!root.exists());
    Ok(())
}

#[test]
fn existing_file_cannot_be_used_as_bundle_root() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let root = sandbox.write("project/plugin", "original")?;

    // Act
    let result = install_bundle_files(&root, FILES);

    // Assert
    assert!(matches!(result, Err(SetupError::InvalidFileType(_))));
    assert_eq!(fs::read_to_string(root)?, "original");
    Ok(())
}
