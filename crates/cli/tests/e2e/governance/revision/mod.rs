mod audit;
mod policy;
mod transfer;

use super::super::support::{Sandbox, TestResult, json_response};
use super::super::ui::Dashboard;
use serde_json::Value;

const CONFIG: &str = "config/skill-issue/config.toml";
const OVERLAY: &str = "config/skill-issue/aliases.toml";
const ENABLED: &str = "[aliases]\nenabled = true\n";
const DISABLED: &str = "[aliases]\nenabled = false\n";
const PLAN: &[&str] = &[
    "library",
    "aliases",
    "plan",
    "--namespace",
    "global",
    "--skill",
    "pdf-extract",
    "--alias",
    "frizzle",
    "--json",
];

fn run(sandbox: &Sandbox, args: &[&str]) -> TestResult<Value> {
    let out = sandbox.run(args)?;
    let data = json_response(&out)?;
    if !out.status.success() {
        return Err(format!("{args:?} failed: {data}").into());
    }
    Ok(data)
}

fn refresh(sandbox: &Sandbox) -> TestResult<Value> {
    run(sandbox, &["index", "refresh", "--json"])
}

fn audit(sandbox: &Sandbox) -> TestResult<Value> {
    run(sandbox, &["library", "audit", "--json"])
}

fn status(sandbox: &Sandbox) -> TestResult<Value> {
    run(sandbox, &["library", "aliases", "status", "--json"])
}

fn lookup(sandbox: &Sandbox, alias: &str) -> TestResult<Value> {
    Ok(run(sandbox, &["skills", "lookup", alias, "--offline", "--json"])?["results"].clone())
}

fn published() -> TestResult<Sandbox> {
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write(CONFIG, ENABLED)?;
    let plan = run(&sandbox, PLAN)?;
    sandbox.write(
        OVERLAY,
        plan["proposed_content"].as_str().ok_or("missing image")?,
    )?;
    refresh(&sandbox)?;
    Ok(sandbox)
}

fn confirmation(plan: &Value) -> TestResult<[&str; 6]> {
    Ok([
        "--plan-id",
        plan["plan_id"].as_str().ok_or("plan ID")?,
        "--expect-sha256",
        plan["pre_image_sha256"].as_str().ok_or("pre-image")?,
        "--confirm-maintenance",
        "--json",
    ])
}
