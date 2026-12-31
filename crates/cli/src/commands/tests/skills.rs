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

#[test]
fn guarded_repair_rejects_a_malformed_overlay_before_creating_a_backup() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let local = crate::runtime::test_local(temp.path());
    fs::write(&local.paths.config_file, "[aliases]\nenabled = true\n")?;
    let skill_dir = local.paths.global_skill_root.join("skills/review");
    fs::create_dir_all(&skill_dir)?;
    let skill = skill_dir.join("SKILL.md");
    let original =
        "---\nname: review\ndescription: Review merge requests.\nkeywords: [review]\n---\n";
    fs::write(&skill, original)?;
    let runtime = checked(Runtime::open(local))?;
    let keywords = Some(vec!["review".into(), "merge".into()]);
    let plan_args = Repair::plan_for("global".into(), "review".into(), keywords.clone());
    let plan = checked(repair(&runtime, plan_args))?;
    let mut args = Repair::plan_for("global".into(), "review".into(), keywords);
    args.plan = false;
    args.apply = true;
    args.confirm_maintenance = true;
    args.plan_id = plan["plan_id"].as_str().map(str::to_owned);
    args.expect_sha256 = plan["pre_image_sha256"].as_str().map(str::to_owned);
    fs::write(&runtime.local.paths.aliases_file, "schema_version = [")?;

    // Act
    let failure = repair(&runtime, args)
        .err()
        .ok_or("Expected alias overlay validation to fail")?;
    let contents = fs::read_to_string(skill)?;
    let backed_up = runtime
        .local
        .paths
        .backups_dir
        .join("repair")
        .try_exists()?;

    // Assert
    assert_eq!(failure.envelope["error"]["code"], "INVALID_ARGS");
    assert_eq!(failure.envelope["error"]["details"], json!({}));
    assert_eq!(contents, original);
    assert!(!backed_up);
    Ok(())
}
