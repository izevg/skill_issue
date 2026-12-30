use std::fs;

use serde_json::json;

use super::super::{
    support::{Sandbox, TestResult},
    ui::Dashboard,
};

#[test]
fn governance_and_status_http_apis_require_auth_and_expose_enriched_fields() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write(
        ".agents/skills/sql-review/SKILL.md",
        "---\nname: sql-review\ndescription: Review Postgres schema migrations.\nkeywords: [postgres, migration]\nroles: [reviewer]\ndomain: backend\n---\nBody\n",
    )?;
    sandbox.write(
        ".agents/skills/no-kw/SKILL.md",
        "---\nname: no-kw\ndescription: Missing keywords warning skill.\n---\nBody\n",
    )?;
    sandbox.write(
        "config/skill-issue/config.toml",
        "[aliases]\nenabled = true\n",
    )?;
    let idx = sandbox.run(&["index", "refresh", "--json"])?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let unauth_gov = dashboard.get_unsigned("/api/v1/governance")?;
    let unauth_status = dashboard.get_unsigned("/api/v1/status")?;
    let gov_resp = dashboard.get("/api/v1/governance")?;
    let gov = gov_resp.json()?;
    let status_resp = dashboard.get("/api/v1/status")?;
    let status = status_resp.json()?;
    let skills_resp = dashboard.get("/api/v1/skills")?;
    let skills = skills_resp.json()?;

    // Assert
    assert_eq!(idx.status.code(), Some(0));
    assert_eq!(unauth_gov.status, 401);
    assert_eq!(unauth_status.status, 401);
    assert_eq!(gov_resp.status, 200);
    assert_eq!(status_resp.status, 200);
    assert_eq!(skills_resp.status, 200);
    assert_eq!(gov["schema_version"], "1");
    assert_eq!(gov["hygiene"]["total_warnings"], 1);
    assert_eq!(gov["hygiene"]["unique_affected_files"], 1);
    assert_eq!(gov["observations"]["advisory_only"], true);
    assert_eq!(gov["facets"]["by_domain"]["backend"], 1);
    let sql_skill = skills["skills"]
        .as_array()
        .and_then(|arr| arr.iter().find(|s| s["skill_id"] == "sql-review"))
        .ok_or("missing sql-review in /api/v1/skills")?;
    assert!(
        sql_skill["text_digest"]
            .as_str()
            .is_some_and(|d| d.starts_with("sha256:"))
    );
    assert_eq!(sql_skill["roles"], json!(["reviewer"]));
    assert_eq!(sql_skill["domain"], "backend");
    assert_eq!(sql_skill["scope_tier"], "global");
    assert_eq!(sql_skill["effective_aliases"], json!([]));
    assert_eq!(sql_skill["overlay_status"], "none");
    assert_eq!(sql_skill["evidence_status"], json!(null));
    assert!(
        status["skills"]
            .as_array()
            .is_some_and(|arr| arr.len() == 2)
    );
    Ok(())
}

#[test]
fn skills_repair_http_endpoints_plan_and_apply_author_keywords_with_guard() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let path = sandbox.write(
        ".agents/skills/doc-check/SKILL.md",
        "---\n# keep comment\nname: doc-check\ndescription: Validate markdown docs.\n---\nBody text.\n",
    )?;
    let dashboard = Dashboard::start(&sandbox)?;

    // Act
    let plan_resp = dashboard.post(
        "/api/v1/skills/repair/plan",
        10,
        json!({
            "scope_root_id": "global",
            "skill_id": "doc-check",
            "keywords": ["markdown", "документация"],
        }),
    )?;
    let plan = plan_resp.json()?;
    let apply_resp = dashboard.post(
        "/api/v1/skills/repair/apply",
        11,
        json!({
            "scope_root_id": "global",
            "skill_id": "doc-check",
            "plan_id": plan["plan_id"],
            "expect_sha256": plan["pre_image_sha256"],
            "confirm_maintenance": true,
            "keywords": ["markdown", "документация"],
        }),
    )?;
    let finished = dashboard.wait_operation(&apply_resp)?;
    let updated = fs::read_to_string(&path)?;

    // Assert
    assert_eq!(plan_resp.status, 200);
    assert_eq!(plan["status"], "planned");
    assert_eq!(apply_resp.status, 202);
    assert_eq!(finished["status"], "succeeded");
    assert!(updated.contains("# keep comment"));
    assert!(updated.contains("документация"));
    assert!(updated.ends_with("Body text.\n"));
    Ok(())
}

#[test]
fn cli_replay_attestation_drives_verified_to_stale_transition() -> TestResult {
    use super::digest as hex;
    use skill_issue_adapters::sqlite_store::SqliteStore;
    use skill_issue_application::ports::{LocalReplayAttestation, StateStorePort};
    use skill_issue_domain::governance::{
        LiveSkillDigest, STAGE1_RULES_PREIMAGE, canonical_corpus_payload,
        canonical_entry_alias_payload,
    };

    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write(
        "config/skill-issue/config.toml",
        "[aliases]\nenabled = true\n",
    )?;
    let idx = sandbox.run(&["index", "refresh", "--json"])?;
    let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
    let digest = store
        .load_skill_record(sandbox.path().to_str().ok_or("utf8")?, "pdf-extract")?
        .ok_or("missing pdf-extract")?
        .governance
        .text_digest;
    let corpus_digest = hex(&canonical_corpus_payload(&[LiveSkillDigest {
        scope_root_id: "global".into(),
        skill_id: "pdf-extract".into(),
        text_digest: digest.clone(),
    }]));
    let rules_digest = hex(STAGE1_RULES_PREIMAGE);
    let alias_digest = hex(&canonical_entry_alias_payload(&["attestedalias".into()]));
    let test_set_digest = format!("sha256:{}", "c".repeat(64));
    let overlay_toml = format!(
        "schema_version = 1\n\n[[entries]]\nnamespace = \"global\"\nskill_id = \"pdf-extract\"\nexpected_text_digest = \"{digest}\"\naliases = [\"attestedalias\"]\nevidence_status = \"local_replay_verified\"\napproved_at_ms = 900\ncorpus_digest = \"{corpus_digest}\"\nrules_digest = \"{rules_digest}\"\nalias_digest = \"{alias_digest}\"\ntest_set_digest = \"{test_set_digest}\"\n"
    );
    sandbox.write("config/skill-issue/aliases.toml", &overlay_toml)?;
    let first =
        super::super::support::json_response(&sandbox.run(&["index", "refresh", "--json"])?)?;
    store.save_local_replay_attestation(&LocalReplayAttestation {
        corpus_digest,
        rules_digest,
        alias_digest: first["alias_set_digest"]
            .as_str()
            .ok_or("set digest")?
            .into(),
        test_set_digest,
        attested_at_ms: 900,
    })?;

    // Act
    let refresh_ok = sandbox.run(&["index", "refresh", "--json"])?;
    let status_verified = super::super::support::json_response(
        &sandbox.run(&["library", "aliases", "status", "--json"])?,
    )?;
    let audit_verified =
        super::super::support::json_response(&sandbox.run(&["library", "audit", "--json"])?)?;
    sandbox.write(
        ".agents/skills/extra-skill/SKILL.md",
        "---\nname: extra-skill\ndescription: Drifts corpus digest\nkeywords: [extra]\n---\nBody\n",
    )?;
    let refresh_drifted = sandbox.run(&["index", "refresh", "--json"])?;
    let audit_stale =
        super::super::support::json_response(&sandbox.run(&["library", "audit", "--json"])?)?;

    // Assert
    assert_eq!(idx.status.code(), Some(0));
    assert_eq!(refresh_ok.status.code(), Some(0));
    assert_eq!(refresh_drifted.status.code(), Some(0));
    assert_eq!(
        status_verified["active"][0]["evidence_status"],
        "local_replay_verified"
    );
    assert_eq!(
        audit_verified["overlay"]["evidence_breakdown"]["local_replay_verified"],
        1
    );
    assert_eq!(
        audit_stale["overlay"]["evidence_breakdown"]["stale_unverified"],
        1
    );
    Ok(())
}
