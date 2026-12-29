use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};
use skill_issue_setup::{
    HarnessId, Scope, SetupError, apply_library_isolate, plan_library_isolate,
    restore_library_isolate,
};

use super::super::super::fixture::{Sandbox, guard, read_json};
use super::super::super::{TestResult, TestResultValue};

struct Isolated {
    sandbox: Sandbox,
    backup_id: String,
    manifest: PathBuf,
}

impl Isolated {
    fn new(sandbox: Sandbox, harness: HarnessId, scope: Scope) -> TestResultValue<Self> {
        let plan = plan_library_isolate(&sandbox.env, &sandbox.project, harness, scope)?;
        apply_library_isolate(&plan, guard(&plan))?;
        let manifest = sandbox.manifest(&plan);
        Ok(Self {
            sandbox,
            backup_id: plan.plan_id().into(),
            manifest,
        })
    }

    fn modify(&self, edit: impl FnOnce(&mut Value)) -> TestResult {
        let mut manifest = read_json(&self.manifest)?;
        edit(&mut manifest);
        fs::write(&self.manifest, serde_json::to_vec(&manifest)?)?;
        Ok(())
    }

    fn restore(&self, confirmed: bool) -> skill_issue_setup::Result<()> {
        restore_library_isolate(
            &self.sandbox.env,
            &self.sandbox.project,
            &self.backup_id,
            confirmed,
        )
    }
}

fn divergent_leaf() -> TestResultValue<Isolated> {
    let sandbox = Sandbox::new()?;
    sandbox.write(super::LEAF, super::SKILL)?;
    Isolated::new(sandbox, HarnessId::Claude, Scope::User)
}

fn refused_manifest(edit: impl FnOnce(&mut Value)) -> TestResult {
    // Arrange
    let isolated = divergent_leaf()?;
    isolated.modify(edit)?;

    // Act
    let result = isolated.restore(true);

    // Assert
    assert!(matches!(result, Err(SetupError::PlanMismatch)));
    assert!(!isolated.sandbox.path(super::LEAF).exists());
    assert_eq!(
        fs::read(isolated.sandbox.path(super::HIDDEN))?,
        super::SKILL
    );
    Ok(())
}

#[test]
fn restore_uses_each_leafs_distinct_indexed_backup() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let first = sandbox.write("project/.claude/skills/a/SKILL.md", "first")?;
    let second = sandbox.write("project/.claude/skills/b/SKILL.md", "second")?;
    let isolated = Isolated::new(sandbox, HarnessId::Claude, Scope::Project)?;

    // Act
    isolated.restore(true)?;
    let restored = [fs::read_to_string(first)?, fs::read_to_string(second)?];

    // Assert
    assert_eq!(restored, ["first", "second"]);
    Ok(())
}

#[test]
fn restore_refuses_a_non_isolation_manifest() -> TestResult {
    refused_manifest(|manifest| manifest["operation"] = json!("setup"))
}

#[test]
fn restore_refuses_an_empty_manifest() -> TestResult {
    refused_manifest(|manifest| manifest["files"] = json!([]))
}

#[test]
fn restore_refuses_an_unpaired_manifest_entry() -> TestResult {
    refused_manifest(|manifest| {
        let hidden = manifest["files"][0].clone();
        let leaf = manifest["files"][1].clone();
        manifest["files"] = json!([hidden.clone(), leaf, hidden]);
    })
}

#[test]
fn restore_refuses_a_leaf_with_a_different_filename() -> TestResult {
    // Arrange
    let isolated = divergent_leaf()?;
    let visible = dunce::canonicalize(isolated.sandbox.path("home/.claude/skills/native"))?
        .join("foreign.md");
    isolated.modify(|manifest| manifest["files"][1]["path"] = json!(visible))?;

    // Act
    let result = isolated.restore(true);

    // Assert
    assert!(matches!(result, Err(SetupError::PlanMismatch)));
    assert!(!visible.exists());
    Ok(())
}

#[test]
fn restore_refuses_hidden_entrypoint_in_a_different_directory() -> TestResult {
    // Arrange
    let isolated = divergent_leaf()?;
    let foreign = isolated
        .sandbox
        .write("project/.skill-issue-isolated-SKILL.md", super::SKILL)?;
    let foreign = dunce::canonicalize(foreign)?;
    isolated.modify(|manifest| manifest["files"][0]["path"] = json!(foreign))?;

    // Act
    let result = isolated.restore(true);

    // Assert
    assert!(matches!(result, Err(SetupError::PlanMismatch)));
    assert_eq!(fs::read(foreign)?, super::SKILL);
    Ok(())
}

#[test]
fn restore_refuses_mismatched_pair_hashes() -> TestResult {
    refused_manifest(|manifest| manifest["files"][1]["pre_image_sha256"] = json!("wrong"))
}

#[test]
fn restore_refuses_nonabsent_hidden_pre_image() -> TestResult {
    refused_manifest(|manifest| manifest["files"][0]["pre_image_sha256"] = json!("unrelated"))
}

#[test]
fn restore_refuses_nonabsent_visible_post_image() -> TestResult {
    refused_manifest(|manifest| manifest["files"][1]["post_image_sha256"] = json!("unrelated"))
}

fn point_manifest_to(isolated: &Isolated, directory: &std::path::Path) -> TestResult {
    isolated.modify(|manifest| {
        manifest["files"][0]["path"] = json!(directory.join(".skill-issue-isolated-SKILL.md"));
        manifest["files"][1]["path"] = json!(directory.join("SKILL.md"));
    })
}

#[test]
fn restore_refuses_a_well_formed_pair_outside_native_root() -> TestResult {
    // Arrange
    let isolated = divergent_leaf()?;
    let foreign = isolated.sandbox.write(
        "project/foreign/.skill-issue-isolated-SKILL.md",
        super::SKILL,
    )?;
    let root = dunce::canonicalize(isolated.sandbox.path("project/foreign"))?;
    point_manifest_to(&isolated, &root)?;

    // Act
    let result = isolated.restore(true);

    // Assert
    assert!(matches!(result, Err(SetupError::PlanMismatch)));
    assert_eq!(fs::read(foreign)?, super::SKILL);
    assert!(!root.join("SKILL.md").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn restore_refuses_a_pair_below_a_symlinked_leaf_directory() -> TestResult {
    // Arrange
    let isolated = divergent_leaf()?;
    let root = dunce::canonicalize(isolated.sandbox.path("home/.claude/skills"))?;
    let alias = root.join("alias");
    std::os::unix::fs::symlink(root.join("native"), &alias)?;
    point_manifest_to(&isolated, &alias)?;

    // Act
    let result = isolated.restore(true);

    // Assert
    assert!(matches!(result, Err(SetupError::PlanMismatch)));
    assert!(!alias.join("SKILL.md").exists());
    Ok(())
}

#[test]
fn restore_never_treats_the_unified_library_as_a_native_root() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write("hermes/skills/native/SKILL.md", super::SKILL)?;
    let mut isolated = Isolated::new(sandbox, HarnessId::Hermes, Scope::User)?;
    let foreign = isolated.sandbox.write(
        "home/.agents/skills/native/.skill-issue-isolated-SKILL.md",
        super::SKILL,
    )?;
    let unified = dunce::canonicalize(isolated.sandbox.path("home/.agents"))?;
    point_manifest_to(&isolated, &unified.join("skills/native"))?;
    isolated.sandbox.env.hermes_home = Some(unified.clone());

    // Act
    let result = isolated.restore(true);

    // Assert
    assert!(matches!(result, Err(SetupError::PlanMismatch)));
    assert!(!unified.join("skills/native/SKILL.md").exists());
    assert_eq!(fs::read(foreign)?, super::SKILL);
    Ok(())
}

#[test]
fn restore_requires_maintenance_confirmation() -> TestResult {
    // Arrange
    let isolated = divergent_leaf()?;

    // Act
    let result = isolated.restore(false);

    // Assert
    assert!(matches!(result, Err(SetupError::GuardRequired)));
    assert!(!isolated.sandbox.path(super::LEAF).exists());
    Ok(())
}
