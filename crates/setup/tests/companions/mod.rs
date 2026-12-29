use std::fs;

use serde_json::{Value, json};
use skill_issue_setup::{
    DEFAULT_T3_PORT, Editor, SetupError, export_orca_plugin, install_editor_extension, install_t3,
    print_t3_json, uninstall_editor_extension, uninstall_orca_plugin, uninstall_t3,
};

use super::TestResult;
use super::fixture::{Sandbox, read_json};

fn named_script(command: &str, preview: &str) -> Value {
    json!({"name":"Skill Issue Dashboard","command":command,"previewUrl":preview})
}

#[test]
fn t3_updates_only_the_owned_bare_command_and_uninstalls_it() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let preview = "http://127.0.0.1:43217";
    let owned = named_script("skill-issue ui --port 43217", preview);
    let foreign = [
        named_script("/usr/local/bin/skill-issue ui --port 43217", preview),
        named_script("skill-issue.exe ui --port 43217", preview),
        named_script("skill-issue ui --port 43217 --open", preview),
        named_script("skill-issue ui --port 43218", preview),
        named_script("\"skill-issue\" ui --port 43217", preview),
        named_script("mise exec -- skill-issue ui --port 43217", preview),
        named_script("skill-issue ui --port +43217", "http://127.0.0.1:+43217"),
        named_script("skill-issue ui --port 0", "http://127.0.0.1:0"),
        json!({"name":"Hookah Dashboard","command":"hookah ui --port 43117"}),
        json!({"name":"Custom","command":"skill-issue ui --port 43217","previewUrl":preview}),
    ];
    let mut with_owned = foreign.to_vec();
    with_owned.insert(1, owned);
    let path = sandbox.write(
        "project/t3.json",
        serde_json::to_vec(&json!({"scripts":with_owned,"project":"test"}))?,
    )?;

    // Act
    install_t3(&sandbox.env, &sandbox.project, 43219)?;
    let installed = read_json(&path)?;
    uninstall_t3(&sandbox.env, &sandbox.project)?;
    let remaining = read_json(&path)?;

    // Assert
    assert_eq!(
        installed["scripts"][1],
        json!({
            "name":"Skill Issue Dashboard","command":"skill-issue ui --port 43219","icon":"lint",
            "stopOnSettle":true,"previewUrl":"http://127.0.0.1:43219","autoOpenPreview":true,
        })
    );
    assert_eq!(remaining, json!({"scripts":foreign,"project":"test"}));
    Ok(())
}

#[test]
fn printed_t3_action_uses_the_distinct_default_port() -> TestResult {
    // Arrange
    let port = DEFAULT_T3_PORT;

    // Act
    let config: Value = serde_json::from_str(&print_t3_json(port)?)?;

    // Assert
    assert_eq!(
        config["scripts"][0]["command"],
        "skill-issue ui --port 43217"
    );
    assert_eq!(config["scripts"][0]["previewUrl"], "http://127.0.0.1:43217");
    Ok(())
}

const EXTENSION: &[(&str, &[u8])] = &[
    (
        "package.json",
        b"{\"publisher\":\"izevg\",\"name\":\"skill-issue\"}",
    ),
    ("extension.js", b"exports.activate = () => {};"),
];

fn editor_upgrade(editor: Editor, directory: &str) -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let old = sandbox.write(
        &format!("{directory}/izevg.skill-issue-0.1.0/extension.js"),
        "Old",
    )?;
    let hookah = sandbox.write(
        &format!("{directory}/hookah.hookah-dashboard-0.2.0/package.json"),
        "Hookah",
    )?;
    let newer = sandbox.write(
        &format!("{directory}/izevg.skill-issue-0.3.0/package.json"),
        "Newer",
    )?;

    // Act
    let installed = install_editor_extension(&sandbox.env, editor, "0.2.0", EXTENSION)?;
    let data = fs::read(installed.join("extension.js"))?;
    uninstall_editor_extension(&sandbox.env, editor, "0.2.0", EXTENSION, false)?;

    // Assert
    assert_eq!(data, EXTENSION[1].1);
    assert!(!old.exists());
    assert!(!installed.exists());
    assert_eq!(fs::read_to_string(hookah)?, "Hookah");
    assert_eq!(fs::read_to_string(newer)?, "Newer");
    Ok(())
}

#[test]
fn vscode_upgrade_respects_its_extension_directory() -> TestResult {
    editor_upgrade(Editor::VSCode, "vscode")
}

#[test]
fn cursor_upgrade_respects_its_extension_directory() -> TestResult {
    editor_upgrade(Editor::Cursor, "cursor")
}

#[test]
fn orca_bundle_export_keeps_the_coinstalled_plugin() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let files: &[(&str, &[u8])] = &[
        ("orca-plugin.json", b"{\"id\":\"skill-issue\"}"),
        ("worker.js", b"// worker"),
    ];
    let output = sandbox.path("home/.skill-issue-orca-plugin");
    let hookah = sandbox.write(
        "home/.hookah-orca-plugin/orca-plugin.json",
        r#"{"id":"hookah"}"#,
    )?;

    // Act
    export_orca_plugin(&output, files)?;
    export_orca_plugin(&output, files)?;
    let contents = fs::read(output.join("worker.js"))?;
    uninstall_orca_plugin(&output, files, false)?;

    // Assert
    assert_eq!(contents, files[1].1);
    assert!(!output.exists());
    assert_eq!(fs::read_to_string(hookah)?, r#"{"id":"hookah"}"#);
    Ok(())
}

#[test]
fn invalid_orca_bundle_path_leaves_every_destination_untouched() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let files: &[(&str, &[u8])] = &[("orca-plugin.json", b"{}"), ("../foreign", b"outside")];
    let output = sandbox.path("home/.skill-issue-orca-plugin");

    // Act
    let result = export_orca_plugin(&output, files);

    // Assert
    assert!(matches!(result, Err(SetupError::InvalidPath(_))));
    assert!(!output.exists());
    assert!(!sandbox.path("home/foreign").exists());
    Ok(())
}
mod bundle;
mod editor;
mod t3;
