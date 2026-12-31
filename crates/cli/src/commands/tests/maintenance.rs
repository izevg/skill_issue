use std::{fs, path::Path};

use clap::Parser;

use super::*;
use crate::{
    args::{Cli, Command},
    commands::tests::{TestResult, checked, report, setup_env},
};

fn ui(flags: &[&str]) -> TestResult<Ui> {
    let cli = Cli::try_parse_from(
        ["skill-issue", "ui"]
            .into_iter()
            .chain(flags.iter().copied()),
    )?;
    match cli.command {
        Command::Ui(args) => Ok(args),
        _ => Err("Expected UI command".into()),
    }
}

fn uninstall_args(flags: &[&str]) -> TestResult<Uninstall> {
    let cli = Cli::try_parse_from(
        ["skill-issue", "uninstall", "--all"]
            .into_iter()
            .chain(flags.iter().copied()),
    )?;
    match cli.command {
        Command::Uninstall(args) => Ok(args),
        _ => Err("Expected uninstall command".into()),
    }
}

fn codex_setup(env: &Env, project: &Path) -> TestResult<Plan> {
    Ok(plan_setup(
        env,
        project,
        HarnessId::Codex,
        Scope::Project,
        &Program::new("skill-issue")?,
    )?)
}

fn install(plan: &Plan) -> skill_issue_setup::Result<()> {
    apply_setup(
        plan,
        ApplyGuard {
            plan_id: plan.plan_id(),
            expect_sha256: plan.pre_image_sha256(),
            confirm_maintenance: true,
        },
    )
}

fn printed_t3_action(output: Option<ResultOutput>) -> TestResult<Value> {
    match output {
        Some(ResultOutput::Text(text)) => Ok(serde_json::from_str(&text)?),
        _ => Err("Expected a printable T3 action".into()),
    }
}

#[test]
fn print_t3_returns_the_action_without_starting_a_server() -> TestResult {
    // Arrange
    let args = ui(&["--print-t3-json", "--port", "7139"])?;

    // Act
    let action = printed_t3_action(checked(ui_installer(&args))?)?;

    // Assert
    assert_eq!(
        action["scripts"][0]["command"],
        "skill-issue ui --port 7139"
    );
    assert_eq!(action["scripts"][0]["previewUrl"], "http://127.0.0.1:7139");
    Ok(())
}

#[test]
fn vscode_flag_installs_the_extension_without_starting_a_server() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let args = ui(&["--install-vscode"])?;
    let destination = dunce::canonicalize(temp.path())?.join("vscode-extensions");
    let env = Env {
        vscode_dir: Some(destination.clone()),
        ..setup_env(temp.path())
    };
    let manifest = VSCODE_EXTENSION_FILES
        .iter()
        .find(|(name, _)| *name == "package.json")
        .ok_or("Bundled package.json absent")?
        .1;

    // Act
    let output = checked(ui_installer_with_env(&args, || Ok(env)))?;
    let report = report(output.ok_or("Expected VS Code installation report")?)?;
    let contents = fs::read(destination.join(format!("izevg.skill-issue-{VERSION}/package.json")))?;

    // Assert
    assert_eq!(
        report["installed"]
            .as_str()
            .map(Path::new)
            .and_then(Path::parent),
        Some(destination.as_path())
    );
    assert_eq!(contents, manifest);
    Ok(())
}

#[test]
fn editor_install_flags_require_an_extensions_directory_or_home() -> TestResult {
    // Arrange
    let vscode = ui(&["--install-vscode"])?;
    let cursor = ui(&["--install-cursor"])?;

    // Act
    let codes = [vscode, cursor].map(|args| {
        ui_installer_with_env(&args, || Ok(Env::default()))
            .err()
            .map(|error| error.envelope["error"]["code"].clone())
    });

    // Assert
    assert_eq!(
        codes,
        [Some(json!("INTERNAL_ERROR")), Some(json!("INTERNAL_ERROR"))]
    );
    Ok(())
}

#[test]
fn empty_uninstall_without_confirmation_is_a_noop() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let env = setup_env(temp.path());
    let guard = uninstall_args(&[])?.guard;
    let plan = plan_uninstall(&env, temp.path(), HarnessId::Codex, Scope::Project, false)?;

    // Act
    let report = checked(apply_plan(&plan, &guard, apply_uninstall))?;

    // Assert
    assert_eq!(report["applied"], false);
    assert_eq!(report["changes"], json!([]));
    Ok(())
}

#[test]
fn a_nonempty_setup_plan_demands_confirmation() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let env = setup_env(temp.path());
    let plan = codex_setup(&env, temp.path())?;
    let guard = uninstall_args(&[
        "--apply",
        "--plan-id",
        plan.plan_id(),
        "--expect-sha256",
        plan.pre_image_sha256(),
    ])?
    .guard;

    // Act
    let error = apply_plan(&plan, &guard, apply_setup)
        .err()
        .ok_or("Expected setup guard")?;

    // Assert
    assert_eq!(error.envelope["error"]["code"], "GUARDED_WRITE_REQUIRED");
    assert_eq!(
        error.envelope["error"]["details"]["plan_id"],
        plan.plan_id()
    );
    Ok(())
}

#[test]
fn a_nonempty_setup_requires_explicit_apply() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let env = setup_env(temp.path());
    let plan = codex_setup(&env, temp.path())?;
    let guard = uninstall_args(&[])?.guard;

    // Act
    let error = apply_plan(&plan, &guard, apply_setup)
        .err()
        .ok_or("Expected an explicit apply requirement")?;

    // Assert
    assert_eq!(error.envelope["error"]["code"], "GUARDED_WRITE_REQUIRED");
    assert_eq!(
        error.envelope["error"]["details"]["plan_id"],
        plan.plan_id()
    );
    Ok(())
}

#[test]
fn a_single_installed_harness_yields_one_uninstall_plan() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let env = setup_env(temp.path());
    fs::create_dir_all(temp.path().join("home"))?;
    install(&codex_setup(&env, temp.path())?)?;

    // Act
    let output = checked(uninstall_in(
        uninstall_args(&["--plan"])?,
        &env,
        temp.path(),
    ))?;
    let value = report(output)?;

    // Assert
    assert_eq!(value["operation"], "uninstall");
    assert_eq!(value["applied"], false);
    assert_eq!(value["changes"].as_array().map(Vec::len), Some(2));
    Ok(())
}

#[test]
fn an_empty_uninstall_reports_no_plans() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let env = setup_env(temp.path());
    fs::create_dir_all(temp.path().join("home"))?;

    // Act
    let output = checked(uninstall_in(uninstall_args(&[])?, &env, temp.path()))?;
    let value = report(output)?;

    // Assert
    assert_eq!(
        value,
        json!({"schema_version":"1","plans":[],"applied":false})
    );
    Ok(())
}

#[test]
fn uninstall_all_dry_run_reports_multiple_installed_harness_plans() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let project = temp.path();
    let env = setup_env(project);
    fs::create_dir_all(project.join("home"))?;
    let antigravity = HarnessId::Antigravity;
    let scope = Scope::Project;
    install(&codex_setup(&env, project)?)?;
    install(&plan_setup(
        &env,
        project,
        antigravity,
        scope,
        &Program::new("skill-issue")?,
    )?)?;
    let codex_plan = plan_uninstall(&env, project, HarnessId::Codex, scope, false)?;
    let agy_plan = plan_uninstall(&env, project, antigravity, scope, false)?;
    let expected_ids = [Some(codex_plan.plan_id()), Some(agy_plan.plan_id())];
    let args = uninstall_args(&["--dry-run"])?;

    // Act
    let output = checked(uninstall_in(args, &env, project))?;
    let value = report(output)?;
    let plans = value["plans"]
        .as_array()
        .ok_or("Expected uninstall plans")?;
    let plan_ids: Vec<_> = plans.iter().map(|plan| plan["plan_id"].as_str()).collect();

    // Assert
    assert_eq!(value["schema_version"], "1");
    assert_eq!(value["applied"], false);
    assert_eq!(plan_ids, expected_ids);
    Ok(())
}

#[test]
fn confirmed_uninstall_applies_the_selected_plan() -> TestResult {
    // Arrange
    let temp = tempfile::tempdir()?;
    let env = setup_env(temp.path());
    install(&codex_setup(&env, temp.path())?)?;
    let plan = plan_uninstall(&env, temp.path(), HarnessId::Codex, Scope::Project, false)?;
    let guard = uninstall_args(&[
        "--apply",
        "--confirm-maintenance",
        "--plan-id",
        plan.plan_id(),
        "--expect-sha256",
        plan.pre_image_sha256(),
    ])?
    .guard;

    // Act
    let output = checked(apply_selected_uninstall(&[&plan], &guard))?;
    let value = report(output)?;

    // Assert
    assert_eq!(value["applied"], true);
    assert_eq!(value["plan_id"], plan.plan_id());
    Ok(())
}

#[test]
fn detected_file_projection_preserves_configuration_diagnostic() {
    // Arrange
    let files = [DetectedFile {
        path: "hooks.json".into(),
        exists: true,
        configured: false,
        diagnostic: Some("invalid host configuration".into()),
    }];

    // Act
    let report = detection_files(&files);

    // Assert
    assert_eq!(
        report,
        [json!({
            "path":"hooks.json",
            "exists":true,
            "configured":false,
            "diagnostic":"invalid host configuration",
        })]
    );
}
