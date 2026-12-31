use std::path::PathBuf;

use skill_issue_setup::{HarnessId, Program, Scope, plan_setup, plan_uninstall};

use crate::fixture::Sandbox;
use crate::{TestResult, TestResultValue};

fn single_user_setup_path(sandbox: &Sandbox, harness: HarnessId) -> TestResultValue<PathBuf> {
    let plan = plan_setup(
        &sandbox.env,
        &sandbox.project,
        harness,
        Scope::User,
        &Program::default(),
    )?;
    let mut paths = plan.changes().map(|change| change.path().to_path_buf());
    let first = paths.next().ok_or("expected planned user file")?;
    assert_eq!(paths.next(), None);
    Ok(first)
}

fn project_divergent_root(
    sandbox: &Sandbox,
    harness: HarnessId,
    skill_path: &str,
) -> TestResultValue<Vec<PathBuf>> {
    sandbox.write(skill_path, "# demo skill\n")?;
    let plan = plan_setup(
        &sandbox.env,
        &sandbox.project,
        harness,
        Scope::Project,
        &Program::default(),
    )?;
    Ok(plan.divergent_skill_roots().to_vec())
}

#[test]
fn user_scope_setup_plans_exact_hook_and_plugin_paths() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;

    // Act
    let antigravity = single_user_setup_path(&sandbox, HarnessId::Antigravity)?;
    let claude = single_user_setup_path(&sandbox, HarnessId::Claude)?;
    let cursor = single_user_setup_path(&sandbox, HarnessId::Cursor)?;
    let qoder = single_user_setup_path(&sandbox, HarnessId::Qoder)?;
    let zcode = single_user_setup_path(&sandbox, HarnessId::ZCode)?;
    let opencode = single_user_setup_path(&sandbox, HarnessId::Opencode)?;
    let pi = single_user_setup_path(&sandbox, HarnessId::Pi)?;

    // Assert
    assert!(antigravity.ends_with(".gemini/config/hooks.json"));
    assert!(claude.ends_with(".claude/settings.json"));
    assert!(cursor.ends_with(".cursor/hooks.json"));
    assert!(qoder.ends_with(".qoder/settings.json"));
    assert!(zcode.ends_with(".zcode/cli/config.json"));
    assert!(opencode.ends_with("opencode/plugins/skill-issue.ts"));
    assert!(pi.ends_with("pi/extensions/skill-issue.ts"));
    Ok(())
}

#[test]
fn project_zcode_uninstall_includes_both_standard_and_alternate_configs() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let hook = r#"{"hooks":{"enabled":true,"events":{"SessionStart":[{"hooks":[{"type":"process","command":"skill-issue","args":["hook","zcode"],"timeoutMs":30000}]}]}}}"#;
    sandbox.write("project/.zcode/config.json", hook)?;
    sandbox.write("project/zcode.json", hook)?;

    // Act
    let plan = plan_uninstall(
        &sandbox.env,
        &sandbox.project,
        HarnessId::ZCode,
        Scope::Project,
        false,
    )?;
    let paths: Vec<_> = plan
        .changes()
        .map(|change| change.path().to_path_buf())
        .collect();

    // Assert
    assert_eq!(paths.len(), 2);
    assert!(
        paths
            .iter()
            .any(|path| path.ends_with(".zcode/config.json"))
    );
    assert!(paths.iter().any(|path| path.ends_with("zcode.json")));
    Ok(())
}

#[test]
fn project_setup_reports_divergent_native_skill_roots_per_harness() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;

    // Act
    let antigravity = project_divergent_root(
        &sandbox,
        HarnessId::Antigravity,
        "project/.gemini/skills/a/SKILL.md",
    )?;
    let cursor = project_divergent_root(
        &sandbox,
        HarnessId::Cursor,
        "project/.cursor/skills/a/SKILL.md",
    )?;
    let qoder = project_divergent_root(
        &sandbox,
        HarnessId::Qoder,
        "project/.qoder/skills/a/SKILL.md",
    )?;
    let zcode = project_divergent_root(
        &sandbox,
        HarnessId::ZCode,
        "project/.zcode/skills/a/SKILL.md",
    )?;
    let opencode = project_divergent_root(
        &sandbox,
        HarnessId::Opencode,
        "project/.opencode/skills/a/SKILL.md",
    )?;
    let pi = project_divergent_root(&sandbox, HarnessId::Pi, "project/.pi/skills/a/SKILL.md")?;

    // Assert
    assert!(
        antigravity
            .iter()
            .any(|root| root.ends_with(".gemini/skills"))
    );
    assert!(cursor.iter().any(|root| root.ends_with(".cursor/skills")));
    assert!(qoder.iter().any(|root| root.ends_with(".qoder/skills")));
    assert!(zcode.iter().any(|root| root.ends_with(".zcode/skills")));
    assert!(
        opencode
            .iter()
            .any(|root| root.ends_with(".opencode/skills"))
    );
    assert!(pi.iter().any(|root| root.ends_with(".pi/skills")));
    Ok(())
}

#[test]
fn codex_and_antigravity_user_setup_report_divergent_native_skills() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write("codex/skills/custom/SKILL.md", "# custom codex skill\n")?;
    sandbox.write(
        "home/.gemini/antigravity/skills/custom/SKILL.md",
        "# custom antigravity skill\n",
    )?;

    // Act
    let codex_plan = plan_setup(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Codex,
        Scope::User,
        &Program::default(),
    )?;
    let antigravity_plan = plan_setup(
        &sandbox.env,
        &sandbox.project,
        HarnessId::Antigravity,
        Scope::User,
        &Program::default(),
    )?;

    // Assert
    assert!(
        codex_plan
            .divergent_skill_roots()
            .iter()
            .any(|root| root.ends_with("codex/skills"))
    );
    assert!(
        antigravity_plan
            .divergent_skill_roots()
            .iter()
            .any(|root| root.ends_with(".gemini/antigravity/skills"))
    );
    Ok(())
}
