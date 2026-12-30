use std::{fs, os::unix::fs::symlink, process::Command};

use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::StateStorePort;

use super::super::{
    support::{Sandbox, TestResult, json_response},
    ui::Dashboard,
};

#[test]
fn cli_export_refuses_existing_skill_config_overlay_and_symlink_but_allows_fresh_path() -> TestResult
{
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    let skill_path = sandbox.path().join(".agents/skills/pdf-extract/SKILL.md");
    let skill_before = fs::read_to_string(&skill_path)?;
    let cfg_path = sandbox.write(
        "config/skill-issue/config.toml",
        "[aliases]\nenabled = true\n",
    )?;
    let cfg_before = fs::read_to_string(&cfg_path)?;
    let overlay_path = sandbox.write("config/skill-issue/aliases.toml", "schema_version = 1\n")?;
    let overlay_before = fs::read_to_string(&overlay_path)?;
    let link_path = sandbox.path().join("export-link.toml");
    symlink(&skill_path, &link_path)?;
    let fresh_path = sandbox.path().join("fresh-export.toml");

    // Act
    let on_skill = sandbox.run(&[
        "library",
        "aliases",
        "export",
        "--out",
        skill_path.to_str().ok_or("utf8")?,
        "--json",
    ])?;
    let on_cfg = sandbox.run(&[
        "library",
        "aliases",
        "export",
        "--out",
        cfg_path.to_str().ok_or("utf8")?,
        "--json",
    ])?;
    let on_overlay = sandbox.run(&[
        "library",
        "aliases",
        "export",
        "--out",
        overlay_path.to_str().ok_or("utf8")?,
        "--json",
    ])?;
    let on_link = sandbox.run(&[
        "library",
        "aliases",
        "export",
        "--out",
        link_path.to_str().ok_or("utf8")?,
        "--json",
    ])?;
    let on_fresh = sandbox.run(&[
        "library",
        "aliases",
        "export",
        "--out",
        fresh_path.to_str().ok_or("utf8")?,
        "--json",
    ])?;

    // Assert
    assert_eq!(on_skill.status.code(), Some(6));
    assert_eq!(on_cfg.status.code(), Some(6));
    assert_eq!(on_overlay.status.code(), Some(6));
    assert_eq!(on_link.status.code(), Some(6));
    assert_eq!(on_fresh.status.code(), Some(0));
    assert_eq!(fs::read_to_string(&skill_path)?, skill_before);
    assert_eq!(fs::read_to_string(&cfg_path)?, cfg_before);
    assert_eq!(fs::read_to_string(&overlay_path)?, overlay_before);
    assert!(fs::read_to_string(&fresh_path)?.contains("schema_version = 1"));
    Ok(())
}

#[test]
fn cli_keywords_repair_rolls_back_skill_file_when_sqlite_publish_aborts() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let original = "---\nname: pdf-extract\ndescription: Extract PDF tables.\nkeywords: [pdf, csv]\n---\nBody\n";
    let skill_path = sandbox.write(".agents/skills/pdf-extract/SKILL.md", original)?;
    let idx = sandbox.run(&["index", "refresh", "--json"])?;
    let plan_out = sandbox.run(&[
        "skills",
        "repair",
        "--root",
        "global",
        "--skill",
        "pdf-extract",
        "--set-keywords",
        "fresh,topic",
        "--plan",
        "--json",
    ])?;
    let plan = json_response(&plan_out)?;
    let plan_id = plan["plan_id"].as_str().ok_or("missing plan_id")?;
    let pre_sha = plan["pre_image_sha256"]
        .as_str()
        .ok_or("missing pre_image_sha256")?;
    let db_path = sandbox.path().join("data/state.db");
    let trigger_status = Command::new("python3")
        .args([
            "-c",
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute(\"CREATE TRIGGER abort_publish BEFORE DELETE ON skill_roots BEGIN SELECT RAISE(ABORT, 'simulated publish abort'); END\"); c.commit()",
            db_path.to_str().ok_or("utf8 db path")?,
        ])
        .status()?;

    // Act
    let failed = sandbox.run(&[
        "skills",
        "repair",
        "--root",
        "global",
        "--skill",
        "pdf-extract",
        "--set-keywords",
        "fresh,topic",
        "--apply",
        "--plan-id",
        plan_id,
        "--expect-sha256",
        pre_sha,
        "--confirm-maintenance",
        "--json",
    ])?;
    let err_json = json_response(&failed)?;
    let on_disk = fs::read_to_string(&skill_path)?;
    let store = SqliteStore::open(&db_path)?;
    let db_record = store
        .load_skill_record(sandbox.path().to_str().ok_or("utf8")?, "pdf-extract")?
        .ok_or("missing skill in db")?;

    // Assert
    assert_eq!(idx.status.code(), Some(0));
    assert!(trigger_status.success());
    assert_ne!(failed.status.code(), Some(0));
    assert_eq!(err_json["error"]["details"]["rolled_back"], true);
    assert!(err_json["error"]["details"]["backup_id"].is_string());
    assert_eq!(on_disk, original);
    assert_eq!(db_record.keywords, vec!["pdf", "csv"]);
    Ok(())
}

fn alias_apply_args<'a>(cmd: &'a str, plan_id: &'a str, sha: &'a str) -> Vec<&'a str> {
    vec![
        "library",
        cmd,
        "apply",
        "--namespace",
        "global",
        "--skill",
        "pdf-extract",
        "--alias",
        "tablegrab",
        "--plan-id",
        plan_id,
        "--expect-sha256",
        sha,
        "--confirm-maintenance",
        "--json",
    ]
}

#[test]
fn library_audit_aliases_and_overlay_emit_json_error_envelopes_on_failure() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write(
        "config/skill-issue/config.toml",
        "[aliases]\nenabled = true\n",
    )?;
    let plan = json_response(&sandbox.run(&[
        "library",
        "aliases",
        "plan",
        "--namespace",
        "global",
        "--skill",
        "pdf-extract",
        "--alias",
        "tablegrab",
        "--json",
    ])?)?;
    let plan_id = plan["plan_id"].as_str().ok_or("missing plan_id")?;
    let pre_sha = plan["pre_image_sha256"].as_str().ok_or("missing pre_sha")?;
    let bad_sha = "0".repeat(64);

    // Act
    let bad_apply = sandbox.run(&alias_apply_args("overlay", plan_id, &bad_sha))?;
    let good_apply = sandbox.run(&alias_apply_args("aliases", plan_id, pre_sha))?;
    let rb_preview = sandbox.run(&["library", "aliases", "rollback", "--json"])?;
    let bad_audit = sandbox.run(&[
        "library",
        "audit",
        "--project-root",
        "/nonexistent-skill-issue-audit-path-r2",
        "--json",
    ])?;
    let bad_apply_json = json_response(&bad_apply)?;
    let rb_preview_json = json_response(&rb_preview)?;
    let bad_audit_json = json_response(&bad_audit)?;

    // Assert
    assert_eq!(good_apply.status.code(), Some(0));
    assert_eq!(bad_apply.status.code(), Some(6));
    assert_eq!(bad_apply_json["schema_version"], "1");
    assert_eq!(bad_apply_json["error"]["code"], "PRE_IMAGE_MISMATCH");
    assert_eq!(rb_preview.status.code(), Some(6));
    assert_eq!(rb_preview_json["schema_version"], "1");
    assert_eq!(rb_preview_json["error"]["code"], "GUARDED_WRITE_REQUIRED");
    assert!(rb_preview_json["error"]["details"]["backup_id"].is_string());
    assert_ne!(bad_audit.status.code(), Some(0));
    assert_eq!(bad_audit_json["schema_version"], "1");
    assert!(bad_audit_json["error"]["code"].is_string());
    Ok(())
}

#[test]
fn audit_and_http_governance_isolate_foreign_projects_and_preserve_global_ambiguity() -> TestResult
{
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write(
        ".agents/skills/shared-tool/SKILL.md",
        "---\nname: shared-tool\ndescription: Global shared tool\nkeywords: [shared]\n---\nGlobal\n",
    )?;
    sandbox.write(
        "foreign-skills/private-tool/SKILL.md",
        "---\nname: private-tool\ndescription: Private project tool\nkeywords: [private]\n---\nPrivate\n",
    )?;
    sandbox.write(
        "foreign-skills/shared-tool/SKILL.md",
        "---\nname: shared-tool\ndescription: Project override tool\nkeywords: [override]\n---\nOverride\n",
    )?;
    let (foreign_proj_canon, cfg_private) =
        super::configure_foreign_project(&sandbox, Some("private-ns"))?;
    assert_eq!(
        sandbox.run(&["index", "refresh", "--json"])?.status.code(),
        Some(0)
    );
    let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
    let global_digest = store
        .load_skill_record(sandbox.path().to_str().ok_or("utf8")?, "shared-tool")?
        .ok_or("missing global shared-tool")?
        .governance
        .text_digest;
    let private_digest = store
        .load_skill_record(foreign_proj_canon.to_str().ok_or("utf8")?, "private-tool")?
        .ok_or("missing private-tool")?
        .governance
        .text_digest;
    let overlay_toml = format!(
        "schema_version = 1\n\n[[entries]]\nnamespace = \"global\"\nskill_id = \"shared-tool\"\nexpected_text_digest = \"{global_digest}\"\naliases = [\"globalalias\"]\nevidence_status = \"operator_reviewed_untested\"\napproved_at_ms = 100\n\n[[entries]]\nnamespace = \"private-ns\"\nskill_id = \"private-tool\"\nexpected_text_digest = \"{private_digest}\"\naliases = [\"privatealias\"]\nevidence_status = \"operator_reviewed_untested\"\napproved_at_ms = 100\n"
    );
    sandbox.write("config/skill-issue/aliases.toml", &overlay_toml)?;
    assert_eq!(
        sandbox.run(&["index", "refresh", "--json"])?.status.code(),
        Some(0)
    );

    // Act 1: Current project sees global alias and ZERO foreign private-ns blockers;
    // foreign project sees private-tool active and shadowed global shared-tool NOT active.
    let dashboard = Dashboard::start(&sandbox)?;
    let gov_cur = dashboard.get("/api/v1/governance")?.json()?;
    let gov_foreign = dashboard
        .get(&format!(
            "/api/v1/governance?project_root={}",
            foreign_proj_canon.display()
        ))?
        .json()?;

    // Act 2: Reassign foreign root to duplicate namespace "global" -> refresh & audit both see 0 active.
    let cfg_ambig = cfg_private.replace("private-ns", "global");
    sandbox.write("config/skill-issue/config.toml", &cfg_ambig)?;
    let refresh_ambig = json_response(&sandbox.run(&["index", "refresh", "--json"])?)?;
    let audit_ambig = json_response(&sandbox.run(&["library", "audit", "--json"])?)?;

    // Assert
    assert_eq!(gov_cur["overlay"]["active_count"], 1);
    assert_eq!(gov_cur["blockers"].as_array().map(Vec::len), Some(0));
    assert_eq!(gov_foreign["overlay"]["active_count"], 1);
    assert_eq!(
        gov_foreign["overlay"]["active"][0]["skill_id"],
        "private-tool"
    );
    assert_eq!(refresh_ambig["active_aliases"], 0);
    assert_eq!(audit_ambig["overlay"]["active_count"], 0);
    Ok(())
}
