use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::support::json_response;

use super::{Dashboard, Sandbox, TestResult, issue_codes};

#[test]
fn cli_and_ui_doctor_flag_scoped_duplicate_skill_ids_alongside_unrelated_warnings() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let duplicate =
        "---\nid: dup-id\ndescription: Duplicate skill without name or keywords.\n---\n";
    sandbox.write(".agents/alpha/SKILL.md", duplicate)?;
    sandbox.write(".agents/beta/SKILL.md", duplicate)?;
    sandbox.write("worktree/.codex/skills/native/SKILL.md", "# Native skill\n")?;
    sandbox.run(&["index", "refresh", "--json"])?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let cli = json_response(&sandbox.run(&["doctor", "--json"])?)?;
    let mut ui = dashboard.get("/api/v1/doctor")?.json()?;
    ui.as_object_mut()
        .ok_or("Doctor report object")?
        .remove("generated_at_ms");
    let expected = json!([{
        "code": "DUPLICATE_SKILL_ID",
        "scope_root_id": "global",
        "skill_id": "dup-id",
        "paths": ["alpha/SKILL.md", "beta/SKILL.md"],
    }]);

    // Assert
    assert_eq!(cli, ui);
    assert_eq!(cli["issue_count"], 5);
    assert_eq!(cli["duplicate_skill_ids"], expected);
    assert_eq!(
        cli["readiness_warnings"],
        json!(["DIVERGENT_SKILL_ROOT", "DUPLICATE_SKILL_ID"])
    );
    Ok(())
}

#[test]
fn scan_persists_missing_skill_md_and_resource_missing_ref_without_excluding_valid_skill()
-> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let valid = "---\nname: valid-skill\ndescription: Valid skill with missing ref.\nkeywords: [valid]\n---\n\nSee [existing](references/present.md), [missing](references/not-found.md), and [external](https://example.com/doc).\n";
    sandbox.write(".agents/valid-skill/SKILL.md", valid)?;
    sandbox.write(".agents/valid-skill/references/present.md", "# Present\n")?;
    sandbox.write(".agents/orphan/references/example.md", "# Orphan\n")?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let index = json_response(&sandbox.run(&["index", "refresh", "--json"])?)?;
    let validation = json_response(&sandbox.run(&["skills", "validate", "--json"])?)?;
    let catalog = dashboard.get("/api/v1/skills?issues_only=true")?.json()?;
    let active = dashboard.get("/api/v1/skills")?.json()?;
    let ui_issues: Vec<Value> = catalog["skills"]
        .as_array()
        .ok_or("Catalog rows")?
        .iter()
        .filter_map(|row| row["validation_issues"].as_array())
        .flatten()
        .cloned()
        .collect();
    let expected = BTreeSet::from([
        ("MISSING_SKILL_MD", "warning"),
        ("RESOURCE_MISSING_REF", "warning"),
    ]);

    // Assert
    assert_eq!(index["indexed_skills"], 1);
    assert_eq!(index["issue_count"], 2);
    assert_eq!(
        issue_codes(index["issues"].as_array().ok_or("Index issues")?.iter()),
        expected
    );
    assert_eq!(index["issues"], validation["issues"]);
    assert_eq!(issue_codes(ui_issues.iter()), expected);
    assert_eq!(active["skills"].as_array().map(Vec::len), Some(1));
    assert_eq!(active["skills"][0]["skill_id"], "valid-skill");
    Ok(())
}
