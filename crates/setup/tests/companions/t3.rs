use std::fs;

use serde_json::{Value, json};
use skill_issue_setup::{DEFAULT_T3_PORT, SetupError, install_t3, print_t3_json, uninstall_t3};

use super::super::TestResult;
use super::super::fixture::{Sandbox, read_json};

#[test]
fn t3_created_config_is_removed_with_durable_provenance() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.path("project/t3.json");
    let generated: Value = serde_json::from_str(&print_t3_json(DEFAULT_T3_PORT)?)?;

    // Act
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT)?;
    let installed = read_json(&path)?;
    let operations_before = sandbox.manifest_operations()?;
    let local_provenance = sandbox
        .path("project/t3.json.skill-issue.origin.json")
        .exists();
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT)?;
    uninstall_t3(&sandbox.env, &sandbox.project)?;
    let operations_after = sandbox.manifest_operations()?;
    uninstall_t3(&sandbox.env, &sandbox.project)?;

    // Assert
    assert_eq!(installed, generated);
    assert_eq!(operations_before, ["companion_install"]);
    assert_eq!(
        operations_after,
        ["companion_install", "companion_uninstall"]
    );
    assert!(!path.exists());
    assert!(!local_provenance);
    assert!(!sandbox.path("project/t3.json.skill-issue.bak").exists());
    Ok(())
}

#[test]
fn t3_without_data_dir_never_creates_repository_provenance() -> TestResult {
    // Arrange
    let mut sandbox = Sandbox::new()?;
    sandbox.env.data_dir = None;
    let config = sandbox.path("project/t3.json");
    let sidecar = sandbox.path("project/t3.json.skill-issue.origin.json");

    // Act
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT)?;
    let installed_sidecar = sidecar.exists();
    uninstall_t3(&sandbox.env, &sandbox.project)?;
    let remaining = read_json(&config)?;

    // Assert
    assert!(!installed_sidecar);
    assert!(!sidecar.exists());
    assert_eq!(remaining, json!({}));
    Ok(())
}

#[test]
fn t3_updates_preserve_the_first_backup_and_restore_original_bytes() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let original = "{ \"editor\": true }";
    let config = sandbox.write("project/t3.json", original)?;

    // Act
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT)?;
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT + 1)?;
    uninstall_t3(&sandbox.env, &sandbox.project)?;
    let backup = fs::read_to_string(sandbox.path("project/t3.json.skill-issue.bak"))?;
    let restored = fs::read_to_string(config)?;

    // Assert
    assert_eq!(restored, original);
    assert_eq!(backup, original);
    Ok(())
}

fn t3_edit_during_install(initial: Value, expected: Value) -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/t3.json", serde_json::to_vec(&initial)?)?;
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT)?;
    let mut modified = read_json(&path)?;
    modified["theme"] = json!("dark");
    fs::write(&path, serde_json::to_vec(&modified)?)?;

    // Act
    uninstall_t3(&sandbox.env, &sandbox.project)?;
    let remaining = read_json(&path)?;

    // Assert
    assert_eq!(remaining, expected);
    Ok(())
}

#[test]
fn t3_prunes_a_scripts_key_it_created_after_a_foreign_edit() -> TestResult {
    t3_edit_during_install(json!({}), json!({"theme": "dark"}))
}

#[test]
fn t3_preserves_a_preexisting_empty_scripts_key_after_a_foreign_edit() -> TestResult {
    t3_edit_during_install(
        json!({"scripts": []}),
        json!({"scripts": [], "theme": "dark"}),
    )
}

#[test]
fn t3_zero_port_is_rejected_by_print_and_install() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;

    // Act
    let printed = print_t3_json(0);
    let installed = install_t3(&sandbox.env, &sandbox.project, 0);

    // Assert
    assert!(matches!(printed, Err(SetupError::InvalidPort)));
    assert!(matches!(installed, Err(SetupError::InvalidPort)));
    assert!(!sandbox.path("project/t3.json").exists());
    Ok(())
}

#[test]
fn t3_install_coalesces_duplicate_owned_actions() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let generated: Value = serde_json::from_str(&print_t3_json(DEFAULT_T3_PORT)?)?;
    let owned = generated["scripts"][0].clone();
    let before = json!({"scripts": [owned.clone(), {"name": "custom"}, owned.clone()]});
    let path = sandbox.write("project/t3.json", serde_json::to_vec(&before)?)?;

    // Act
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT)?;
    let result = read_json(&path)?;

    // Assert
    assert_eq!(result, json!({"scripts": [owned, {"name": "custom"}]}));
    Ok(())
}

#[test]
fn t3_refuses_nonarray_scripts_without_writing() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let source = r#"{"scripts":true}"#;
    let path = sandbox.write("project/t3.json", source)?;

    // Act
    let install = install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT);
    let uninstall = uninstall_t3(&sandbox.env, &sandbox.project);

    // Assert
    assert!(matches!(install, Err(SetupError::Parse { .. })));
    assert!(matches!(uninstall, Err(SetupError::Parse { .. })));
    assert_eq!(fs::read_to_string(path)?, source);
    Ok(())
}

#[test]
fn t3_without_owned_scripts_preserves_both_empty_and_foreign_lists() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/t3.json", r#"{"scripts":[]}"#)?;
    let foreign = r#"{"scripts":[{"name":"Custom"}]}"#;

    // Act
    uninstall_t3(&sandbox.env, &sandbox.project)?;
    let empty = fs::read_to_string(&path)?;
    fs::write(&path, foreign)?;
    uninstall_t3(&sandbox.env, &sandbox.project)?;
    let untouched = fs::read_to_string(&path)?;

    // Assert
    assert_eq!(empty, r#"{"scripts":[]}"#);
    assert_eq!(untouched, foreign);
    Ok(())
}

#[test]
fn t3_reconfigure_keeps_created_scripts_provenance_after_a_foreign_edit() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write("project/t3.json", "{}")?;
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT)?;
    let mut changed = read_json(&path)?;
    changed["theme"] = json!("dark");
    fs::write(&path, serde_json::to_vec(&changed)?)?;

    // Act
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT + 1)?;
    uninstall_t3(&sandbox.env, &sandbox.project)?;
    let remaining = read_json(&path)?;

    // Assert
    assert_eq!(remaining, json!({"theme": "dark"}));
    Ok(())
}

#[test]
fn t3_does_not_reuse_prior_creation_provenance_after_user_replacement() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT)?;
    let manual = r#"{ "theme": "dark" }"#;
    let path = sandbox.write("project/t3.json", manual)?;

    // Act
    install_t3(&sandbox.env, &sandbox.project, DEFAULT_T3_PORT + 1)?;
    uninstall_t3(&sandbox.env, &sandbox.project)?;
    let restored = fs::read_to_string(path)?;

    // Assert
    assert_eq!(restored, manual);
    Ok(())
}
