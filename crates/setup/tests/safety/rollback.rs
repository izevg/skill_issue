#[cfg(unix)]
use std::{fs, os::unix::fs::PermissionsExt};

#[cfg(unix)]
use skill_issue_setup::{HarnessId, Program, Scope, SetupError, apply_setup, plan_setup};

#[cfg(unix)]
use super::super::TestResult;
#[cfg(unix)]
use super::super::fixture::{Sandbox, guard};

#[cfg(unix)]
#[test]
fn codex_rolls_back_the_first_config_when_the_second_replacement_fails() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let toml = sandbox.write("home/.codex/config.toml", "# original\n")?;
    let json = sandbox.write("codex/hooks.json", "{}\n")?;
    let backup = sandbox.write("codex/hooks.json.skill-issue.bak", "{}\n")?;
    let directory = sandbox.path("codex");
    let original_mode = fs::metadata(&directory)?.permissions();
    let plan = plan_setup(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Codex,
        Scope::User,
        &Program::default(),
    )?;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o500))?;

    // Act
    let result = apply_setup(&plan, guard(&plan));
    fs::set_permissions(directory, original_mode)?;

    // Assert
    assert!(matches!(result, Err(SetupError::Io { .. })));
    assert!(sandbox.manifest(&plan).exists());
    assert_eq!(fs::read_to_string(toml)?, "# original\n");
    assert_eq!(fs::read_to_string(json)?, "{}\n");
    assert_eq!(fs::read_to_string(backup)?, "{}\n");
    Ok(())
}
