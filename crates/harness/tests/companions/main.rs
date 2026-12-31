use serde_json::{Value, json};
use skill_issue_harness::{ORCA_PLUGIN_FILES, VSCODE_EXTENSION_FILES};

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
    let icon = file(files, "icon.png")?;

    // Assert
    assert_eq!(
        names,
        [
            "icon.png",
            "orca-plugin.json",
            "panel.test.ts",
            "src/governance/health.tsx",
            "src/governance/report.ts",
            "src/governance/request.ts",
            "src/metrics/cards.tsx",
            "src/metrics/format.ts",
            "src/metrics/ring.tsx",
            "src/panel.tsx",
            "src/protocol.ts",
            "src/remote/cache.ts",
            "src/remote/cli.ts",
            "src/remote/router.ts",
            "src/remote/ssh.ts",
            "src/tabs/health.tsx",
            "src/tabs/sessions.tsx",
            "src/tabs/workspace.tsx",
            "src/views.tsx",
            "src/wire/fields.ts",
            "src/worker.ts",
            "src/wsl/bridge.ts",
            "tsconfig.json"
        ]
    );
    assert_eq!(manifest["manifestVersion"], 2);
    assert_eq!(manifest["id"], "skill-issue");
    assert_eq!(manifest["icon"], "icon.png");
    assert_eq!(icon, include_bytes!("../../../../docs/assets/icon.png"));
    assert_eq!(manifest["version"], "0.1.0");
    assert_eq!(manifest["execution"], "trusted-worker");
    assert_eq!(manifest["pluginApi"], 1);
    assert_eq!(manifest["engines"]["orca"], ">=1.4.248");
    assert_eq!(manifest["main"], "src/worker.ts");
    assert_eq!(
        manifest["contributes"]["panels"],
        json!([{"id":"skill-issue","title":"skill-issue","icon":"hammer","entry":"src/panel.tsx","ui":"components"}])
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
fn companion_fixture_preserves_the_same_session_summaries_across_projections() -> Result<(), Error>
{
    // Arrange
    let fixture: Value = serde_json::from_slice(include_bytes!("fixtures/producer-v1.json"))?;

    // Act
    let http = &fixture["http"];
    let list = by_session_pk(&http["sessions"]["sessions"])?;
    let snapshot = by_session_pk(&http["snapshot"]["sessions"])?;

    // Assert
    assert_eq!(fixture["fixture_version"], 1);
    assert_eq!(http["sessions"]["schema_version"], "1");
    assert_eq!(http["snapshot"]["schema_version"], "1");
    assert_eq!(list.len(), 2);
    assert_eq!(list, snapshot);
    Ok(())
}

fn by_session_pk(value: &Value) -> Result<Vec<&Value>, Error> {
    let mut sessions: Vec<_> = value
        .as_array()
        .ok_or("Expected session summaries")?
        .iter()
        .collect();
    sessions.sort_by(|left, right| {
        left["session_pk"]
            .as_str()
            .cmp(&right["session_pk"].as_str())
    });
    Ok(sessions)
}

#[test]
fn companion_fixture_preserves_doctor_contract_for_cli_http_and_completion() -> Result<(), Error> {
    // Arrange
    let fixture: Value = serde_json::from_slice(include_bytes!("fixtures/producer-v1.json"))?;

    // Act
    let http = &fixture["http"];
    let cli = &fixture["cli"];
    let mut report = http["doctor"].clone();
    report
        .as_object_mut()
        .ok_or("Expected HTTP Doctor report")?
        .remove("generated_at_ms");

    // Assert
    assert_eq!(report, cli["doctor"]);
    assert_eq!(http["operation"]["result"], cli["ok"]);
    assert_eq!(
        http["operation"]["operation_id"],
        http["accepted"]["operation_id"]
    );
    Ok(())
}
