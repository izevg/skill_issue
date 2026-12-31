use std::fs;

use skill_issue_setup::{HarnessId, SetupError};

use crate::fixture::Sandbox;
use crate::{TestResult, TestResultValue};

fn hermes_install(yaml: &str) -> TestResultValue<String> {
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("hermes/config.yaml", yaml)?;
    sandbox.install(HarnessId::Hermes)?;
    Ok(fs::read_to_string(&path)?)
}

fn hermes_plan_error(yaml: &str) -> TestResultValue<skill_issue_setup::Result<()>> {
    let sandbox = Sandbox::new()?;
    sandbox.write("hermes/config.yaml", yaml)?;
    Ok(sandbox.install(HarnessId::Hermes))
}

#[test]
fn hermes_rejects_top_level_non_mapping_yaml() -> TestResult {
    // Arrange
    let source = "- bare-list-item\n";

    // Act
    let result = hermes_plan_error(source)?;

    // Assert
    assert!(matches!(result, Err(SetupError::Parse { .. })));
    Ok(())
}

#[test]
fn hermes_accepts_valid_quoted_scalars_and_comments() -> TestResult {
    // Arrange
    let double_with_comment = "title: \"hello\" # trailing comment\n";
    let double_plain = "title: \"hello\"\n";
    let single_escaped = "title: 'it''s fine' # ok\n";

    // Act
    let first = hermes_install(double_with_comment)?;
    let second = hermes_install(double_plain)?;
    let third = hermes_install(single_escaped)?;

    // Assert
    assert!(first.contains("- skill-issue"));
    assert!(second.contains("- skill-issue"));
    assert!(third.contains("- skill-issue"));
    Ok(())
}

#[test]
fn hermes_rejects_malformed_or_unterminated_quoted_scalars() -> TestResult {
    // Arrange
    let bad_double_tail = "title: \"hello\" trailing\n";
    let bad_double_open = "title: \"unterminated\n";
    let bad_single_open = "title: 'unterminated\n";
    let bad_single_tail = "title: 'hello' trailing\n";
    let bad_brace_open = "map: {unclosed\n";

    // Act
    let r1 = hermes_plan_error(bad_double_tail)?;
    let r2 = hermes_plan_error(bad_double_open)?;
    let r3 = hermes_plan_error(bad_single_open)?;
    let r4 = hermes_plan_error(bad_single_tail)?;
    let r5 = hermes_plan_error(bad_brace_open)?;

    // Assert
    assert!(matches!(r1, Err(SetupError::Parse { .. })));
    assert!(matches!(r2, Err(SetupError::Parse { .. })));
    assert!(matches!(r3, Err(SetupError::Parse { .. })));
    assert!(matches!(r4, Err(SetupError::Parse { .. })));
    assert!(matches!(r5, Err(SetupError::Parse { .. })));
    Ok(())
}

#[test]
fn hermes_rejects_empty_and_mapping_items_inside_plugins_list() -> TestResult {
    // Arrange
    let empty_item = "plugins:\n  enabled:\n    - \n";
    let colon_item = "plugins:\n  enabled:\n    - name: bad\n";

    // Act
    let r_empty = hermes_plan_error(empty_item)?;
    let r_colon = hermes_plan_error(colon_item)?;

    // Assert
    assert!(matches!(r_empty, Err(SetupError::Parse { .. })));
    assert!(matches!(r_colon, Err(SetupError::Parse { .. })));
    Ok(())
}

#[test]
fn hermes_insert_uses_child_indent_plus_two_and_inserts_enabled_under_existing_plugins()
-> TestResult {
    // Arrange
    let four_space_empty = "plugins:\n    enabled:\n";
    let existing_plugins_without_enabled = "model: gpt-4\nplugins:\n  disabled:\n    - other\n";

    // Act
    let indented = hermes_install(four_space_empty)?;
    let with_enabled = hermes_install(existing_plugins_without_enabled)?;

    // Assert
    assert_eq!(indented, "plugins:\n    enabled:\n      - skill-issue\n");
    assert_eq!(
        with_enabled,
        "model: gpt-4\nplugins:\n  enabled:\n    - skill-issue\n  disabled:\n    - other\n"
    );
    Ok(())
}

#[test]
fn hermes_uninstall_prunes_setup_keys_only_when_bare_and_absent_from_original() -> TestResult {
    // Arrange
    let commented = Sandbox::new()?;
    let commented_path = commented.write(
        "hermes/config.yaml",
        "plugins:\n  enabled: # keep comment\n    - skill-issue\n",
    )?;

    let preexisting = Sandbox::new()?;
    let pre_path =
        preexisting.write("hermes/config.yaml", "model: gpt-4\nplugins:\n  enabled:\n")?;
    preexisting.install(HarnessId::Hermes)?;
    fs::write(
        &pre_path,
        fs::read_to_string(&pre_path)?.replace("gpt-4", "gpt-5"),
    )?;

    let added = Sandbox::new()?;
    let added_path = added.write("hermes/config.yaml", "model: gpt-4\n")?;
    added.install(HarnessId::Hermes)?;
    fs::write(
        &added_path,
        fs::read_to_string(&added_path)?.replace("gpt-4", "gpt-5"),
    )?;

    // Act
    commented.uninstall(HarnessId::Hermes, false)?;
    preexisting.uninstall(HarnessId::Hermes, false)?;
    added.uninstall(HarnessId::Hermes, false)?;
    let commented_after = fs::read_to_string(&commented_path)?;
    let pre_after = fs::read_to_string(&pre_path)?;
    let added_after = fs::read_to_string(&added_path)?;

    // Assert
    assert_eq!(commented_after, "plugins:\n  enabled: # keep comment\n");
    assert_eq!(pre_after, "model: gpt-5\nplugins:\n  enabled:\n");
    assert_eq!(added_after, "model: gpt-5\n");
    Ok(())
}
