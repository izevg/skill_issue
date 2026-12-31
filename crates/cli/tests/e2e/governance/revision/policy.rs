use super::{
    CONFIG, DISABLED, ENABLED, OVERLAY, PLAN, Sandbox, TestResult, audit, confirmation,
    json_response, lookup, published, refresh, run, status,
};
use serde_json::json;
use std::{fs, os::unix::fs::symlink};

#[test]
fn fresh_lookup_honors_opt_out_before_manual_refresh() -> TestResult {
    let sandbox = published()?;
    let before = lookup(&sandbox, "frizzle")?;
    sandbox.write(CONFIG, DISABLED)?;

    let hits = lookup(&sandbox, "frizzle")?;
    let report = audit(&sandbox)?;
    let original = lookup(&sandbox, "pdf")?;

    assert_eq!(before[0]["skill_id"], "pdf-extract");
    assert_eq!(hits, json!([]));
    assert_eq!(original[0]["skill_id"], "pdf-extract");
    assert_eq!(report["overlay"]["enabled"], false);
    assert_eq!(
        report["overlay"]["alias_set_digest"],
        report["alias_set_digest"]
    );
    assert_eq!(
        report["facets"]["skills"][0]["effective_aliases"],
        json!([])
    );
    Ok(())
}

#[test]
fn default_off_skips_overlay_validation_inside_versioned_config_dir() -> TestResult {
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write("config/.git", "gitdir: elsewhere")?;

    let indexed = refresh(&sandbox)?;
    let report = audit(&sandbox)?;

    assert_eq!(indexed["indexed_skills"], 1);
    assert_eq!(report["overlay"]["enabled"], false);
    Ok(())
}

#[test]
fn disabled_reads_ignore_cache_link_but_edits_still_refuse_it() -> TestResult {
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write(CONFIG, DISABLED)?;
    let target = sandbox.write("cache/skill-issue/ignored.toml", "not toml")?;
    symlink(&target, sandbox.path().join(OVERLAY))?;

    let indexed = refresh(&sandbox)?;
    let report = audit(&sandbox)?;
    let live = status(&sandbox)?;
    let edit = sandbox.run(PLAN)?;

    assert_eq!(indexed["active_aliases"], 0);
    assert_eq!(report["overlay"]["enabled"], false);
    assert_eq!(live["enabled"], false);
    assert_eq!(edit.status.code(), Some(2));
    Ok(())
}

#[test]
fn overlay_link_introduced_before_apply_preserves_link_and_referent() -> TestResult {
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write(CONFIG, ENABLED)?;
    let path = sandbox.write(OVERLAY, "schema_version = 1\n")?;
    let plan = run(&sandbox, PLAN)?;
    let target = sandbox.path().join("original.toml");
    fs::rename(&path, &target)?;
    symlink(&target, &path)?;
    let mut apply = PLAN[..PLAN.len() - 1].to_vec();
    apply[2] = "apply";
    apply.extend(confirmation(&plan)?);

    let planned = sandbox.run(PLAN)?;
    let applied = sandbox.run(&apply)?;
    let link = fs::read_link(&path);
    let bytes = fs::read_to_string(&target)?;

    assert_eq!(planned.status.code(), Some(2));
    assert_eq!(applied.status.code(), Some(2));
    assert_eq!(link?, target);
    assert_eq!(bytes, "schema_version = 1\n");
    Ok(())
}

#[test]
fn changed_policy_rejects_upsert_without_creating_overlay() -> TestResult {
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write(CONFIG, ENABLED)?;
    let plan = run(&sandbox, PLAN)?;
    sandbox.write(CONFIG, DISABLED)?;
    let mut apply = PLAN[..PLAN.len() - 1].to_vec();
    apply[2] = "apply";
    apply.extend(confirmation(&plan)?);

    verify_policy_refusal(&sandbox, &apply)
}

#[test]
fn policy_change_invalidates_even_empty_import_plan() -> TestResult {
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write(CONFIG, ENABLED)?;
    sandbox.write("empty.toml", "schema_version = 1\n")?;
    let args = ["library", "aliases", "import", "--file", "../empty.toml"];
    let plan = run(&sandbox, &[args.as_slice(), &["--plan", "--json"]].concat())?;
    sandbox.write(CONFIG, DISABLED)?;
    let apply = [args.as_slice(), &["--apply"], &confirmation(&plan)?].concat();

    verify_policy_refusal(&sandbox, &apply)
}

fn verify_policy_refusal(sandbox: &Sandbox, apply: &[&str]) -> TestResult {
    let result = sandbox.run(apply)?;
    let error = json_response(&result)?;
    let exists = sandbox.path().join(OVERLAY).try_exists()?;

    assert_eq!(result.status.code(), Some(2));
    assert_eq!(error["error"]["code"], "INVALID_ARGS");
    assert!(!exists);
    Ok(())
}

#[test]
fn disabled_import_previews_exact_publication() -> TestResult {
    let sandbox = published()?;
    sandbox.write(CONFIG, DISABLED)?;
    let args = [
        "library",
        "aliases",
        "import",
        "--file",
        "../config/skill-issue/aliases.toml",
    ];

    let plan = run(&sandbox, &[args.as_slice(), &["--plan", "--json"]].concat())?;
    let applied = run(
        &sandbox,
        &[args.as_slice(), &["--apply"], &confirmation(&plan)?].concat(),
    )?;

    assert_eq!(plan["active_count"], 0);
    assert_eq!(plan["active_count"], applied["active_count"]);
    assert_eq!(plan["alias_set_digest"], applied["alias_set_digest"]);
    assert_eq!(plan["quarantined"], applied["quarantined"]);
    Ok(())
}
