#[cfg(unix)]
use std::fs;

use skill_issue_setup::{Editor, SetupError, install_editor_extension, uninstall_editor_extension};

use super::super::TestResult;
use super::super::fixture::Sandbox;
use super::EXTENSION;

#[test]
fn malformed_editor_versions_are_refused_before_edits() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let versions = [
        "",
        "../0.2.0",
        "0.2",
        "0.2.0.1",
        "0.02.0",
        "0.2.0-",
        "0.2.0-a/b",
        "0.2.0-alpha..1",
        "0.2.0-alpha.01",
        "0.2.0-+",
        "18446744073709551616.0.0",
    ];

    // Act
    let results = versions
        .map(|version| install_editor_extension(&sandbox.env, Editor::VSCode, version, EXTENSION));
    let uninstall = uninstall_editor_extension(
        &sandbox.env,
        Editor::VSCode,
        "0.2.0/../../other",
        EXTENSION,
        true,
    );

    // Assert
    assert_eq!(
        results.map(|result| matches!(result, Err(SetupError::InvalidPath(_)))),
        [true; 11]
    );
    assert!(matches!(uninstall, Err(SetupError::InvalidPath(_))));
    assert!(!sandbox.path("vscode").exists());
    Ok(())
}

#[test]
fn editor_prerelease_upgrade_removes_only_strictly_older_semver() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let old = sandbox.write(
        "vscode/izevg.skill-issue-0.2.0-alpha.1/nested/legacy.js",
        "old",
    )?;
    let short = sandbox.write("vscode/izevg.skill-issue-0.2.0-alpha/package.json", "old")?;
    let after = sandbox.write(
        "vscode/izevg.skill-issue-0.2.0-alpha.10/package.json",
        "newer",
    )?;
    let stable = sandbox.write("vscode/izevg.skill-issue-0.2.0/package.json", "stable")?;
    let invalid = sandbox.write("vscode/izevg.skill-issue-custom/package.json", "foreign")?;
    let numeric = sandbox.write("vscode/izevg.skill-issue-0.2.0-2/package.json", "old")?;

    // Act
    let installed =
        install_editor_extension(&sandbox.env, Editor::VSCode, "0.2.0-alpha.2", EXTENSION)?;
    install_editor_extension(&sandbox.env, Editor::VSCode, "0.2.0-alpha.2", EXTENSION)?;

    // Assert
    assert_eq!(
        [
            old.exists(),
            short.exists(),
            numeric.exists(),
            after.exists(),
            stable.exists(),
            invalid.exists()
        ],
        [false, false, false, true, true, true]
    );
    assert!(installed.join("extension.js").is_file());
    Ok(())
}

#[test]
fn editor_stable_upgrade_removes_its_own_prereleases() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let older = sandbox.write("cursor/izevg.skill-issue-0.2.0-alpha.2/package.json", "pre")?;
    let release = sandbox.path("cursor/izevg.skill-issue-0.2.0");

    // Act
    let root = install_editor_extension(&sandbox.env, Editor::Cursor, "0.2.0", EXTENSION)?;
    uninstall_editor_extension(&sandbox.env, Editor::Cursor, "0.2.0", EXTENSION, false)?;
    let operations = sandbox.manifest_operations()?;

    // Assert
    assert!(root.ends_with("izevg.skill-issue-0.2.0"));
    assert!(!older.exists());
    assert!(!release.exists());
    assert_eq!(operations, ["companion_install", "companion_uninstall"]);
    Ok(())
}

#[test]
fn editor_prerelease_accepts_zero_and_orders_long_numeric_identifiers_before_text() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let zero = "0.2.0-0";
    let text = "0.2.0-01alpha";
    let numeric = sandbox.write(
        "vscode/izevg.skill-issue-0.2.0-99999999999999999999/package.json",
        "numeric prerelease",
    )?;
    let text_path = sandbox.path("vscode/izevg.skill-issue-0.2.0-01alpha");
    let matching = sandbox.path("vscode/izevg.skill-issue-0.2.0-0/package.json");

    // Act
    install_editor_extension(&sandbox.env, Editor::VSCode, zero, EXTENSION)?;
    let zero_installed = matching.is_file();
    install_editor_extension(&sandbox.env, Editor::VSCode, text, EXTENSION)?;

    // Assert
    assert!(zero_installed);
    assert!(text_path.is_dir());
    assert!(!matching.exists());
    assert!(!numeric.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn default_editor_root_refuses_symlinked_intermediate_directory() -> TestResult {
    // Arrange
    let mut sandbox = Sandbox::new()?;
    sandbox.env.vscode_dir = None;
    let outside = sandbox.write("outside/extensions/foreign.js", "foreign")?;
    std::os::unix::fs::symlink(sandbox.path("outside"), sandbox.path("home/.vscode"))?;

    // Act
    let install = install_editor_extension(&sandbox.env, Editor::VSCode, "0.2.0", EXTENSION);
    let uninstall =
        uninstall_editor_extension(&sandbox.env, Editor::VSCode, "0.2.0", EXTENSION, true);

    // Assert
    assert!(matches!(install, Err(SetupError::InvalidFileType(_))));
    assert!(matches!(uninstall, Err(SetupError::InvalidFileType(_))));
    assert_eq!(fs::read_to_string(outside)?, "foreign");
    assert!(
        !sandbox
            .path("outside/extensions/izevg.skill-issue-0.2.0")
            .exists()
    );
    Ok(())
}
