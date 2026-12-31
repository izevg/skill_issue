use serde_json::{Value, json};
use skill_issue_harness::{HarnessId, ORCA_PLUGIN_FILES, VSCODE_EXTENSION_FILES};
use skill_issue_setup::{
    Editor, Env, Program, Scope, SetupError, apply_library_isolate, apply_setup, apply_uninstall,
    detect, export_orca_plugin, install_bundle_files, install_editor_extension, install_t3,
    io::{ApplyGuard, DetectedFile, Plan},
    plan_library_isolate, plan_setup, plan_uninstall, print_t3_json, restore_library_isolate,
};

use crate::{
    VERSION,
    args::{Guard, Library, Plugin, Setup, Ui, Uninstall},
    output::{Failure, ResultOutput},
    runtime::{Local, current_project},
};

#[cfg(test)]
#[path = "tests/maintenance.rs"]
mod tests;

type Apply = fn(&Plan, ApplyGuard<'_>) -> skill_issue_setup::Result<()>;

fn setup_env() -> Result<Env, Failure> {
    Local::discover()?.setup_env()
}

fn plan_json(plan: &Plan) -> Value {
    let changes: Vec<_> = plan
        .changes()
        .map(|change| {
            json!({
                "path": change.path(), "pre_image_sha256": change.pre_image_sha256(),
                "post_image_sha256": change.post_image_sha256(), "diff": change.unified_diff(),
            })
        })
        .collect();
    json!({
        "plan_id": plan.plan_id(), "operation": plan.operation(),
        "pre_image_sha256": plan.pre_image_sha256(),
        "changes": changes, "divergent_skill_roots": plan.divergent_skill_roots(),
    })
}

fn apply_plan(plan: &Plan, guard: &Guard, apply: Apply) -> Result<Value, Failure> {
    let mut report = plan_json(plan);
    if guard.plan || guard.dry_run {
        report["applied"] = json!(false);
        return Ok(report);
    }
    if plan.changes().len() == 0 && !guard.apply {
        report["applied"] = json!(false);
        return Ok(report);
    }
    let result = apply(
        plan,
        ApplyGuard {
            plan_id: guard.plan_id.as_deref().unwrap_or_default(),
            expect_sha256: guard.expect_sha256.as_deref().unwrap_or_default(),
            confirm_maintenance: guard.apply && guard.confirm_maintenance,
        },
    );
    if let Err(error) = result {
        let mut failure = Failure::from(error);
        failure.envelope["error"]["details"] = report;
        return Err(failure);
    }
    report["applied"] = json!(true);
    Ok(report)
}

fn detection_files(files: &[DetectedFile]) -> Vec<Value> {
    files
        .iter()
        .map(|file| {
            json!({
                "path": file.path, "exists": file.exists, "configured": file.configured,
                "diagnostic": file.diagnostic,
            })
        })
        .collect()
}

fn detected(harness: Option<HarnessId>) -> Result<ResultOutput, Failure> {
    let result = detect(&setup_env()?, &current_project()?)?;
    let rows: Vec<_> = result.into_iter()
        .filter(|entry| harness.is_none_or(|id| id == entry.harness))
        .map(|entry| json!({
            "harness": entry.harness.as_str(),
            "project": detection_files(&entry.project), "user": detection_files(&entry.user),
            "project_diagnostic": entry.project_diagnostic, "user_diagnostic": entry.user_diagnostic,
            "divergent_skill_roots": entry.divergent_skill_roots,
        })).collect();
    Ok(json!({"schema_version":"1","harnesses":rows}).into())
}

pub(super) fn setup(args: Setup) -> Result<ResultOutput, Failure> {
    if args.detect {
        return detected(args.harness);
    }
    let id = args
        .harness
        .ok_or_else(|| Failure::usage("Specify a harness"))?;
    let scope = args
        .scope
        .map_or_else(|| Scope::default_for(id), Scope::from);
    let program = Program::new(args.command.unwrap_or_else(|| "skill-issue".into()))?;
    let plan = plan_setup(&setup_env()?, &current_project()?, id, scope, &program)?;
    finish(&plan, &args.guard, apply_setup)
}

fn finish(plan: &Plan, guard: &Guard, apply: Apply) -> Result<ResultOutput, Failure> {
    let mut report = apply_plan(plan, guard, apply)?;
    report["schema_version"] = json!("1");
    Ok(report.into())
}

pub(super) fn uninstall(args: Uninstall) -> Result<ResultOutput, Failure> {
    uninstall_in(args, &setup_env()?, &current_project()?)
}

fn uninstall_in(
    args: Uninstall,
    env: &Env,
    project: &std::path::Path,
) -> Result<ResultOutput, Failure> {
    let plan = |id| {
        let scope = args
            .scope
            .map_or_else(|| Scope::default_for(id), Scope::from);
        plan_uninstall(env, project, id, scope, args.force)
    };
    if let Some(id) = args.harness {
        return finish(&plan(id)?, &args.guard, apply_uninstall);
    }
    let plans = skill_issue_harness::ALL_HARNESSES
        .into_iter()
        .map(plan)
        .collect::<Result<Vec<_>, SetupError>>()?;
    let plans: Vec<_> = plans
        .iter()
        .filter(|plan| plan.changes().len() != 0)
        .collect();
    if args.guard.apply {
        return apply_selected_uninstall(&plans, &args.guard);
    }
    match plans.as_slice() {
        [plan] => finish(plan, &args.guard, apply_uninstall),
        _ => uninstall_plans(&plans, &args.guard),
    }
}

fn apply_selected_uninstall(plans: &[&Plan], guard: &Guard) -> Result<ResultOutput, Failure> {
    let selected = plans
        .iter()
        .find(|plan| Some(plan.plan_id()) == guard.plan_id.as_deref())
        .ok_or(SetupError::PlanMismatch)?;
    finish(selected, guard, apply_uninstall)
}

fn uninstall_plans(plans: &[&Plan], guard: &Guard) -> Result<ResultOutput, Failure> {
    let reports: Vec<_> = plans.iter().map(|plan| plan_json(plan)).collect();
    if plans.is_empty() || guard.plan || guard.dry_run {
        return Ok(json!({"schema_version":"1","plans":reports,"applied":false}).into());
    }
    let mut failure = Failure::from(SetupError::GuardRequired);
    failure.envelope["error"]["details"] = json!({"plans":reports});
    Err(failure)
}

pub(super) fn library(action: Library) -> Result<ResultOutput, Failure> {
    match action {
        Library::Audit { project_root, .. } => super::governance::audit(project_root),
        Library::Aliases { action } => super::governance::aliases(action),
        Library::Isolate {
            harness,
            scope,
            guard,
        } => {
            let env = setup_env()?;
            let project = current_project()?;
            let scope = scope.map_or_else(|| Scope::default_for(harness), Scope::from);
            let plan = plan_library_isolate(&env, &project, harness, scope)?;
            finish(&plan, &guard, apply_library_isolate)
        }
        Library::Restore {
            backup_id,
            confirm_maintenance,
        } => {
            let env = setup_env()?;
            let project = current_project()?;
            restore_library_isolate(&env, &project, &backup_id, confirm_maintenance)?;
            Ok(json!({"schema_version":"1","restored":true,"backup_id":backup_id}).into())
        }
    }
}

pub(super) fn plugin(target: Plugin) -> Result<ResultOutput, Failure> {
    let out = match target {
        Plugin::Orca { out } => {
            export_orca_plugin(&out, ORCA_PLUGIN_FILES)?;
            out
        }
        Plugin::Vscode { out } => {
            install_bundle_files(&out, VSCODE_EXTENSION_FILES)?;
            out
        }
    };
    Ok(json!({"schema_version":"1","output_directory":out}).into())
}

pub(crate) fn ui_installer(args: &Ui) -> Result<Option<ResultOutput>, Failure> {
    ui_installer_with_env(args, setup_env)
}

fn ui_installer_with_env(
    args: &Ui,
    env: impl FnOnce() -> Result<Env, Failure>,
) -> Result<Option<ResultOutput>, Failure> {
    if args.print_t3_json {
        return Ok(Some(ResultOutput::Text(format!(
            "{}\n",
            print_t3_json(args.port)?
        ))));
    }
    if args.install_t3 {
        install_t3(&env()?, &current_project()?, args.port)?;
        return Ok(Some(json!({"schema_version":"1","installed":"t3"}).into()));
    }
    let editor = match (args.install_vscode, args.install_cursor) {
        (true, _) => Editor::VSCode,
        (_, true) => Editor::Cursor,
        _ => return Ok(None),
    };
    let out = install_editor_extension(&env()?, editor, VERSION, VSCODE_EXTENSION_FILES)?;
    Ok(Some(json!({"schema_version":"1","installed":out}).into()))
}
