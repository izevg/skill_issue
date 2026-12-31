mod diagnostics;
mod telemetry;

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::support::json_response;

use super::{Dashboard, Sandbox, TestResult};

#[test]
fn cli_load_and_ui_preview_agree_on_exact_utf8_windows() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let header =
        "---\nname: unicode-window\ndescription: Verify UTF-8 windows.\nkeywords: [unicode]\n---\n";
    let fitted = format!("é{}", "x".repeat(1020));
    let content = format!("{header}{fitted}界 tail\n");
    sandbox.write(".agents/unicode-window/SKILL.md", &content)?;
    let index = sandbox.run(&["index", "refresh"])?;
    let dashboard = Dashboard::start(&sandbox)?;
    let load = ["skills", "load", "unicode-window", "--json"];
    let preview = "/api/v1/skills/global/unicode-window/preview";
    let offset = header.len().to_string();

    // Act
    let full = json_response(&sandbox.run(&load)?)?;
    let fingerprint = full["content_fingerprint"]
        .as_str()
        .ok_or("Content fingerprint")?;
    let window = json_response(
        &sandbox.run(
            &[
                load.as_slice(),
                &[
                    "--offset-bytes",
                    &offset,
                    "--max-bytes",
                    "1024",
                    "--expected-fingerprint",
                    fingerprint,
                ],
            ]
            .concat(),
        )?,
    )?;
    let ui_full = dashboard.get(preview)?.json()?;
    let ui_window = dashboard
        .get(&format!(
            "{preview}?offset_bytes={offset}&max_bytes=1024&expected_fingerprint={fingerprint}"
        ))?
        .json()?;

    // Assert
    assert!(index.status.success());
    assert_eq!(
        window_fields(&full),
        json!({
            "content":content,"returned_bytes":content.len(),"total_bytes":content.len(),
            "offset_bytes":0,"next_offset":null,"truncated":false,
        })
    );
    assert_eq!(
        window_fields(&window),
        json!({
            "content":fitted,"returned_bytes":1022,"total_bytes":content.len(),
            "offset_bytes":header.len(),"next_offset":header.len() + fitted.len(),"truncated":true,
        })
    );
    assert_eq!(window_fields(&ui_full), window_fields(&full));
    assert_eq!(window_fields(&ui_window), window_fields(&window));
    assert_eq!(ui_full["read_only"], true);
    assert_eq!(ui_window["read_only"], true);
    Ok(())
}

fn window_fields(response: &Value) -> Value {
    json!({
        "content":response["content"],"returned_bytes":response["returned_bytes"],
        "total_bytes":response["total_bytes"],"offset_bytes":response["offset_bytes"],
        "next_offset":response["next_offset"],"truncated":response["truncated"],
    })
}

#[test]
fn cli_and_ui_doctor_report_the_same_project_divergence() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write("worktree/.codex/skills/native/SKILL.md", "# Native skill\n")?;
    let dashboard = Dashboard::start(&sandbox)?;
    let root = dunce::canonicalize(sandbox.project())?.join(".codex/skills");

    // Act
    let output = sandbox.run(&["doctor", "--json"])?;
    let cli = json_response(&output)?;
    let mut ui = dashboard.get("/api/v1/doctor")?.json()?;
    ui.as_object_mut()
        .ok_or("Doctor report object")?
        .remove("generated_at_ms");
    let harness = ui["harnesses"]
        .as_array()
        .ok_or("Harness readiness")?
        .iter()
        .find(|item| item["harness_id"] == "codex")
        .ok_or("Codex readiness")?;

    // Assert
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(cli, ui);
    assert_eq!(ui["global_root_present"], true);
    assert_eq!(ui["divergent_skill_roots"], json!([root]));
    assert_eq!(ui["readiness_warnings"], json!(["DIVERGENT_SKILL_ROOT"]));
    assert_eq!(
        ui["remediation_hints"],
        json!([harness["remediation_hint"]])
    );
    assert!(
        harness["remediation_hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("library isolate"))
    );
    assert_eq!(harness["detected"], true);
    assert_eq!(ui["circuit_breaker"], "closed");
    assert_eq!(ui["probe"]["status"], "not_run");
    Ok(())
}

#[test]
fn cli_and_ui_doctor_explicitly_report_an_absent_global_root() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let cli = json_response(&sandbox.run(&["doctor", "--json"])?)?;
    let ui = dashboard.get("/api/v1/doctor")?.json()?;

    // Assert
    assert_eq!(cli["global_root_present"], false);
    assert_eq!(ui["global_root_present"], false);
    assert_eq!(ui["readiness_warnings"], json!(["MISSING_GLOBAL_ROOT"]));
    assert_eq!(cli["readiness_warnings"], ui["readiness_warnings"]);
    assert_eq!(cli["remediation_hints"], ui["remediation_hints"]);
    Ok(())
}

fn issue_codes<'a>(issues: impl Iterator<Item = &'a Value>) -> BTreeSet<(&'a str, &'a str)> {
    issues
        .filter_map(|issue| Some((issue["code"].as_str()?, issue["severity"].as_str()?)))
        .collect()
}

#[test]
fn duplicate_identity_and_warning_codes_match_across_index_validate_and_ui() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let valid =
        "---\nid: shared-id\nname: shared-id\ndescription: Eligible.\nkeywords: [shared]\n---\n";
    let warnings = "---\nid: shared-id\ndescription: Missing optional metadata.\n---\n";
    sandbox.write(".agents/a/SKILL.md", valid)?;
    sandbox.write(".agents/b/SKILL.md", warnings)?;
    sandbox.write(".agents/c/SKILL.md", "No frontmatter.\n")?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let index = json_response(&sandbox.run(&["index", "refresh", "--json"])?)?;
    let validation = json_response(&sandbox.run(&["skills", "validate", "--json"])?)?;
    let catalog = dashboard.get("/api/v1/skills?issues_only=true")?.json()?;
    let issues = catalog["skills"]
        .as_array()
        .ok_or("Catalog rows")?
        .iter()
        .filter_map(|row| row["validation_issues"].as_array())
        .flatten();
    let codes = issue_codes(issues);

    // Assert
    let expected = BTreeSet::from([
        ("DUPLICATE_SKILL_ID", "error"),
        ("INVALID_FRONTMATTER", "error"),
        ("MISSING_KEYWORDS", "warning"),
        ("MISSING_NAME", "warning"),
    ]);
    assert_eq!(
        issue_codes(index["issues"].as_array().ok_or("Index issues")?.iter()),
        expected
    );
    assert_eq!(index["issues"], validation["issues"]);
    assert_eq!(codes, expected);
    Ok(())
}

#[test]
fn running_ui_refreshes_roots_for_repair_and_reindex_after_global_root_is_created() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let dashboard = Dashboard::start(&sandbox)?;
    let skill = "---\nid: public-id\ndescription: Added after dashboard start.\n---\n\n# Body\n";

    // Act
    let doctor_before = dashboard.get("/api/v1/doctor")?.json()?;
    sandbox.write(".agents/custom-dir/SKILL.md", skill)?;
    let doctor_after = dashboard.get("/api/v1/doctor")?.json()?;
    let cli_refresh = json_response(&sandbox.run(&["index", "refresh", "--json"])?)?;
    let plan_http = dashboard.post_json(
        "/api/v1/library/repair/plan",
        1,
        json!({"scope_root_id":"global","skill_id":"public-id"}),
        "application/json",
    )?;
    let plan = plan_http.json()?;
    let reindex_accepted = dashboard.post_json(
        "/api/v1/library/reindex",
        2,
        json!({"full":true}),
        "application/json",
    )?;
    let reindex_done = dashboard.wait_operation(&reindex_accepted)?;
    let cli_status = json_response(&sandbox.run(&["index", "status", "--json"])?)?;

    // Assert
    assert_eq!(doctor_before["global_root_present"], false);
    assert_eq!(doctor_after["global_root_present"], true);
    assert_eq!(cli_refresh["indexed_skills"], 1);
    assert_eq!(plan_http.status, 200);
    assert_eq!(plan["status"], "planned");
    assert_eq!(plan["target"]["skill_id"], "public-id");
    assert_eq!(reindex_done["status"], "succeeded");
    assert_eq!(reindex_done["result"]["indexed_skills"], 1);
    assert_eq!(cli_status["indexed_skills"], 1);
    Ok(())
}
