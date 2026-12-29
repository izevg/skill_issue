use serde_json::{Value, json};
use skill_issue_harness::plugins::OPENCLAW_MANIFEST;
use std::{path::Path, process::Command};

type Error = Box<dyn std::error::Error>;

#[test]
fn openclaw_manifest_declares_the_advisory_middleware() -> Result<(), Error> {
    // Arrange
    let manifest = OPENCLAW_MANIFEST;

    // Act
    let actual: Value = serde_json::from_str(manifest)?;

    // Assert
    assert_eq!(actual["id"], "skill-issue");
    assert_eq!(actual["activation"], json!({"onStartup":true}));
    assert_eq!(
        actual["contracts"],
        json!({"agentToolResultMiddleware":["openclaw"]})
    );
    assert_eq!(
        actual["configSchema"],
        json!({"type":"object","additionalProperties":false})
    );
    Ok(())
}

#[test]
fn node_templates_execute_with_advisory_only_replies() -> Result<(), Error> {
    // Arrange
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut runner = Command::new("node");
    runner
        .current_dir(root)
        .arg("--experimental-vm-modules")
        .arg("tests/templates/node.mjs");

    // Act
    let output = runner.output()?;

    // Assert
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn hermes_templates_preserve_root_and_child_identity() -> Result<(), Error> {
    // Arrange
    #[cfg(windows)]
    let python = "python";
    #[cfg(not(windows))]
    let python = "python3";
    let mut runner = Command::new(python);
    runner
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["-B", "tests/templates/hermes.py"]);

    // Act
    let output = runner.output()?;

    // Assert
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
