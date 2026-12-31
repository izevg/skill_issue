use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::{Value, json};

use crate::support::{Sandbox, TestResult, json_response, run_input};

struct WorktreeFixture {
    sandbox: Sandbox,
    primary: PathBuf,
    linked: PathBuf,
    unrelated: PathBuf,
    primary_canon: String,
    linked_canon: String,
}

impl WorktreeFixture {
    fn create() -> TestResult<Self> {
        let sandbox = Sandbox::new()?;
        let primary = sandbox.path().join("primary");
        let linked = sandbox.path().join("linked-wt");
        let unrelated = sandbox.path().join("unrelated");
        init_git_repo(&primary)?;
        init_git_repo(&unrelated)?;
        run_git(
            &primary,
            &[
                "worktree",
                "add",
                "--detach",
                linked.to_str().ok_or("linked path")?,
            ],
        )?;
        let primary_canon = dunce::canonicalize(&primary)?
            .to_str()
            .ok_or("primary utf8")?
            .to_owned();
        let linked_canon = dunce::canonicalize(&linked)?
            .to_str()
            .ok_or("linked utf8")?
            .to_owned();
        let skills_root = primary.join(".project-skills");
        fs::create_dir_all(skills_root.join("skills/pdf-extract/references"))?;
        fs::write(
            skills_root.join("skills/pdf-extract/SKILL.md"),
            "---\nname: pdf-extract\ndescription: Extract PDF tables.\nkeywords: [pdf, tables]\n---\n\n# PROJECT-PDF-BODY\n",
        )?;
        fs::write(
            skills_root.join("skills/pdf-extract/references/format.md"),
            "# Format\nproject delimiter\n",
        )?;
        let skills_canon = dunce::canonicalize(&skills_root)?
            .to_str()
            .ok_or("skills utf8")?
            .to_owned();
        let p_toml = serde_json::to_string(&primary_canon)?;
        let s_toml = serde_json::to_string(&skills_canon)?;
        let cfg = format!(
            "[scorer]\nenabled = false\n\n[projects.{p_toml}]\n[[projects.{p_toml}.roots]]\npath = {s_toml}\nscope_kind = \"project\"\n"
        );
        sandbox.write("config/skill-issue/config.toml", cfg)?;
        let refresh = sandbox.run(&["index", "refresh", "--json"])?;
        assert_eq!(refresh.status.code(), Some(0));
        Ok(Self {
            sandbox,
            primary,
            linked,
            unrelated,
            primary_canon,
            linked_canon,
        })
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> TestResult<(Option<i32>, Value)> {
        let mut cmd = self.sandbox.command();
        cmd.current_dir(cwd).args(args);
        let output = cmd.output()?;
        Ok((output.status.code(), json_response(&output)?))
    }
}

fn init_git_repo(dir: &Path) -> TestResult {
    fs::create_dir_all(dir)?;
    run_git(dir, &["init"])?;
    fs::write(dir.join("README.md"), "# repo\n")?;
    run_git(dir, &["add", "README.md"])?;
    run_git(
        dir,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "init",
        ],
    )?;
    Ok(())
}

fn run_git(dir: &Path, args: &[&str]) -> TestResult {
    let output = Command::new("git").current_dir(dir).args(args).output()?;
    if !output.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(())
}

#[test]
fn linked_worktree_cli_lookup_load_resource_and_audit_match_primary_checkout() -> TestResult {
    // Arrange
    let fx = WorktreeFixture::create()?;
    let linked_str = fx.linked.to_str().ok_or("linked path")?;

    // Act
    let (p_lookup_code, p_lookup) = fx.run_in(
        &fx.primary,
        &["skills", "lookup", "--limit", "8", "--json", "--", "pdf"],
    )?;
    let (l_lookup_code, l_lookup) = fx.run_in(
        &fx.linked,
        &["skills", "lookup", "--limit", "8", "--json", "--", "pdf"],
    )?;
    let (p_load_code, p_load) = fx.run_in(
        &fx.primary,
        &["skills", "load", "--json", "--", "pdf-extract"],
    )?;
    let (l_load_code, l_load) = fx.run_in(
        &fx.linked,
        &["skills", "load", "--json", "--", "pdf-extract"],
    )?;
    let (l_res_code, l_res) = fx.run_in(
        &fx.linked,
        &[
            "skills",
            "resource",
            "--json",
            "--path",
            "references/format.md",
            "--",
            "pdf-extract",
        ],
    )?;
    let (audit_code, audit) = fx.run_in(
        &fx.unrelated,
        &["library", "audit", "--json", "--project-root", linked_str],
    )?;

    // Assert
    assert_eq!(p_lookup_code, Some(0));
    assert_eq!(l_lookup_code, Some(0));
    assert_eq!(p_lookup["count"], 1);
    assert_eq!(l_lookup["count"], 1);
    assert_eq!(l_lookup["results"][0]["skill_id"], "pdf-extract");
    assert_eq!(p_load_code, Some(0));
    assert_eq!(l_load_code, Some(0));
    assert_eq!(p_load["content"], l_load["content"]);
    assert!(
        l_load["content"]
            .as_str()
            .is_some_and(|text| text.contains("# PROJECT-PDF-BODY"))
    );
    assert_eq!(l_res_code, Some(0));
    assert_eq!(l_res["content"], "# Format\nproject delimiter\n");
    assert_eq!(audit_code, Some(0));
    assert_eq!(audit["project_root"], fx.primary_canon);
    assert!(
        audit["facets"]["skills"]
            .as_array()
            .is_some_and(|skills| skills.iter().any(|s| s["skill_id"] == "pdf-extract"))
    );
    Ok(())
}

#[test]
fn unrelated_git_repo_cannot_see_primary_project_skills() -> TestResult {
    // Arrange
    let fx = WorktreeFixture::create()?;

    // Act
    let (lookup_code, lookup) = fx.run_in(
        &fx.unrelated,
        &["skills", "lookup", "--limit", "8", "--json", "--", "pdf"],
    )?;
    let (load_code, load) = fx.run_in(
        &fx.unrelated,
        &["skills", "load", "--json", "--", "pdf-extract"],
    )?;

    // Assert
    assert_eq!(lookup_code, Some(0));
    assert_eq!(lookup["count"], 0);
    assert_eq!(lookup["results"], json!([]));
    assert_eq!(load_code, Some(4));
    assert_eq!(load["error"]["code"], "SKILL_NOT_FOUND");
    Ok(())
}

#[cfg(unix)]
#[test]
fn linked_worktree_hook_keeps_distinct_worktree_id_and_http_lookup_matches_primary() -> TestResult {
    // Arrange
    let fx = WorktreeFixture::create()?;
    let payload = json!({
        "hook_event_name": "SessionStart",
        "session_id": "wt-sess",
        "cwd": fx.linked,
        "source": "startup"
    });
    let mut hook_cmd = fx.sandbox.command();
    hook_cmd.current_dir(&fx.linked).args(["hook", "codex"]);
    let dashboard = crate::ui::Dashboard::start(&fx.sandbox)?;

    // Act
    let hook_out = run_input(hook_cmd, &serde_json::to_vec(&payload)?)?;
    let (_, status) = fx.run_in(&fx.linked, &["session", "status", "--json"])?;
    let linked_lookup = dashboard.post(
        "/api/v1/skills/lookup",
        1,
        json!({"query": "pdf", "project_key": fx.linked, "offline": true, "limit": 8}),
    )?;
    let unrelated_lookup = dashboard.post(
        "/api/v1/skills/lookup",
        2,
        json!({"query": "pdf", "project_key": fx.unrelated, "offline": true, "limit": 8}),
    )?;
    let linked_body = linked_lookup.json()?;
    let unrelated_body = unrelated_lookup.json()?;

    // Assert
    assert_eq!(hook_out.status.code(), Some(0));
    assert_eq!(status["sessions"][0]["project_key"], fx.primary_canon);
    assert_eq!(status["sessions"][0]["worktree_path"], fx.linked_canon);
    assert_ne!(fx.primary_canon, fx.linked_canon);
    assert_eq!(linked_lookup.status, 200);
    assert_eq!(linked_body["count"], 1);
    assert_eq!(linked_body["results"][0]["skill_id"], "pdf-extract");
    assert_eq!(unrelated_lookup.status, 200);
    assert_eq!(unrelated_body["count"], 0);
    Ok(())
}
