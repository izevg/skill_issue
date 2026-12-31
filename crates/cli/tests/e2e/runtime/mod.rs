mod guards;
mod maintenance;
mod mcp_delivery;
mod session_policy;
mod worktree;

use std::fs;

use serde_json::{Value, json};

use super::support::{Sandbox, TestResult, json_response, loopback_probe, run_input};

#[test]
fn version_is_independent_of_runtime_configuration() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut command = sandbox.command();
    command.env_remove("SYSTEMONE_MODEL_URL").arg("--version");

    // Act
    let output = command.output()?;

    // Assert
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        format!("skill-issue {}\n", env!("SKILL_ISSUE_VERSION")).as_bytes()
    );
    assert!(output.stderr.is_empty());
    Ok(())
}

#[test]
fn lookup_validates_scorer_url_even_offline() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut command = sandbox.command();
    command.env_remove("SYSTEMONE_MODEL_URL").args([
        "skills",
        "lookup",
        "pdf",
        "--offline",
        "--json",
    ]);

    // Act
    let output = command.output()?;
    let payload = json_response(&output)?;

    // Assert
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(payload["schema_version"], "1");
    assert_eq!(payload["error"]["code"], "SCORER_CONFIG_INVALID");
    Ok(())
}

#[test]
fn doctor_rejects_floating_pin() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut command = sandbox.command();
    command
        .env("SYSTEMONE_MODEL_PIN", "judge-latest")
        .args(["doctor", "--json"]);

    // Act
    let output = command.output()?;
    let payload = json_response(&output)?;

    // Assert
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(payload["error"]["code"], "SCORER_MODEL_PIN_MISSING");
    Ok(())
}

#[test]
fn doctor_probes_real_systemone_loopback() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let (url, server) = loopback_probe()?;
    let mut command = sandbox.command();
    command
        .env("SYSTEMONE_MODEL_URL", url)
        .args(["doctor", "--json", "--probe-scorer"]);

    // Act
    let output = command.output()?;
    let request = server.join().map_err(|_| "test scorer thread panicked")??;
    let payload = json_response(&output)?;

    // Assert
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(request, "POST /api/v1/decisions HTTP/1.1\r\n");
    assert_eq!(payload["posts_sent"], 1);
    assert_eq!(payload["probe"], json!({"status":"ok","mode":"noul"}));
    Ok(())
}

#[test]
fn malformed_recognized_json_command_preserves_the_json_carrier() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;

    // Act
    let output = sandbox.run(&["skills", "lookup", "--json", "--limit", "0"])?;
    let payload = json_response(&output)?;

    // Assert
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(payload["error"]["code"], "INVALID_ARGS");
    assert!(output.stderr.is_empty());
    Ok(())
}

#[test]
fn skill_commands_share_the_indexed_content_and_resource_fingerprint() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    let refresh = sandbox.run(&["index", "refresh", "--json"])?;

    // Act
    let lookup = sandbox.run(&["skills", "lookup", "PDF tables", "--offline", "--json"])?;
    let load = sandbox.run(&["skills", "load", "pdf-extract", "--json"])?;
    let resource = sandbox.run(&[
        "skills",
        "resource",
        "pdf-extract",
        "--path",
        "references/format.md",
        "--json",
    ])?;
    let validate = sandbox.run(&["skills", "validate", "--json"])?;
    let search_hit = json_response(&lookup)?["results"][0].clone();
    let loaded = json_response(&load)?;
    let resource = json_response(&resource)?;

    // Assert
    assert_eq!(json_response(&refresh)?["indexed_skills"], 1);
    assert_eq!(search_hit["skill_id"], "pdf-extract");
    assert_eq!(
        search_hit["content_fingerprint"],
        loaded["content_fingerprint"]
    );
    assert_eq!(loaded["session_binding"], "unbound");
    assert_eq!(
        resource["catalog_fingerprint"],
        loaded["content_fingerprint"]
    );
    assert_eq!(resource["content"], "# CSV\nUse commas.\n");
    assert_eq!(json_response(&validate)?["issues"], json!([]));
    Ok(())
}

#[test]
fn cache_clear_preserves_durable_state_and_updater_locks() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    let index = sandbox.run(&["index", "refresh"])?;
    let update = sandbox.write("cache/skill-issue/update/state.json", "state")?;
    let lock = sandbox.write("cache/skill-issue/update-lifecycle.lock", "lock")?;
    let disposable = sandbox.write("cache/skill-issue/project-ctx/cache.json", "{}")?;

    // Act
    let clear = sandbox.run(&["cache", "clear", "--all"])?;
    let index_status = sandbox.run(&["index", "status", "--json"])?;
    let state = fs::read_to_string(update)?;
    let lock = fs::read_to_string(lock)?;
    let cleared = !disposable.exists();

    // Assert
    assert!(index.status.success());
    assert!(clear.status.success());
    assert!(cleared);
    assert_eq!(state, "state");
    assert_eq!(lock, "lock");
    assert_eq!(json_response(&index_status)?["indexed_skills"], 1);
    Ok(())
}

#[test]
fn repair_application_and_rollback_preserve_the_original_outside_cache() -> TestResult {
    repair_cycle(
        "repair-fixture",
        "repair-fixture",
        "---\ndescription: Test repair.\n---\n\n# Repair fixture\n",
    )
}

#[test]
fn repair_apply_and_rollback_accept_explicit_id_in_different_directory() -> TestResult {
    repair_cycle(
        "custom-dir",
        "public-id",
        "---\nid: public-id\ndescription: Test repair.\n---\n\n# Repair fixture\n",
    )
}

#[test]
fn repair_uses_the_directory_slug_when_the_explicit_id_is_invalid() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.write(
        ".agents/invalid-id/SKILL.md",
        "---\nid: Invalid Id\ndescription: Test fallback identity.\n---\n",
    )?;

    // Act
    let output = sandbox.run(&[
        "skills",
        "repair",
        "--root",
        "global",
        "--skill",
        "invalid-id",
        "--plan",
        "--json",
    ])?;
    let report = json_response(&output)?;

    // Assert
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(report["target"]["skill_id"], "invalid-id");
    assert_eq!(report["target"]["rel_path"], "invalid-id/SKILL.md");
    Ok(())
}

fn repair_cycle(slug: &str, id: &str, original: &str) -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let skill = sandbox.write(&format!(".agents/skills/{slug}/SKILL.md"), original)?;
    let base = [
        "skills", "repair", "--root", "global", "--skill", id, "--json",
    ];

    // Act
    let planned = sandbox.run(&[base.as_slice(), &["--plan"]].concat())?;
    let plan = json_response(&planned)?;
    let apply = [
        "--apply",
        "--plan-id",
        plan["plan_id"].as_str().ok_or("repair plan ID")?,
        "--expect-sha256",
        plan["pre_image_sha256"]
            .as_str()
            .ok_or("repair pre-image")?,
        "--confirm-maintenance",
    ];
    let applied_output = sandbox.run(&[base.as_slice(), &apply].concat())?;
    let applied = json_response(&applied_output)?;
    let backup_id = applied["backup_id"].as_str().ok_or("repair backup ID")?;
    let repaired = fs::read_to_string(&skill)?;
    let cleared = sandbox.run(&["cache", "clear", "--all"])?;
    let rollback = [
        "--rollback",
        "--backup-id",
        backup_id,
        "--confirm-maintenance",
    ];
    let restored = sandbox.run(&[base.as_slice(), &rollback].concat())?;
    let live = fs::read_to_string(skill)?;
    let restored_report = json_response(&restored)?;

    // Assert
    assert_eq!(planned.status.code(), Some(0));
    assert_eq!(applied_output.status.code(), Some(0));
    assert_eq!(plan["status"], "planned");
    assert_eq!(plan["target"]["skill_id"], id);
    assert_eq!(
        plan["target"]["rel_path"],
        format!("skills/{slug}/SKILL.md")
    );
    assert_eq!(applied["status"], "applied");
    assert_eq!(plan["proposed_content"], repaired);
    assert_ne!(repaired, original);
    assert!(sandbox.path().join("data/backups/repair").is_dir());
    assert!(cleared.status.success());
    assert!(restored.status.success());
    assert_eq!(restored_report["status"], "rolled_back");
    assert_eq!(live, original);
    Ok(())
}

#[test]
fn hook_fail_open_does_not_pollute_protocol_streams() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut codex = sandbox.command();
    codex
        .env_remove("SYSTEMONE_MODEL_PIN")
        .args(["hook", "codex"]);
    let mut antigravity = sandbox.command();
    antigravity.args(["hook", "antigravity"]);

    // Act
    let codex = run_input(codex, b"{}")?;
    let antigravity = run_input(antigravity, b"invalid JSON")?;

    // Assert
    assert_eq!(codex.status.code(), Some(0));
    assert_eq!(codex.stdout, b"{}\n");
    assert!(!codex.stderr.is_empty());
    assert_eq!(antigravity.status.code(), Some(0));
    assert_eq!(json_response(&antigravity)?, json!({}));
    assert!(!antigravity.stderr.is_empty());
    Ok(())
}

#[test]
fn mcp_startup_errors_use_stderr_before_the_first_frame() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let mut command = sandbox.command();
    command.env_remove("SYSTEMONE_MODEL_URL").arg("mcp");

    // Act
    let output = run_input(command, b"")?;
    let failure: Value = serde_json::from_slice(&output.stderr)?;

    // Assert
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty());
    assert_eq!(failure["error"]["code"], "SCORER_CONFIG_INVALID");
    Ok(())
}

fn mcp(sandbox: &Sandbox, protocol: &str) -> TestResult<Vec<Value>> {
    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":protocol}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        tool(3, "search_skills", json!({"query":"PDF tables"})),
        tool(4, "load_skill", json!({"skill_id":"pdf-extract"})),
        tool(
            5,
            "read_skill_resource",
            json!({"skill_id":"pdf-extract","path":"references/format.md"}),
        ),
        tool(6, "skill_status", json!({})),
    ];
    let input: String = messages
        .iter()
        .map(|message| format!("{message}\n"))
        .collect();
    let mut command = sandbox.command();
    command.args(["mcp"]);
    let output = run_input(command, input.as_bytes())?;
    Ok(String::from_utf8(output.stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

fn tool(id: u32, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
}

#[test]
fn mcp_current_and_legacy_read_the_cli_index_without_binding() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    let index = sandbox.run(&["index", "refresh"])?;
    sandbox.write(
        "config/skill-issue/config.toml",
        "[scorer]\nenabled = false\n",
    )?;

    // Act
    let current = mcp(&sandbox, "2025-06-18")?;
    let legacy = mcp(&sandbox, "2025-03-26")?;

    // Assert
    assert!(index.status.success());
    assert_eq!(current[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        current[2]["result"]["structuredContent"]["results"][0]["skill_id"],
        "pdf-extract"
    );
    assert_eq!(
        current[3]["result"]["structuredContent"]["session_binding"],
        "unbound"
    );
    assert_eq!(
        current[4]["result"]["structuredContent"]["content"],
        "# CSV\nUse commas.\n"
    );
    assert_eq!(current[5]["result"]["isError"], false);
    assert_eq!(legacy[0]["result"]["protocolVersion"], "2025-03-26");
    assert!(legacy[3]["result"].get("structuredContent").is_none());
    assert_eq!(legacy[3]["result"]["isError"], false);
    Ok(())
}
