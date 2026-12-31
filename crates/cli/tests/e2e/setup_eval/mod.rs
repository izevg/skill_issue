mod live_eval;
mod live_parity;
mod replay_validity;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
};

use serde_json::{Value, json};

use super::support::{Sandbox, TestResult, json_response};

fn guard(sandbox: &Sandbox, commands: &[&str]) -> TestResult<(Output, Output)> {
    let mut args = commands.to_vec();
    args.extend(["--plan", "--json"]);
    let plan = sandbox.run(&args)?;
    let values = json_response(&plan)?;
    let mut args = commands.to_vec();
    args.extend([
        "--apply",
        "--plan-id",
        values["plan_id"].as_str().ok_or("setup plan ID")?,
        "--expect-sha256",
        values["pre_image_sha256"]
            .as_str()
            .ok_or("setup pre-image")?,
        "--confirm-maintenance",
        "--json",
    ]);
    let apply = sandbox.run(&args)?;
    Ok((plan, apply))
}

#[test]
fn setup_and_uninstall_preserve_existing_antigravity_hook_ownership() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let original =
        json!({"hookah":{"PreInvocation":[{"type":"command","command":"hookah hook agy"}]}});
    let path = sandbox.write("worktree/.agents/hooks.json", original.to_string())?;

    // Act
    let (plan, setup) = guard(&sandbox, &["setup", "antigravity"])?;
    let installed: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let (_, removed) = guard(&sandbox, &["uninstall", "antigravity"])?;
    let restored: Value = serde_json::from_slice(&fs::read(path)?)?;

    // Assert
    assert!(plan.status.success());
    assert_eq!(json_response(&setup)?["applied"], true);
    assert_eq!(installed["hookah"], original["hookah"]);
    assert_eq!(
        installed["skill-issue"]["PreInvocation"][0]["command"],
        "skill-issue hook antigravity"
    );
    assert_eq!(json_response(&removed)?["applied"], true);
    assert_eq!(restored, original);
    Ok(())
}

#[test]
fn codex_setup_is_detectable_and_idempotent() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let (_, applied) = guard(&sandbox, &["setup", "codex"])?;

    // Act
    let detect = sandbox.run(&["setup", "codex", "--detect", "--json"])?;
    let second = sandbox.run(&["setup", "codex", "--plan", "--json"])?;
    let found = json_response(&detect)?;
    let plan = json_response(&second)?;

    // Assert
    assert_eq!(json_response(&applied)?["applied"], true);
    assert_eq!(found["harnesses"][0]["harness"], "codex");
    assert_eq!(plan["changes"], json!([]));
    Ok(())
}

#[test]
fn exports_and_companion_installers_use_the_real_bundles() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let orca = sandbox.path().join("orca");
    let vscode = sandbox.path().join("vscode");
    let editions = ["ui", "--install-vscode"];

    // Act
    let orca_export = sandbox.run(&[
        "plugin",
        "orca",
        "--out",
        orca.to_str().ok_or("export path")?,
    ])?;
    let vscode_export = sandbox.run(&[
        "plugin",
        "vscode",
        "--out",
        vscode.to_str().ok_or("export path")?,
    ])?;
    let t3 = sandbox.run(&["ui", "--install-t3"])?;
    let vscode_install = sandbox.run(&editions)?;
    let t3_config: Value = serde_json::from_slice(&fs::read(sandbox.project().join("t3.json"))?)?;
    let installed = json_response(&vscode_install)?;
    let extension = Path::new(
        installed["installed"]
            .as_str()
            .ok_or("VS Code installed path")?,
    );

    // Assert
    assert!(orca_export.status.success());
    assert!(vscode_export.status.success());
    assert!(t3.status.success());
    assert_eq!(t3_config["scripts"][0]["name"], "Skill Issue Dashboard");
    assert!(extension.join("package.json").is_file());
    Ok(())
}

#[test]
fn parity_smoke_evaluates_all_checked_in_cases() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/benchmarks/fixtures/parity-smoke-v1.jsonl"
    );

    // Act
    let result = sandbox.run(&[
        "eval",
        "parity",
        "--fixtures",
        fixture,
        "--offline-stub",
        "--cost-report-only",
    ])?;
    let report = json_response(&result)?;

    // Assert
    assert_eq!(result.status.code(), Some(0));
    assert_eq!(report["passed"], 34);
    assert_eq!(report["total"], 34);
    Ok(())
}

#[cfg(unix)]
fn replay_fixture(_sandbox: &Sandbox) -> TestResult<(PathBuf, u64)> {
    Ok((
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/benchmarks/fixtures/replay-v1.jsonl"
        )),
        23,
    ))
}

#[cfg(not(unix))]
fn replay_fixture(sandbox: &Sandbox) -> TestResult<(PathBuf, u64)> {
    // R16 exercises Unix symlink cycles/escapes (`fixture_symlink` is `#[cfg(unix)]` because
    // unprivileged Windows runners cannot create symlinks).
    let filtered = include_str!("../../../../../docs/benchmarks/fixtures/replay-v1.jsonl")
        .lines()
        .filter(|line| !line.contains("\"scenario_id\":\"R16\""))
        .collect::<Vec<_>>()
        .join("\n");
    Ok((sandbox.write("replay-non-unix.jsonl", filtered)?, 22))
}

#[test]
fn replay_evaluates_all_checked_in_scenarios() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let (fixture, expected) = replay_fixture(&sandbox)?;

    // Act
    let output = sandbox.run(&[
        "eval",
        "--cases",
        fixture.to_str().ok_or("fixture path")?,
        "--mode",
        "hybrid",
        "--offline",
    ])?;

    // Assert
    assert_eq!(
        output.status.code(),
        Some(0),
        "replay eval failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = json_response(&output)?;
    assert_eq!(report["passed"], expected);
    assert_eq!(report["total"], expected);
    Ok(())
}

#[test]
fn replay_runs_duplicate_suppression_through_the_runtime() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let canonical = include_str!("../../../../../docs/benchmarks/fixtures/replay-v1.jsonl");
    let row = canonical
        .lines()
        .find(|line| line.contains("\"scenario_id\":\"R07\""))
        .ok_or("duplicate replay fixture")?;
    let fixture = sandbox.write("replay.jsonl", row)?;

    // Act
    let result = sandbox.run(&[
        "eval",
        "--cases",
        fixture.to_str().ok_or("fixture path")?,
        "--mode",
        "hybrid",
        "--offline",
    ])?;
    let report = json_response(&result)?;

    // Assert
    let metrics = &report["cases"][0]["metrics"];
    let baseline = metrics["static_baseline_est"]
        .as_i64()
        .ok_or("replay static baseline")?;
    let frame = metrics["runtime_recommendations_est"]
        .as_i64()
        .ok_or("replay recommendation tokens")?;
    assert_eq!(result.status.code(), Some(0));
    assert_eq!(report["passed"], 1);
    assert_eq!(
        report["cases"][0]["events"][1]["duplicate_suppressed"],
        true
    );
    assert_eq!(report["cases"][0]["events"][1]["scorer_calls_delta"], 0);
    assert!(baseline > 0);
    assert_eq!(
        metrics["net_tokens_saved_est"].as_i64(),
        Some(baseline - frame)
    );
    Ok(())
}
