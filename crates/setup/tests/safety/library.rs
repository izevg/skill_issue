use std::fs;

use skill_issue_setup::{
    HarnessId, Scope, SetupError, apply_library_isolate, detect, plan_library_isolate,
    restore_library_isolate,
};

use super::super::TestResult;
use super::super::fixture::{Sandbox, guard, read_json};

const LEAF: &str = "home/.claude/skills/native/SKILL.md";
const HIDDEN: &str = "home/.claude/skills/native/.skill-issue-isolated-SKILL.md";
const SKILL: &[u8] = b"---\r\nname: native\r\n---\r\nKeep exact bytes.";

#[test]
fn isolation_and_restore_record_exact_bytes_without_touching_the_unified_library() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let leaf = sandbox.write(LEAF, SKILL)?;
    let canonical = sandbox.write("home/.agents/skills/native/SKILL.md", "Canonical copy")?;
    let asset = sandbox.write(
        "home/.claude/skills/native/references/note.txt",
        "Reference",
    )?;
    let plan = plan_library_isolate(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Claude,
        Scope::User,
    )?;

    // Act
    let detected = detect(&sandbox.env, &sandbox.project)?;
    apply_library_isolate(&plan, guard(&plan))?;
    let hidden = fs::read(sandbox.path(HIDDEN))?;
    let was_hidden = !leaf.exists();
    let manifest = read_json(&sandbox.manifest(&plan))?;
    restore_library_isolate(&sandbox.env, &sandbox.project, plan.plan_id(), true)?;

    // Assert
    assert!(
        detected
            .iter()
            .any(|entry| entry.harness == HarnessId::Claude
                && entry.divergent_skill_roots == [sandbox.path("home/.claude/skills")])
    );
    assert!(was_hidden);
    assert_eq!(hidden, SKILL);
    assert_eq!(
        manifest["files"][1]["pre_image_sha256"],
        manifest["files"][0]["post_image_sha256"]
    );
    assert_eq!(manifest["files"][1]["post_image_sha256"], "absent");
    assert_eq!(fs::read(leaf)?, SKILL);
    assert_eq!(fs::read_to_string(canonical)?, "Canonical copy");
    assert_eq!(fs::read_to_string(asset)?, "Reference");
    assert!(!sandbox.path(HIDDEN).exists());
    Ok(())
}

#[test]
fn isolation_restore_refuses_a_changed_hidden_leaf() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let leaf = sandbox.write(LEAF, SKILL)?;
    let plan = plan_library_isolate(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Claude,
        Scope::User,
    )?;
    apply_library_isolate(&plan, guard(&plan))?;
    let hidden = sandbox.write(HIDDEN, "Foreign modification")?;

    // Act
    let result = restore_library_isolate(&sandbox.env, &sandbox.project, plan.plan_id(), true);

    // Assert
    assert!(matches!(result, Err(SetupError::PreImage { .. })));
    assert!(!leaf.exists());
    assert_eq!(fs::read_to_string(hidden)?, "Foreign modification");
    Ok(())
}
mod manifest;
