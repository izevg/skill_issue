use std::fs;
use std::path::PathBuf;

use serde_json::json;
use skill_issue_setup::{HarnessId, Scope, apply_library_isolate, plan_library_isolate};

use crate::TestResult;
use crate::fixture::{Sandbox, guard, read_json};

fn first_active_receipt(sandbox: &Sandbox) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let active = sandbox.path("data/backups/setup/active");
    let entry = fs::read_dir(&active)?
        .next()
        .ok_or("expected active provenance receipt")??;
    Ok(entry.path())
}

#[test]
fn library_isolate_plans_and_hides_multiple_native_skills() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let alpha = sandbox.write("project/.claude/skills/alpha/SKILL.md", "# alpha\n")?;
    let beta = sandbox.write("project/.claude/skills/beta/SKILL.md", "# beta\n")?;

    // Act
    let plan = plan_library_isolate(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Claude,
        Scope::Project,
    )?;
    apply_library_isolate(&plan, guard(&plan))?;

    // Assert
    assert_eq!(plan.changes().len(), 4);
    assert!(!alpha.exists());
    assert!(!beta.exists());
    assert!(
        alpha
            .with_file_name(".skill-issue-isolated-SKILL.md")
            .is_file()
    );
    assert!(
        beta.with_file_name(".skill-issue-isolated-SKILL.md")
            .is_file()
    );
    Ok(())
}

#[test]
fn uninstall_never_prunes_unrelated_directories_listed_in_provenance() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.install(HarnessId::Claude)?;
    let unrelated = sandbox.path("unrelated-empty-dir");
    fs::create_dir(&unrelated)?;
    let receipt = first_active_receipt(&sandbox)?;
    let mut record = read_json(&receipt)?;
    let target = sandbox.path("project/.claude/settings.json");
    record["created_dirs"] = json!([unrelated, target]);
    fs::write(&receipt, serde_json::to_vec(&record)?)?;

    // Act
    sandbox.uninstall(HarnessId::Claude, false)?;

    // Assert
    assert!(unrelated.is_dir());
    Ok(())
}
