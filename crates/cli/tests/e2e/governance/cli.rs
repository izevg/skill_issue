use std::{
    fs,
    net::{Ipv4Addr, TcpListener},
    process::Output,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use super::super::support::{Sandbox, TestResult, json_response};

fn enable_overlay_config(sandbox: &Sandbox, extra_toml: &str) -> TestResult {
    sandbox.write(
        "config/skill-issue/config.toml",
        format!("[aliases]\nenabled = true\n{extra_toml}"),
    )?;
    Ok(())
}

struct ZeroNetGuard {
    url: String,
    hits: Arc<AtomicUsize>,
    done: Arc<AtomicUsize>,
    thread: thread::JoinHandle<()>,
}

impl ZeroNetGuard {
    fn start() -> TestResult<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}/api/v1/decisions", listener.local_addr()?);
        let hits = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let done_bg = Arc::clone(&done);
        let thread = thread::spawn(move || {
            while done_bg.load(Ordering::Relaxed) == 0 {
                if listener.accept().is_ok() {
                    hits_bg.fetch_add(1, Ordering::Relaxed);
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        Ok(Self {
            url,
            hits,
            done,
            thread,
        })
    }

    fn run(&self, sandbox: &Sandbox, args: &[&str]) -> TestResult<Output> {
        let mut cmd = sandbox.command();
        cmd.env("SYSTEMONE_MODEL_URL", &self.url).args(args);
        Ok(cmd.output()?)
    }

    fn finish(self) -> TestResult<usize> {
        self.done.store(1, Ordering::Relaxed);
        self.thread.join().map_err(|_| "listener thread panicked")?;
        Ok(self.hits.load(Ordering::Relaxed))
    }
}

fn repair_apply_args<'a>(plan_id: &'a str, sha: &'a str, extra: &'a [&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "skills",
        "repair",
        "--root",
        "global",
        "--skill",
        "pdf-extract",
        "--apply",
        "--plan-id",
        plan_id,
        "--expect-sha256",
        sha,
        "--confirm-maintenance",
        "--json",
    ];
    args.extend_from_slice(extra);
    args
}

#[test]
fn cli_keywords_repair_enforces_pre_image_guard_and_supports_rollback() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let original = "---\n# author comment\nname: pdf-extract\ndescription: Extract PDF tables.\nkeywords: [pdf]\n---\n\n# Exact body\n";
    let skill_path = sandbox.write(".agents/skills/pdf-extract/SKILL.md", original)?;
    let plan_out = sandbox.run(&[
        "skills",
        "repair",
        "--root",
        "global",
        "--skill",
        "pdf-extract",
        "--add-keyword",
        "извлечь-пдф",
        "--plan",
        "--json",
    ])?;
    let plan = json_response(&plan_out)?;
    let plan_id = plan["plan_id"].as_str().ok_or("missing plan_id")?;
    let pre_sha = plan["pre_image_sha256"]
        .as_str()
        .ok_or("missing pre_image_sha256")?;
    let kw = ["--add-keyword", "извлечь-пдф"];

    // Act
    let bad_sha = "0".repeat(64);
    let rejected = sandbox.run(&repair_apply_args(plan_id, &bad_sha, &kw))?;
    let rejected_json = json_response(&rejected)?;
    let after_rejected = fs::read_to_string(&skill_path)?;
    assert_eq!(rejected.status.code(), Some(6));
    assert_eq!(rejected_json["error"]["code"], "PRE_IMAGE_MISMATCH");
    assert_eq!(after_rejected, original);
    let applied_out = sandbox.run(&repair_apply_args(plan_id, pre_sha, &kw))?;
    let applied = json_response(&applied_out)?;
    let modified = fs::read_to_string(&skill_path)?;
    let backup_id = applied["backup_id"].as_str().ok_or("missing backup_id")?;
    let rolled_out = sandbox.run(&[
        "skills",
        "repair",
        "--root",
        "global",
        "--skill",
        "pdf-extract",
        "--rollback",
        "--backup-id",
        backup_id,
        "--confirm-maintenance",
        "--json",
    ])?;
    let restored = fs::read_to_string(&skill_path)?;

    // Assert
    assert_eq!(plan_out.status.code(), Some(0));
    assert_ne!(rejected.status.code(), Some(0));
    assert_eq!(applied_out.status.code(), Some(0));
    assert!(modified.contains("# author comment"));
    assert!(modified.contains("извлечь-пдф"));
    assert!(modified.ends_with("\n# Exact body\n"));
    assert_eq!(rolled_out.status.code(), Some(0));
    assert_eq!(restored, original);
    Ok(())
}

#[test]
fn cli_library_aliases_plan_apply_export_import_and_audit_issue_zero_network_calls() -> TestResult {
    // Arrange
    let net = ZeroNetGuard::start()?;
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    enable_overlay_config(&sandbox, "")?;
    let idx_out = net.run(&sandbox, &["index", "refresh", "--json"])?;
    let entry_flags = [
        "--namespace",
        "global",
        "--skill",
        "pdf-extract",
        "--alias",
        "извлечь-таблицу",
        "--alias",
        "tablegrab",
        "--role",
        "specialist",
        "--domain",
        "docs",
        "--json",
    ];

    // Act
    let mut plan_args = vec!["library", "aliases", "plan"];
    plan_args.extend_from_slice(&entry_flags);
    let plan_out = net.run(&sandbox, &plan_args)?;
    let plan = json_response(&plan_out)?;
    let plan_id = plan["plan_id"].as_str().ok_or("missing alias plan_id")?;
    let pre_sha = plan["pre_image_sha256"]
        .as_str()
        .ok_or("missing alias pre_image_sha256")?;
    let mut apply_args = vec![
        "library",
        "aliases",
        "apply",
        "--plan-id",
        plan_id,
        "--expect-sha256",
        pre_sha,
        "--confirm-maintenance",
    ];
    apply_args.extend_from_slice(&entry_flags);
    let apply_out = net.run(&sandbox, &apply_args)?;
    let applied = json_response(&apply_out)?;
    let export_path = sandbox.path().join("exported-aliases.toml");
    let export_str = export_path.to_str().ok_or("utf-8 export path")?;
    let export_out = sandbox.run(&[
        "library", "aliases", "export", "--out", export_str, "--json",
    ])?;
    let import_plan_out = sandbox.run(&[
        "library", "aliases", "import", "--file", export_str, "--plan", "--json",
    ])?;
    let audit_out = net.run(&sandbox, &["library", "audit", "--json"])?;
    let audit = json_response(&audit_out)?;
    let network_hits = net.finish()?;

    // Assert
    assert_eq!(idx_out.status.code(), Some(0));
    assert_eq!(plan_out.status.code(), Some(0));
    assert_eq!(apply_out.status.code(), Some(0));
    assert_eq!(export_out.status.code(), Some(0));
    assert_eq!(import_plan_out.status.code(), Some(0));
    assert_eq!(audit_out.status.code(), Some(0));
    assert_eq!(applied["status"], "applied");
    assert_eq!(applied["active_count"], 1);
    assert_eq!(audit["overlay"]["active_count"], 1);
    assert_eq!(audit["observations"]["advisory_only"], true);
    assert_eq!(network_hits, 0);
    Ok(())
}

#[test]
fn library_audit_isolates_collisions_to_active_project_scope() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write(
        ".agents/skills/pg-migrate/SKILL.md",
        "---\nname: pg-migrate\ndescription: Postgres schema migration rollback guide\nkeywords: [postgres, migration, rollback]\ndomain: backend\n---\nBody\n",
    )?;
    sandbox.write(
        "foreign-skills/other-migrate/SKILL.md",
        "---\nname: other-migrate\ndescription: Postgres schema migration rollback guide\nkeywords: [postgres, migration, rollback]\ndomain: backend\n---\nBody\n",
    )?;
    let (foreign_proj_canon, _) = super::configure_foreign_project(&sandbox, None)?;
    let idx = sandbox.run(&["index", "refresh", "--json"])?;

    // Act
    let audit_current = sandbox.run(&["library", "audit", "--json"])?;
    let audit_foreign = sandbox.run(&[
        "library",
        "audit",
        "--project-root",
        foreign_proj_canon.to_str().ok_or("utf-8 foreign proj")?,
        "--json",
    ])?;
    let current_json = json_response(&audit_current)?;
    let foreign_json = json_response(&audit_foreign)?;

    // Assert
    assert_eq!(idx.status.code(), Some(0));
    assert_eq!(audit_current.status.code(), Some(0));
    assert_eq!(audit_foreign.status.code(), Some(0));
    assert_eq!(current_json["collisions"].as_array().map(Vec::len), Some(0));
    assert_eq!(foreign_json["collisions"].as_array().map(Vec::len), Some(1));
    assert_eq!(foreign_json["collisions"][0]["relation"], "alternative");
    Ok(())
}

fn facet_domain<'a>(audit: &'a serde_json::Value, skill_id: &str) -> Option<&'a str> {
    audit["facets"]["skills"]
        .as_array()?
        .iter()
        .find(|row| row["skill_id"] == skill_id)
        .and_then(|row| row["domain"].as_str())
}

#[test]
fn library_audit_applies_advisory_domain_precedence_through_real_refresh() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write(
        ".agents/skills/jira-tickets/SKILL.md",
        "---\nname: jira-tickets\ndescription: Track sprint issues.\nkeywords: [sprint]\ndomain: finance\n---\nBody\n",
    )?;
    sandbox.write(
        ".agents/skills/architectural/react-helper/SKILL.md",
        "---\nname: react-helper\ndescription: Helper notes.\nkeywords: [helper]\n---\nBody\n",
    )?;
    sandbox.write(
        ".agents/skills/react-testing-unit/SKILL.md",
        "---\nname: react-testing-unit\ndescription: Neutral metadata.\nkeywords: [helper]\n---\nBody\n",
    )?;
    sandbox.write(
        ".agents/skills/pytest/SKILL.md",
        "---\nname: pytest\ndescription: Neutral metadata.\nkeywords: [helper]\n---\nBody\n",
    )?;
    sandbox.write(
        ".agents/skills/orca-cli/SKILL.md",
        "---\nname: orca-cli\ndescription: Workspace orchestration.\nkeywords: [workspace]\n---\nBody\n",
    )?;
    sandbox.write(
        ".agents/skills/lint-notes/SKILL.md",
        "---\nname: lint-notes\ndescription: Review changelog punctuation.\nkeywords: [changelog]\n---\nBody\n",
    )?;
    enable_overlay_config(&sandbox, "")?;
    sandbox.run(&["index", "refresh", "--json"])?;
    let plan = json_response(&sandbox.run(&[
        "library",
        "aliases",
        "plan",
        "--namespace",
        "global",
        "--skill",
        "orca-cli",
        "--alias",
        "orcactl",
        "--domain",
        "devops",
        "--json",
    ])?)?;
    sandbox.run(&[
        "library",
        "aliases",
        "apply",
        "--plan-id",
        plan["plan_id"].as_str().ok_or("missing plan_id")?,
        "--expect-sha256",
        plan["pre_image_sha256"].as_str().ok_or("missing pre_sha")?,
        "--confirm-maintenance",
        "--namespace",
        "global",
        "--skill",
        "orca-cli",
        "--alias",
        "orcactl",
        "--domain",
        "devops",
        "--json",
    ])?;

    // Act
    let audit = json_response(&sandbox.run(&["library", "audit", "--json"])?)?;

    // Assert
    assert_eq!(facet_domain(&audit, "jira-tickets"), Some("finance"));
    assert_eq!(facet_domain(&audit, "react-helper"), Some("architecture"));
    assert_eq!(facet_domain(&audit, "react-testing-unit"), Some("testing"));
    assert_eq!(facet_domain(&audit, "pytest"), Some("testing"));
    assert_eq!(facet_domain(&audit, "orca-cli"), Some("devops"));
    assert_eq!(facet_domain(&audit, "lint-notes"), None);
    Ok(())
}

#[test]
fn library_audit_counts_visible_winner_health_without_penalizing_excluded_files() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write(
        ".agents/skills/alpha/SKILL.md",
        "---\nname: alpha\ndescription: Clean alpha skill.\nkeywords: [alpha]\n---\nBody\n",
    )?;
    sandbox.write(
        ".agents/skills/beta/SKILL.md",
        "---\nname: beta\ndescription: Warning and quarantined winner.\n---\nBody\n",
    )?;
    sandbox.write(".agents/skills/broken/SKILL.md", "---\n: broken: [yaml\n")?;
    enable_overlay_config(&sandbox, "")?;
    sandbox.run(&["index", "refresh", "--json"])?;
    sandbox.write(
        "config/skill-issue/aliases.toml",
        "schema_version = 1\n\n[[entries]]\nnamespace = \"global\"\nskill_id = \"beta\"\nexpected_text_digest = \"deadbeef\"\naliases = [\"betax\"]\n",
    )?;
    sandbox.run(&["index", "refresh", "--json"])?;

    // Act
    let audit = json_response(&sandbox.run(&["library", "audit", "--json"])?)?;

    // Assert
    assert_eq!(audit["facets"]["skills"].as_array().map(Vec::len), Some(2));
    assert_eq!(audit["facets"]["healthy_skills"], 1);
    assert_eq!(audit["facets"]["affected_skills"], 1);
    assert_eq!(audit["blockers"].as_array().map(Vec::len), Some(2));
    assert_eq!(audit["hygiene"]["unique_affected_files"], 1);
    Ok(())
}

#[test]
fn library_audit_keeps_clean_winner_healthy_when_excluded_file_has_same_id() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write(
        ".agents/skills/pdf-extract/SKILL.md",
        "---\nname: pdf-extract\ndescription: Extract PDF text.\nkeywords: [pdf]\n---\nBody\n",
    )?;
    sandbox.write(
        ".agents/skills/other/pdf-extract/SKILL.md",
        "---\n: broken: [yaml\n",
    )?;

    // Act
    sandbox.run(&["index", "refresh", "--json"])?;
    let audit = json_response(&sandbox.run(&["library", "audit", "--json"])?)?;

    // Assert
    let facets = &audit["facets"];
    let blocker = &audit["blockers"][0];
    assert_eq!(blocker["skill_id"], "pdf-extract");
    assert_eq!(blocker["path"], "skills/other/pdf-extract/SKILL.md");
    assert_eq!(facets["healthy_skills"], 1);
    assert_eq!(facets["affected_skills"], 0);
    assert_eq!(facets["skills"][0]["path"], "skills/pdf-extract/SKILL.md");
    Ok(())
}
