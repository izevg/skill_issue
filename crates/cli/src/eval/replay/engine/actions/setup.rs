use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use skill_issue_harness::HarnessId;
use skill_issue_setup::{
    Env, Program, Scope, apply_setup, apply_uninstall,
    io::{ApplyGuard, Plan},
    plan_setup, plan_uninstall,
};

use crate::output::Failure;

use super::super::super::super::fixtures::{field, verify};

pub(super) fn run(
    base: &Path,
    snapshots: &[Value],
    event: &Value,
    kind: &str,
) -> Result<Value, Failure> {
    let selected = resolve_snapshot(snapshots, event)?;
    let project = base.join(format!(
        "setup-{}-{}",
        selected.harness.as_str(),
        selected.format
    ));
    let path = prepare_config(&project, &selected)?;
    let before = fs::read_to_string(&path)?;
    let env = Env {
        home: Some(base.into()),
        data_dir: Some(base.join("operator-data")),
        ..Env::default()
    };
    use_plan(&env, &project, selected.harness, kind)?;
    let after = fs::read_to_string(&path)?;
    let mut result = observations(selected.fixture, selected.format, &after)?;
    if before == after && kind == "setup" {
        result["setup_idempotent_bytes_equal_seq"] =
            json!(event["seq"].as_u64().unwrap_or_default().saturating_sub(1));
    }
    Ok(result)
}

struct SetupSnapshot<'a> {
    harness: HarnessId,
    format: &'a str,
    fixture: &'a Value,
}

fn resolve_snapshot<'a>(
    snapshots: &'a [Value],
    event: &Value,
) -> Result<SetupSnapshot<'a>, Failure> {
    let slug = field(event, "harness")?;
    let harness = HarnessId::from_slug(slug).ok_or_else(invalid)?;
    let format = field(&event["payload"], "format")?;
    let snapshot = snapshots
        .iter()
        .find(|snapshot| snapshot["harness"] == slug && snapshot["format"] == format)
        .ok_or_else(invalid)?;
    Ok(SetupSnapshot {
        harness,
        format: field(snapshot, "format")?,
        fixture: snapshot,
    })
}

fn prepare_config(project: &Path, selected: &SetupSnapshot<'_>) -> Result<PathBuf, Failure> {
    let path = setup_path(project, selected.harness, selected.format)?;
    let original = field(selected.fixture, "raw_before")?;
    verify(original, &selected.fixture["raw_before_sha256"])?;
    if !path.try_exists()? {
        fs::create_dir_all(path.parent().ok_or_else(invalid)?)?;
        fs::write(&path, original)?;
    }
    Ok(path)
}

fn setup_path(project: &Path, harness: HarnessId, format: &str) -> Result<PathBuf, Failure> {
    let path = match (harness, format) {
        (HarnessId::Antigravity, "json") => ".agents/hooks.json",
        (HarnessId::Codex, "json") => ".codex/hooks.json",
        (HarnessId::Codex, "toml") => ".codex/config.toml",
        _ => return Err(invalid()),
    };
    Ok(project.join(path))
}

fn use_plan(env: &Env, project: &Path, harness: HarnessId, kind: &str) -> Result<(), Failure> {
    if kind == "setup" {
        let plan = plan_setup(
            env,
            project,
            harness,
            Scope::Project,
            &Program::new("skill-issue")?,
        )?;
        apply_setup(&plan, guard(&plan))?;
    } else {
        let plan = plan_uninstall(env, project, harness, Scope::Project, false)?;
        apply_uninstall(&plan, guard(&plan))?;
    }
    Ok(())
}

fn guard(plan: &Plan) -> ApplyGuard<'_> {
    ApplyGuard {
        plan_id: plan.plan_id(),
        expect_sha256: plan.pre_image_sha256(),
        confirm_maintenance: true,
    }
}

fn observations(snapshot: &Value, format: &str, after: &str) -> Result<Value, Failure> {
    let original = field(snapshot, "raw_before")?;
    let before = decode(original, format)?;
    let decoded = decode(after, format)?;
    let owned_command = field(snapshot, "owned_command")?;
    let (old, current) = hook_groups(snapshot, &before, &decoded);
    let is_owned = |group: &&Value| contains_command(group, owned_command);
    let count = current.iter().filter(is_owned).count();
    let third_party: Vec<_> = current.iter().filter(|group| !is_owned(group)).collect();
    let equal = old.iter().eq(third_party);
    let markers = snapshot["preserved_markers"]
        .as_array()
        .ok_or_else(invalid)?;
    let preserved = markers.iter().filter_map(Value::as_str).all(|marker| {
        original
            .lines()
            .filter(|line| line.contains(marker))
            .all(|line| after.lines().any(|other| line == other))
    });
    Ok(json!({
        "owned_registration_count":count,"third_party_handlers_unchanged":equal,
        "preserved_byte_ranges_equal_before":preserved,"decoded_structural_equal_before":before == decoded,
    }))
}

fn hook_groups(snapshot: &Value, before: &Value, after: &Value) -> (Vec<Value>, Vec<Value>) {
    if let Some(owner) = snapshot["owned_group"].as_str() {
        let existing = |doc: &Value| {
            doc.as_object()
                .into_iter()
                .flatten()
                .filter(|(key, _)| *key != owner)
                .map(|(key, value)| json!({key:value}))
                .collect::<Vec<_>>()
        };
        let old = existing(before);
        let mut current = existing(after);
        current.extend(
            after[owner]["PreInvocation"]
                .as_array()
                .into_iter()
                .flatten()
                .cloned(),
        );
        return (old, current);
    }
    let groups = |doc: &Value| {
        doc["hooks"]["UserPromptSubmit"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    (groups(before), groups(after))
}

fn contains_command(value: &Value, command: &str) -> bool {
    value["command"] == command
        || value["hooks"]
            .as_array()
            .is_some_and(|groups| groups.iter().any(|hook| hook["command"] == command))
}

fn decode(value: &str, format: &str) -> Result<Value, Failure> {
    if format == "toml" {
        return toml_edit::de::from_str(value).map_err(|_| invalid());
    }
    serde_json::from_str(value).map_err(|_| invalid())
}

fn invalid() -> Failure {
    Failure::usage("Replay setup snapshot cannot be applied")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::replay::engine::test_support::{TestResult, fixture, require};

    fn install(base: &Path) -> TestResult<Value> {
        let row = fixture("R15")?;
        let snapshots = row["harness_config_snapshots"]
            .as_array()
            .ok_or("Missing snapshots")?;
        require(run(base, snapshots, &row["events"][0], "setup"))
    }

    #[test]
    fn replay_setup_keeps_its_preimage_under_fixture_operator_data() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;

        // Act
        install(dir.path())?;
        let operations = fs::read_dir(dir.path().join("operator-data/backups/setup"))?
            .collect::<Result<Vec<_>, _>>()?;
        let manifests = operations
            .iter()
            .filter(|entry| entry.file_name() != "active")
            .map(|entry| -> TestResult<Value> {
                Ok(serde_json::from_slice(&fs::read(
                    entry.path().join("manifest.json"),
                )?)?)
            })
            .collect::<TestResult<Vec<_>>>()?;
        let selections = manifests
            .iter()
            .map(|row| &row["selection"])
            .collect::<Vec<_>>();

        // Assert
        assert_eq!(selections, [&json!("codex:project")]);
        Ok(())
    }

    #[test]
    fn a_changed_install_has_no_idempotence_marker() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;

        // Act
        let installed = install(dir.path())?;

        // Assert
        assert_eq!(installed["owned_registration_count"], 1);
        assert_eq!(installed["setup_idempotent_bytes_equal_seq"], Value::Null);
        Ok(())
    }

    #[test]
    fn replay_reports_a_changed_marker_even_when_the_config_decodes_identically() -> TestResult {
        // Arrange
        let snapshot = json!({
            "raw_before": "# Maintained by the user\nmode = 'safe'\n",
            "owned_command": "skill-issue hook codex",
            "preserved_markers": ["Maintained by the user"],
        });
        let after = "# Maintained by the installer\nmode = 'safe'\n";

        // Act
        let observed = require(observations(&snapshot, "toml", after))?;

        // Assert
        assert_eq!(observed["decoded_structural_equal_before"], true);
        assert_eq!(observed["preserved_byte_ranges_equal_before"], false);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn replay_setup_surfaces_unreadable_fixture_home_library() -> TestResult {
        // Arrange
        let dir = tempfile::tempdir()?;
        fs::create_dir_all(dir.path().join("setup-codex-toml/.codex/skills"))?;
        std::os::unix::fs::symlink(".agents", dir.path().join(".agents"))?;
        let row = fixture("R15")?;
        let snapshots = row["harness_config_snapshots"]
            .as_array()
            .ok_or("Missing snapshots")?;

        // Act
        let code = crate::eval::replay::engine::test_support::error_code(run(
            dir.path(),
            snapshots,
            &row["events"][0],
            "setup",
        ));

        // Assert
        assert_eq!(code, "INTERNAL_ERROR");
        Ok(())
    }
}
