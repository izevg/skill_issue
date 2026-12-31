use serde_json::{Value, json};

use crate::support::{Sandbox, TestResult, json_response, loopback_response, run_input};

#[test]
fn unsupported_mcp_flag_and_unknown_hook_harness_are_usage_errors() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;

    // Act
    let mcp = sandbox.run(&["mcp", "--json"])?;
    let hook = sandbox.run(&["hook", "unknown-harness"])?;
    let failure: Value = serde_json::from_slice(&mcp.stderr)?;

    // Assert
    assert_eq!(mcp.status.code(), Some(2));
    assert_eq!(hook.status.code(), Some(2));
    assert!(mcp.stdout.is_empty());
    assert!(hook.stdout.is_empty());
    assert_eq!(failure["error"]["code"], "INVALID_ARGS");
    assert!(String::from_utf8(hook.stderr)?.contains("INVALID_ARGS"));
    Ok(())
}

#[test]
fn claimed_launcher_binding_is_rejected_in_cli_and_mcp() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let marker = "unverified-fixture-token";
    let mut cli = sandbox.command();
    let mut mcp = sandbox.command();
    cli.env("SKILL_ISSUE_SESSION_TOKEN", marker).args([
        "skills",
        "lookup",
        "PDF",
        "--offline",
        "--json",
    ]);
    mcp.env("SKILL_ISSUE_SESSION_TOKEN", marker).arg("mcp");

    // Act
    let cli = cli.output()?;
    let mcp = mcp.output()?;
    let envelope: Value = serde_json::from_slice(&mcp.stderr)?;

    // Assert
    assert_eq!(cli.status.code(), Some(9));
    assert_eq!(mcp.status.code(), Some(9));
    assert_eq!(
        json_response(&cli)?["error"]["code"],
        "SESSION_BINDING_CONFLICT"
    );
    assert_eq!(envelope["error"]["code"], "SESSION_BINDING_CONFLICT");
    assert!(mcp.stdout.is_empty());
    assert!(!String::from_utf8(mcp.stderr)?.contains(marker));
    assert!(!String::from_utf8(cli.stdout)?.contains(marker));
    Ok(())
}

#[test]
fn strict_doctor_returns_the_single_failed_probe_report() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let (url, server) = loopback_response("500 Internal Server Error", b"{}")?;
    let mut command = sandbox.command();
    command
        .env("SYSTEMONE_MODEL_URL", url)
        .args(["doctor", "--strict", "--json"]);

    // Act
    let output = command.output()?;
    let request = server
        .join()
        .map_err(|_| "Doctor fixture server failed")??;
    let payload = json_response(&output)?;
    let report = &payload["error"]["details"]["report"];

    // Assert
    assert_eq!(request, "POST /api/v1/decisions HTTP/1.1\r\n");
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(payload["error"]["code"], "SCORER_UNAVAILABLE");
    assert_eq!(report["schema_version"], "1");
    assert_eq!(report["store_healthy"], true);
    assert_eq!(report["model_pin"], "fixture@1.0.0");
    assert_eq!(report["posts_sent"], 1);
    assert_eq!(
        report["probe"],
        json!({"status":"degraded","reason":"transport"})
    );
    assert!(report["effective_invocation"].is_object());
    Ok(())
}

#[test]
fn content_windows_reject_unguarded_offsets_invalid_digests_and_out_of_range_sizes() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.run(&["index", "refresh"])?;
    let uppercase = format!("sha256:{}", "A".repeat(64));
    let load = ["skills", "load", "pdf-extract", "--json"];
    let resource = [
        "skills",
        "resource",
        "pdf-extract",
        "--path",
        "references/format.md",
        "--json",
    ];
    let cases = [
        [load.as_slice(), &["--offset-bytes", "1"]].concat(),
        [load.as_slice(), &["--expected-fingerprint", "plaintext"]].concat(),
        [resource.as_slice(), &["--expected-fingerprint", &uppercase]].concat(),
        [load.as_slice(), &["--max-bytes", "1023"]].concat(),
        [load.as_slice(), &["--max-bytes", "262145"]].concat(),
        [resource.as_slice(), &["--max-bytes", "1023"]].concat(),
        [resource.as_slice(), &["--max-bytes", "131073"]].concat(),
    ];

    // Act
    let outcomes = cases
        .iter()
        .map(|args| sandbox.run(args))
        .collect::<TestResult<Vec<_>>>()?;
    let errors = outcomes
        .iter()
        .map(json_response)
        .collect::<TestResult<Vec<_>>>()?;

    // Assert
    assert!(
        outcomes
            .iter()
            .all(|output| output.status.code() == Some(2))
    );
    assert!(
        errors
            .iter()
            .all(|value| value["error"]["code"] == "INVALID_ARGS")
    );
    Ok(())
}

#[test]
fn path_and_section_narrow_an_ambiguous_resource_lookup() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.write(
        ".agents/skills/pdf-extract/references/other.md",
        "# CSV\nUse semicolons.\n",
    )?;
    sandbox.run(&["index", "refresh"])?;
    let base = [
        "skills",
        "resource",
        "pdf-extract",
        "--section",
        "CSV",
        "--json",
    ];

    // Act
    let ambiguous = sandbox.run(&base)?;
    let selected = sandbox.run(&[base.as_slice(), &["--path", "references/format.md"]].concat())?;

    // Assert
    assert_eq!(ambiguous.status.code(), Some(9));
    assert_eq!(
        json_response(&ambiguous)?["error"]["code"],
        "AMBIGUOUS_RESOURCE"
    );
    assert!(selected.status.success());
    assert!(
        json_response(&selected)?["content"]
            .as_str()
            .is_some_and(|text| text.contains("Use commas"))
    );
    Ok(())
}

#[test]
fn lookup_defaults_to_ten_matching_skills() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    (0..11)
        .map(|n| {
            sandbox.write(
        &format!(".agents/skills/pdf-{n:02}/SKILL.md"),
        format!("---\nname: pdf-{n:02}\ndescription: Extract PDF tables.\nkeywords: [pdf]\n---\n"),
    )
        })
        .collect::<TestResult<Vec<_>>>()?;
    sandbox.run(&["index", "refresh"])?;

    // Act
    let result = sandbox.run(&["skills", "lookup", "PDF", "--offline", "--json"])?;
    let report = json_response(&result)?;

    // Assert
    assert_eq!(result.status.code(), Some(0));
    assert_eq!(report["count"], 10);
    assert_eq!(report["results"].as_array().map(Vec::len), Some(10));
    Ok(())
}

#[test]
fn live_codex_hook_creates_session_scores_prompt_and_emits_recommendation() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    sandbox.skill()?;
    sandbox.run(&["index", "refresh"])?;
    let (url, server) = loopback_response(
        "200 OK",
        br#"{"answers":{"s0":{"type":"noul","noul":0.95}}}"#,
    )?;
    let cwd = sandbox.project().to_string_lossy().into_owned();
    let start_payload = json!({
        "hook_event_name": "SessionStart",
        "session_id": "codex-live-1",
        "cwd": cwd,
        "source": "startup"
    })
    .to_string();
    let prompt_payload = json!({
        "hook_event_name": "UserPromptSubmit",
        "session_id": "codex-live-1",
        "cwd": sandbox.project().to_string_lossy(),
        "prompt": "Extract PDF tables into CSV format",
        "turn_id": "turn-1"
    })
    .to_string();

    // Act
    let mut start_cmd = sandbox.command();
    start_cmd
        .env("SYSTEMONE_MODEL_URL", &url)
        .args(["hook", "codex"]);
    let start_out = run_input(start_cmd, start_payload.as_bytes())?;

    let mut prompt_cmd = sandbox.command();
    prompt_cmd
        .env("SYSTEMONE_MODEL_URL", &url)
        .args(["hook", "codex"]);
    let prompt_out = run_input(prompt_cmd, prompt_payload.as_bytes())?;
    let request = server.join().map_err(|_| "scorer fixture failed")??;
    let status_out = sandbox.run(&["session", "status", "--json"])?;
    let hook_reply = json_response(&prompt_out)?;
    let status_json = json_response(&status_out)?;

    // Assert
    assert_eq!(start_out.status.code(), Some(0));
    assert_eq!(prompt_out.status.code(), Some(0));
    assert_eq!(request, "POST /api/v1/decisions HTTP/1.1\r\n");
    assert!(
        hook_reply["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .is_some_and(|text| text.contains("pdf-extract"))
    );
    assert_eq!(status_json["sessions"].as_array().map(Vec::len), Some(1));
    assert_eq!(status_json["sessions"][0]["harness_id"], "codex");
    assert_eq!(
        status_json["sessions"][0]["host_session_id"],
        "codex-live-1"
    );
    Ok(())
}

#[test]
fn unreadable_commondir_reports_degraded_scope_only_on_stderr() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let gitdir = sandbox.path().join("private/.git/worktrees/test");
    std::fs::create_dir_all(gitdir.join("commondir"))?;
    std::fs::write(
        sandbox.project().join(".git"),
        format!("gitdir: {}", gitdir.display()),
    )?;
    let payload = json!({
        "hook_event_name":"SessionStart", "session_id":"worktree-io",
        "cwd": sandbox.project(), "source":"startup"
    });
    let mut cmd = sandbox.command();
    cmd.args(["hook", "codex"]);

    // Act
    let out = run_input(cmd, &serde_json::to_vec(&payload)?)?;
    let stderr = String::from_utf8(out.stderr)?;

    // Assert
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(stderr.contains("git_scope_degraded stage=commondir_read"));
    assert!(!stderr.contains("private"));
    Ok(())
}
