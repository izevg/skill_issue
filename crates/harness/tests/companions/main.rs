use serde_json::{Value, json};
use skill_issue_harness::{ORCA_PLUGIN_FILES, VSCODE_EXTENSION_FILES};
use std::{path::Path, process::Command};

type Error = Box<dyn std::error::Error>;
type File = (&'static str, &'static [u8]);

fn file(files: &[File], name: &str) -> Result<&'static [u8], Error> {
    files
        .iter()
        .find_map(|(path, contents)| (*path == name).then_some(*contents))
        .ok_or_else(|| format!("Missing bundled file: {name}").into())
}

fn file_names(files: &[File]) -> Vec<&'static str> {
    let mut names: Vec<_> = files.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();
    names
}

#[test]
fn orca_bundle_contains_the_declared_worker_and_panel() -> Result<(), Error> {
    // Arrange
    let files = ORCA_PLUGIN_FILES;

    // Act
    let names = file_names(files);
    let manifest: Value = serde_json::from_slice(file(files, "orca-plugin.json")?)?;

    // Assert
    assert_eq!(
        names,
        [
            "orca-plugin.json",
            "src/panel.tsx",
            "src/protocol.ts",
            "src/worker.ts",
            "tsconfig.json"
        ]
    );
    assert_eq!(manifest["manifestVersion"], 2);
    assert_eq!(manifest["id"], "skill-issue");
    assert_eq!(manifest["version"], "0.1.0");
    assert_eq!(manifest["execution"], "trusted-worker");
    assert_eq!(manifest["pluginApi"], 1);
    assert_eq!(manifest["engines"]["orca"], ">=1.4.248");
    assert_eq!(manifest["main"], "src/worker.ts");
    assert_eq!(
        manifest["contributes"]["panels"],
        json!([{"id":"skill-issue","title":"skill-issue","entry":"src/panel.tsx","ui":"components"}])
    );
    assert_eq!(
        manifest["contributes"]["hooks"],
        json!([{"event":"agent.launch.before"}])
    );
    Ok(())
}

#[test]
fn orca_manifest_requests_only_dashboard_capabilities() -> Result<(), Error> {
    // Arrange
    let contents = file(ORCA_PLUGIN_FILES, "orca-plugin.json")?;

    // Act
    let manifest: Value = serde_json::from_slice(contents)?;

    // Assert
    assert_eq!(
        manifest["capabilities"],
        json!([
            {"kind":"workspace:read"},
            {"kind":"agent:read"},
            {"kind":"notifications:show"},
            {"kind":"settings:own"}
        ])
    );
    Ok(())
}

#[test]
fn editor_bundle_declares_a_trusted_workspace_extension() -> Result<(), Error> {
    // Arrange
    let files = VSCODE_EXTENSION_FILES;

    // Act
    let names = file_names(files);
    let manifest: Value = serde_json::from_slice(file(files, "package.json")?)?;

    // Assert
    assert_eq!(
        names,
        ["README.md", "extension.js", "icon.svg", "package.json"]
    );
    assert_eq!(manifest["name"], "skill-issue");
    assert_eq!(manifest["publisher"], "izevg");
    assert_eq!(manifest["engines"]["vscode"], "^1.85.0");
    assert_eq!(manifest["extensionKind"], json!(["workspace"]));
    assert_eq!(
        manifest["capabilities"],
        json!({"untrustedWorkspaces":{"supported":false},"virtualWorkspaces":false})
    );
    assert_eq!(
        manifest["contributes"]["configuration"]["properties"]["skill-issue.binary"]["scope"],
        "machine"
    );
    Ok(())
}

#[test]
fn editor_bundle_preserves_the_project_icon_bytes() -> Result<(), Error> {
    // Arrange
    let original = include_bytes!("../../../../docs/assets/icon.svg");

    // Act
    let shipped = file(VSCODE_EXTENSION_FILES, "icon.svg")?;

    // Assert
    assert_eq!(shipped, original);
    Ok(())
}

#[test]
fn companion_node_contracts_pass() -> Result<(), Error> {
    // Arrange
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut runner = Command::new("node");
    runner.current_dir(root).args([
        "--experimental-vm-modules",
        "--test",
        "tests/companions/companion.test.mjs",
        "tests/companions/orca.test.mjs",
    ]);

    // Act
    let output = runner.output()?;

    // Assert
    assert!(
        output.status.success(),
        "Node stdout:\n{}\nNode stderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
