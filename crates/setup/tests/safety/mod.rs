mod commands;
mod guards;
mod library;
mod rollback;

use std::fs;

use skill_issue_setup::{HarnessId, SetupError, owns_hook_command};

use super::TestResult;
use super::fixture::Sandbox;

fn invalid_config(id: HarnessId, relative: &str, bytes: &str) -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write(relative, bytes)?;

    // Act
    let install = sandbox.setup_plan(id);
    let uninstall = sandbox.uninstall_plan(id, false);

    // Assert
    assert!(matches!(install, Err(SetupError::Parse { .. })));
    assert!(matches!(uninstall, Err(SetupError::Parse { .. })));
    assert_eq!(fs::read_to_string(path)?, bytes);
    assert!(!sandbox.path("data").exists());
    Ok(())
}

#[test]
fn malformed_json_is_refused_by_both_operations() -> TestResult {
    invalid_config(
        HarnessId::Claude,
        "project/.claude/settings.json",
        "{\"hooks\":",
    )
}

#[test]
fn malformed_toml_is_refused_by_both_operations() -> TestResult {
    invalid_config(HarnessId::Codex, "project/.codex/config.toml", "[[hooks.\n")
}

#[test]
fn inline_hermes_plugins_mapping_is_refused() -> TestResult {
    invalid_config(HarnessId::Hermes, "hermes/config.yaml", "plugins: {}\n")
}

#[test]
fn inline_hermes_enabled_list_is_refused() -> TestResult {
    invalid_config(
        HarnessId::Hermes,
        "hermes/config.yaml",
        "plugins:\n  enabled: [hookah, skill-issue]\n",
    )
}

#[test]
fn malformed_nested_hermes_value_is_refused() -> TestResult {
    invalid_config(
        HarnessId::Hermes,
        "hermes/config.yaml",
        "terminal:\n  environment: [unfinished\n",
    )
}

#[test]
fn hermes_plugin_sequence_is_rejected_without_editing() -> TestResult {
    invalid_config(
        HarnessId::Hermes,
        "hermes/config.yaml",
        "plugins:\n  - another-plugin\n",
    )
}

#[test]
fn hermes_accepts_an_indentless_enabled_list() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let source = "plugins:\n  enabled:\n  - hookah\n";
    let path = sandbox.write("hermes/config.yaml", source)?;

    // Act
    sandbox.install(HarnessId::Hermes)?;
    let installed = fs::read_to_string(&path)?;
    sandbox.uninstall(HarnessId::Hermes, false)?;
    let restored = fs::read_to_string(&path)?;

    // Assert
    assert_eq!(
        installed,
        "plugins:\n  enabled:\n  - hookah\n  - skill-issue\n"
    );
    assert_eq!(restored, source);
    Ok(())
}

#[test]
fn hermes_rejects_an_indentless_item_after_a_scalar_key() -> TestResult {
    invalid_config(
        HarnessId::Hermes,
        "hermes/config.yaml",
        "plugins:\n  foo: bar\n  - baz\n",
    )
}

#[test]
fn hermes_rejects_a_non_mapping_line_beside_keys() -> TestResult {
    invalid_config(
        HarnessId::Hermes,
        "hermes/config.yaml",
        "plugins:\n  enabled:\n  not_a_key\n",
    )
}

#[test]
fn hermes_rejects_an_indentless_item_after_nested_mapping_children() -> TestResult {
    invalid_config(
        HarnessId::Hermes,
        "hermes/config.yaml",
        "plugins:\n  foo:\n    nested: 1\n  - baz\n",
    )
}

#[test]
fn disabled_hermes_plugin_blocks_install_but_allows_detection_and_uninstall() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.install(HarnessId::Hermes)?;
    let source = "plugins:\n  enabled:\n    - skill-issue\n  disabled:\n    - skill-issue\n";
    let path = sandbox.write("hermes/config.yaml", source)?;

    // Act
    let install = sandbox.setup_plan(HarnessId::Hermes);
    let status = skill_issue_setup::detect(&sandbox.env, &sandbox.project)?;
    sandbox.uninstall(HarnessId::Hermes, false)?;
    let remaining = fs::read_to_string(path)?;

    // Assert
    assert!(matches!(install, Err(SetupError::Parse { .. })));
    assert!(status.iter().any(|entry| entry.harness == HarnessId::Hermes
        && entry.installed(skill_issue_setup::Scope::User)));
    assert_eq!(remaining, "plugins:\n  disabled:\n    - skill-issue\n");
    Ok(())
}

#[test]
fn setup_without_data_dir_leaves_no_local_provenance() -> TestResult {
    // Arrange
    let mut sandbox = Sandbox::new()?;
    sandbox.env.data_dir = None;
    let sidecar = sandbox.path("project/.cursor/hooks.json.skill-issue.origin.json");

    // Act
    sandbox.install(HarnessId::Cursor)?;
    let created_sidecar = sidecar.exists();
    sandbox.uninstall(HarnessId::Cursor, false)?;

    // Assert
    assert!(!created_sidecar);
    assert!(!sidecar.exists());
    Ok(())
}

#[test]
fn setup_does_not_overwrite_an_existing_modified_plugin() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let local = sandbox.write(
        "project/.opencode/plugins/skill-issue.ts",
        "// Local version",
    )?;

    // Act
    let result = sandbox.install(HarnessId::Opencode);

    // Assert
    assert!(matches!(result, Err(SetupError::Conflict(_))));
    assert_eq!(fs::read_to_string(local)?, "// Local version");
    Ok(())
}

#[test]
fn modified_plugin_requires_force_and_coinstalled_file_survives() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let hookah = sandbox.write("project/.pi/extensions/hookah.ts", "// Hookah")?;
    sandbox.install(HarnessId::Pi)?;
    let path = sandbox.write("project/.pi/extensions/skill-issue.ts", "// Local change")?;

    // Act
    let refused = sandbox.uninstall(HarnessId::Pi, false);
    let retained = fs::read_to_string(&path)?;
    sandbox.uninstall(HarnessId::Pi, true)?;

    // Assert
    assert!(matches!(refused, Err(SetupError::ModifiedPlugin(_))));
    assert_eq!(retained, "// Local change");
    assert!(!path.exists());
    assert_eq!(fs::read_to_string(hookah)?, "// Hookah");
    Ok(())
}

#[test]
fn hook_ownership_accepts_the_supported_executable_syntax() {
    // Arrange
    let allowed = [
        "skill-issue hook codex",
        "/path/skill-issue hook codex",
        "\"C:\\Program Files\\skill-issue.exe\" hook codex",
        "'/home/user/my'\\''s bin/skill-issue' 'hook' 'codex'",
        "mise exec tool@latest -- '/space dir/skill-issue' hook codex",
    ];

    // Act
    let actual = allowed.map(|command| owns_hook_command(command, HarnessId::Codex));

    // Assert
    assert_eq!(actual, [true; 5]);
}

#[test]
fn hook_ownership_refuses_foreign_commands() {
    // Arrange
    let foreign = [
        "hookah hook codex",
        "orca hook codex",
        "horon hook codex",
        "skill-issue-helper hook codex",
        "skill-issue hook claude",
        "skill-issue hook codex && notify",
        "skill-issue hook codex extra",
        "echo '/bin/skill-issue hook codex'",
        "mise exec -- hookah hook codex",
        "mise exec skill-issue hook codex",
        "env /bin/skill-issue hook codex",
        "CONFIG=/bin/skill-issue hook codex",
    ];

    // Act
    let actual = foreign.map(|command| owns_hook_command(command, HarnessId::Codex));

    // Assert
    assert_eq!(actual, [false; 12]);
}
