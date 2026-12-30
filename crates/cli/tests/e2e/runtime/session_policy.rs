use serde_json::{Value, json};
use skill_issue_domain::activation::{SESSION_START_SKILL_POLICY, session_start_policy_with_token};
use skill_issue_domain::identity::is_valid_session_token;

use crate::support::{Sandbox, TestResult, run_input};

fn invoke_hook_raw(
    sandbox: &Sandbox,
    harness: &str,
    payload: &Value,
) -> TestResult<(String, String)> {
    let mut cmd = sandbox.command();
    cmd.args(["hook", harness]);
    let output = run_input(cmd, &serde_json::to_vec(payload)?)?;
    assert_eq!(output.status.code(), Some(0));
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
    ))
}

fn invoke_hook(sandbox: &Sandbox, harness: &str, payload: &Value) -> TestResult<(Value, String)> {
    let (stdout, stderr) = invoke_hook_raw(sandbox, harness, payload)?;
    Ok((serde_json::from_str(&stdout)?, stderr))
}

fn extract_token(policy_text: &str) -> TestResult<String> {
    let suffix = policy_text
        .strip_prefix(SESSION_START_SKILL_POLICY)
        .ok_or("policy missing canonical prefix")?;
    let token = suffix
        .strip_prefix("Session delivery token: ")
        .and_then(|rest| rest.strip_suffix(" (pass as session_token to load_skill).\n"))
        .ok_or("policy missing session delivery token line")?;
    assert!(is_valid_session_token(token));
    Ok(token.to_owned())
}

fn policy_pointer(harness: &str) -> &'static str {
    match harness {
        "cursor" => "/additional_context",
        "antigravity" => "/injectSteps/0/systemMessage/systemMessage",
        "opencode" | "hermes" | "pi" | "openclaw" => "/model_text",
        _ => "/hookSpecificOutput/additionalContext",
    }
}

fn expected_policy_frame(harness: &str, model_text: &str) -> Value {
    match harness {
        "cursor" => json!({"additional_context": model_text}),
        "antigravity" => {
            json!({"injectSteps":[{"systemMessage":{"systemMessage":model_text}}],"terminationBehavior":""})
        }
        "opencode" | "hermes" | "pi" | "openclaw" => {
            json!({"v":1,"block":false,"model_text":model_text})
        }
        _ => {
            json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":model_text}})
        }
    }
}

#[test]
fn cli_session_start_emits_policy_json_for_all_command_and_plugin_harnesses() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let cwd = sandbox.project().to_string_lossy().into_owned();
    let cases = [
        (
            "codex",
            json!({"hook_event_name":"SessionStart","session_id":"s-codex","cwd":cwd,"source":"startup"}),
        ),
        (
            "claude",
            json!({"hook_event_name":"SessionStart","session_id":"s-claude","cwd":cwd,"source":"startup"}),
        ),
        (
            "qoder",
            json!({"hook_event_name":"SessionStart","session_id":"s-qoder","cwd":cwd,"source":"startup"}),
        ),
        (
            "zcode",
            json!({"hook_event_name":"SessionStart","session_id":"s-zcode","cwd":cwd,"source":"startup"}),
        ),
        (
            "kimi",
            json!({"hook_event_name":"SessionStart","session_id":"s-kimi","cwd":cwd,"source":"startup"}),
        ),
        (
            "cursor",
            json!({"hook_event_name":"sessionStart","conversation_id":"s-cursor","workspace_roots":[cwd],"source":"startup"}),
        ),
        (
            "antigravity",
            json!({"hookEventName":"SessionStart","conversationId":"s-agy","workspacePaths":[cwd],"source":"startup"}),
        ),
        (
            "opencode",
            json!({"v":1,"event":"start","session_id":"s-oc","cwd":cwd,"source":"startup"}),
        ),
        (
            "hermes",
            json!({"v":1,"event":"start","session_id":"s-hermes","cwd":cwd,"source":"startup"}),
        ),
        (
            "pi",
            json!({"v":1,"event":"start","session_id":"s-pi","cwd":cwd,"source":"startup"}),
        ),
        (
            "openclaw",
            json!({"v":1,"event":"start","session_id":"s-claw","cwd":cwd,"source":"startup"}),
        ),
    ];

    // Act / Assert
    for (harness, payload) in cases {
        let (frame, stderr) = invoke_hook(&sandbox, harness, &payload)?;
        let text = frame
            .pointer(policy_pointer(harness))
            .and_then(Value::as_str)
            .ok_or("missing policy text")?;
        let token = extract_token(text)?;
        let expected =
            expected_policy_frame(harness, &session_start_policy_with_token(Some(&token)));
        assert_eq!((frame, stderr), (expected, String::new()));
    }
    Ok(())
}

#[test]
fn cli_session_resume_clear_and_compact_emit_policy_even_on_fresh_store() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let cwd = sandbox.project().to_string_lossy().into_owned();
    let cases = [
        (
            "codex",
            json!({"hook_event_name":"SessionStart","session_id":"fresh-resume","cwd":cwd,"source":"resume"}),
        ),
        (
            "codex",
            json!({"hook_event_name":"SessionStart","session_id":"fresh-clear","cwd":cwd,"source":"clear"}),
        ),
        (
            "codex",
            json!({"hook_event_name":"SessionStart","session_id":"fresh-compact","cwd":cwd,"source":"compact"}),
        ),
        (
            "claude",
            json!({"hook_event_name":"SessionStart","session_id":"fresh-claude-compact","cwd":cwd,"source":"compact"}),
        ),
    ];
    let claude_precompact = json!({"hook_event_name":"PreCompact","session_id":"fresh-claude-compact","cwd":cwd,"trigger":"auto"});

    // Act
    let precompact = invoke_hook_raw(&sandbox, "claude", &claude_precompact)?;
    let actual = cases
        .iter()
        .map(|(harness, payload)| invoke_hook(&sandbox, harness, payload))
        .collect::<TestResult<Vec<_>>>()?;

    // Assert
    assert_eq!(precompact, (String::new(), String::new()));
    for (frame, stderr) in actual {
        let text = frame
            .pointer("/hookSpecificOutput/additionalContext")
            .and_then(Value::as_str)
            .ok_or("missing additionalContext")?;
        let token = extract_token(text)?;
        assert_eq!(
            (frame, stderr),
            (
                expected_policy_frame("codex", &session_start_policy_with_token(Some(&token))),
                String::new()
            )
        );
    }
    Ok(())
}
