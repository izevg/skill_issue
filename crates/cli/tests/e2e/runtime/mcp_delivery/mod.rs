mod bridge;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use skill_issue_adapters::library_fs::ContainedLibraryFs;
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::library::{IndexDeps, index_library};
use skill_issue_application::ports::{RootKind, ScopedSkillRoot, StateStorePort};

use crate::support::{Sandbox, TestResult, json_response, run_input};

fn call_centralized_mcp_load(sandbox: &Sandbox, cwd: &Path, skill_id: &str) -> TestResult<Value> {
    let project = dunce::canonicalize(cwd)?;
    let frames = load_frames(sandbox, cwd, skill_id, &project)?;
    let result = frames
        .get(1)
        .and_then(|v| v.get("result"))
        .ok_or("missing MCP result")?;
    Ok(result.clone())
}

fn load_frames(
    sandbox: &Sandbox,
    cwd: &Path,
    skill_id: &str,
    project: &Path,
) -> TestResult<Vec<Value>> {
    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","_meta":{"session":{"harness_id":"codex","host_session_id":"claim","project_root":project}}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"load_skill","arguments":{"skill_id":skill_id}}}),
    ];
    let input: String = messages
        .iter()
        .map(|message| format!("{message}\n"))
        .collect();
    let mut command = sandbox.command();
    command.current_dir(cwd).arg("mcp");
    let output = run_input(command, input.as_bytes())?;
    let frames: Vec<Value> = String::from_utf8(output.stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    Ok(frames)
}

fn run_hook(
    sandbox: &Sandbox,
    harness: &str,
    url: &str,
    payload: &Value,
) -> TestResult<std::process::Output> {
    let mut cmd = sandbox.command();
    cmd.env("SYSTEMONE_MODEL_URL", url).args(["hook", harness]);
    run_input(cmd, payload.to_string().as_bytes())
}

fn session_status_json(sandbox: &Sandbox) -> TestResult<Value> {
    let output = sandbox.run(&["session", "status", "--json"])?;
    json_response(&output)
}

fn skill_status_for(status: &Value, host_session_id: &str, skill_id: &str) -> Option<Value> {
    status["sessions"]
        .as_array()?
        .iter()
        .find(|session| session["host_session_id"] == host_session_id)
        .and_then(|session| session["skills"].as_array())
        .and_then(|skills| skills.iter().find(|item| item["skill_id"] == skill_id))
        .cloned()
}

fn codex_prompt(session_id: &str, cwd: &Path, turn_id: &str, prompt: &str) -> Value {
    json!({
        "hook_event_name": "UserPromptSubmit",
        "session_id": session_id,
        "cwd": cwd.to_string_lossy(),
        "prompt": prompt,
        "turn_id": turn_id
    })
}

fn codex_post_tool(
    session_id: &str,
    cwd: &Path,
    tool_use_id: Option<&str>,
    tool_response: Option<Value>,
) -> Value {
    let mut post_tool = json!({
        "hook_event_name": "PostToolUse",
        "session_id": session_id,
        "cwd": cwd.to_string_lossy(),
        "tool_name": "mcp__skill_issue__load_skill",
        "tool_input": {"skill_id": "pdf-extract"}
    });
    if let Some(id) = tool_use_id {
        post_tool["tool_use_id"] = json!(id);
    }
    if let Some(response) = tool_response {
        post_tool["tool_response"] = response;
    }
    post_tool
}

fn indexed_sandbox() -> TestResult<Sandbox> {
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.run(&["index", "refresh"])?;
    Ok(sandbox)
}

#[test]
fn shared_unbound_mcp_isolates_competing_projects_from_launch_cwd() -> TestResult {
    // Arrange
    let sandbox = indexed_sandbox()?;
    let proj_a = sandbox.path().join("project-a");
    let proj_b = sandbox.path().join("project-b");
    fs::create_dir_all(&proj_a)?;
    fs::create_dir_all(&proj_b)?;
    let proj_a_canon = dunce::canonicalize(&proj_a)?;
    let proj_a_skill_root = proj_a_canon.join(".project-skills");
    fs::create_dir_all(proj_a_skill_root.join("skills/pdf-extract"))?;
    fs::write(
        proj_a_skill_root.join("skills/pdf-extract/SKILL.md"),
        "---\nname: pdf-extract\ndescription: Project A private override.\nkeywords: [pdf]\n---\n\n# PROJECT-A-ONLY-BODY\n",
    )?;
    let store = SqliteStore::open(sandbox.path().join("data/state.db"))?;
    let global_root = store
        .load_skill_root("global")?
        .ok_or("missing indexed global root")?;
    let proj_a_root = ScopedSkillRoot {
        scope_root_id: "project:a".into(),
        scope_kind: RootKind::Project,
        project_key: Some(proj_a_canon.to_string_lossy().into_owned()),
        root_path: proj_a_skill_root.to_string_lossy().into_owned(),
        priority: 100,
        portable_namespace: None,
    };
    let fs_port = ContainedLibraryFs::new(
        [global_root.clone(), proj_a_root.clone()],
        sandbox.path().join("data/backups/repair"),
    )?
    .with_cache_dir(sandbox.path().join("cache/skill-issue"))?;
    index_library(
        &IndexDeps {
            store: &store,
            fs: &fs_port,
        },
        &[global_root, proj_a_root],
    )?;

    // Act
    let mcp_from_a = call_centralized_mcp_load(&sandbox, &proj_a, "pdf-extract")?;
    let mcp_from_b = call_centralized_mcp_load(&sandbox, &proj_b, "pdf-extract")?;
    let conflict = load_frames(
        &sandbox,
        &proj_a,
        "pdf-extract",
        &dunce::canonicalize(&proj_b)?,
    )?;

    // Assert
    let returned_root = &mcp_from_a["structuredContent"]["scope_root_id"];
    let returned_body = mcp_from_a["structuredContent"]["content"]
        .as_str()
        .ok_or("missing content")?;
    assert_eq!(returned_root, "global");
    assert_eq!(
        mcp_from_a["structuredContent"]["session_binding"],
        "unbound"
    );
    assert_eq!(mcp_from_b, mcp_from_a);
    assert!(!returned_body.contains("PROJECT-A-ONLY-BODY"));
    assert!(
        conflict[0]["error"]
            .to_string()
            .contains("SESSION_BINDING_CONFLICT")
    );
    Ok(())
}

#[test]
fn plain_post_tool_cannot_autostart() -> TestResult {
    let sandbox = indexed_sandbox()?;
    let result = call_centralized_mcp_load(&sandbox, sandbox.project(), "pdf-extract")?;
    let frame = codex_post_tool("absent", sandbox.project(), Some("call-1"), Some(result));

    let output = run_hook(&sandbox, "codex", "http://127.0.0.1:1", &frame)?;
    let status = session_status_json(&sandbox)?;

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(status["sessions"], json!([]));
    Ok(())
}

#[test]
fn unrecognized_post_tool_does_not_create_the_store() -> TestResult {
    let sandbox = Sandbox::new()?;
    let database = sandbox.path().join("data/state.db");
    let mut frame = codex_post_tool("untrusted", sandbox.project(), Some("ignored"), None);
    frame["tool_name"] = json!("unrelated");

    let output = run_hook(&sandbox, "codex", "http://127.0.0.1:1", &frame)?;

    assert_eq!(output.status.code(), Some(0));
    assert!(!database.try_exists()?);
    Ok(())
}
