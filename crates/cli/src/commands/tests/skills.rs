use std::fs;

use super::*;
use crate::commands::tests::{TestResult, checked, runtime};

#[test]
fn a_valid_skill_needs_no_repair_plan() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let runtime = runtime(temp.path())?;
    let dir = runtime.local.paths.global_skill_root.join("skills/review");
    fs::create_dir_all(&dir)?;
    let body = "---\nname: review\ndescription: Review merge requests.\nkeywords: [review]\n---\n\n# Review\n";
    fs::write(dir.join("SKILL.md"), body)?;
    let args = Repair::plan_for("global".into(), "review".into(), None);

    // Act
    let report = checked(repair(&runtime, args))?;

    // Assert
    assert_eq!(
        report,
        json!({"schema_version":"1","status":"no_repair_needed"})
    );
    Ok(())
}
