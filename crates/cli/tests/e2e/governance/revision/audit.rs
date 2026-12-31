use super::{Dashboard, OVERLAY, Sandbox, TestResult, audit, published, refresh, run, status};
use serde_json::json;

fn private_quarantine(version: u32, fields: &str, reason: &str) -> TestResult {
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    let (private, _) = super::super::configure_foreign_project(&sandbox, Some("private-ns"))?;
    sandbox.write(OVERLAY, format!("schema_version = {version}\n[[entries]]\nnamespace = \"private-ns\"\nskill_id = \"private-tool\"\naliases = [\"privatealias\"]\n{fields}"))?;
    refresh(&sandbox)?;
    let dashboard = Dashboard::start(&sandbox)?;
    let local = dunce::canonicalize(sandbox.project())?;

    let cli = audit(&sandbox)?;
    let http = dashboard
        .get(&format!(
            "/api/v1/governance?project_root={}",
            local.display()
        ))?
        .json()?;
    let owner = run(
        &sandbox,
        &[
            "library",
            "audit",
            "--project-root",
            private.to_str().ok_or("private project")?,
            "--json",
        ],
    )?;

    assert_eq!(
        owner["overlay"]["quarantined"][0]["skill_id"],
        "private-tool"
    );
    assert_eq!(owner["overlay"]["quarantined"][0]["reason_code"], reason);
    assert_eq!(cli["overlay"]["quarantined"], json!([]));
    assert_eq!(cli["blockers"], json!([]));
    assert_eq!(http["overlay"]["quarantined"], json!([]));
    assert_eq!(http["blockers"], json!([]));
    Ok(())
}

#[test]
fn malformed_foreign_binding_only_appears_in_owning_project() -> TestResult {
    private_quarantine(1, "", "INVALID_TEXT_DIGEST")
}

#[test]
fn unsupported_foreign_overlay_keeps_private_diagnostics_scoped() -> TestResult {
    private_quarantine(
        2,
        "expected_text_digest = \"old\"\nevidence_status = \"operator_reviewed_untested\"\napproved_at_ms = 1\n",
        "UNSUPPORTED_SCHEMA_VERSION",
    )
}

#[test]
fn external_edits_leave_audit_at_published_revision_until_refresh() -> TestResult {
    let sandbox = published()?;
    let before = audit(&sandbox)?;
    let raw = std::fs::read_to_string(sandbox.path().join(OVERLAY))?;
    sandbox.write(
        OVERLAY,
        raw.replace("frizzle", "otherword")
            .replace("operator_reviewed_untested", "local_replay_verified"),
    )?;

    let pending = audit(&sandbox)?;
    let dashboard = Dashboard::start(&sandbox)?;
    let http = dashboard.get("/api/v1/governance")?.json()?;
    let live = status(&sandbox)?;
    let refreshed = refresh(&sandbox)?;
    let after = audit(&sandbox)?;

    assert_eq!(pending["overlay"]["active"], before["overlay"]["active"]);
    assert_eq!(http["overlay"], pending["overlay"]);
    assert_eq!(
        pending["overlay"]["evidence_breakdown"],
        before["overlay"]["evidence_breakdown"]
    );
    assert_eq!(
        pending["facets"]["skills"][0]["effective_aliases"],
        json!(["frizzle"])
    );
    assert_eq!(
        pending["overlay"]["alias_set_digest"],
        before["alias_set_digest"]
    );
    assert_eq!(pending["alias_set_digest"], before["alias_set_digest"]);
    assert_eq!(pending["overlay"]["refresh_required"], true);
    assert_ne!(live["alias_set_digest"], pending["alias_set_digest"]);
    assert_eq!(after["overlay"]["active"], live["active"]);
    assert_eq!(
        after["overlay"]["alias_set_digest"],
        refreshed["alias_set_digest"]
    );
    assert_eq!(after["overlay"]["refresh_required"], false);
    Ok(())
}
