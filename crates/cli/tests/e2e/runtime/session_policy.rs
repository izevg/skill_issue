use serde_json::{Value, json};
use skill_issue_harness::SESSION_START_SKILL_POLICY;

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

#[test]
fn cli_session_start_emits_policy_json_for_all_command_and_plugin_harnesses() -> TestResult {
    // Arrange
    let sandbox = Sandbox::new()?;
    let cwd = sandbox.project().to_string_lossy().into_owned();
    let cases = [
        (
            "codex",
            json!({"hook_event_name":"SessionStart","session_id":"s-codex","cwd":cwd,"source":"startup"}),
            json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":SESSION_START_SKILL_POLICY}}),
        ),
        (
            "claude",
            json!({"hook_event_name":"SessionStart","session_id":"s-claude","cwd":cwd,"source":"startup"}),
            json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":SESSION_START_SKILL_POLICY}}),
        ),
        (
            "qoder",
            json!({"hook_event_name":"SessionStart","session_id":"s-qoder","cwd":cwd,"source":"startup"}),
            json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":SESSION_START_SKILL_POLICY}}),
        ),
        (
            "zcode",
            json!({"hook_event_name":"SessionStart","session_id":"s-zcode","cwd":cwd,"source":"startup"}),
            json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":SESSION_START_SKILL_POLICY}}),
        ),
        (
            "kimi",
            json!({"hook_event_name":"SessionStart","session_id":"s-kimi","cwd":cwd,"source":"startup"}),
            json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":SESSION_START_SKILL_POLICY}}),
        ),
        (
            "cursor",
            json!({"hook_event_name":"sessionStart","conversation_id":"s-cursor","workspace_roots":[cwd],"source":"startup"}),
            json!({"additional_context":SESSION_START_SKILL_POLICY}),
        ),
        (
            "antigravity",
            json!({"hookEventName":"SessionStart","conversationId":"s-agy","workspacePaths":[cwd],"source":"startup"}),
            json!({"injectSteps":[{"systemMessage":{"systemMessage":SESSION_START_SKILL_POLICY}}],"terminationBehavior":""}),
        ),
        (
            "opencode",
            json!({"v":1,"event":"start","session_id":"s-oc","cwd":cwd,"source":"startup"}),
            json!({"v":1,"block":false,"model_text":SESSION_START_SKILL_POLICY}),
        ),
        (
            "hermes",
            json!({"v":1,"event":"start","session_id":"s-hermes","cwd":cwd,"source":"startup"}),
            json!({"v":1,"block":false,"model_text":SESSION_START_SKILL_POLICY}),
        ),
        (
            "pi",
            json!({"v":1,"event":"start","session_id":"s-pi","cwd":cwd,"source":"startup"}),
            json!({"v":1,"block":false,"model_text":SESSION_START_SKILL_POLICY}),
        ),
        (
            "openclaw",
            json!({"v":1,"event":"start","session_id":"s-claw","cwd":cwd,"source":"startup"}),
            json!({"v":1,"block":false,"model_text":SESSION_START_SKILL_POLICY}),
        ),
    ];

    // Act
    let actual = cases
        .iter()
        .map(|(harness, payload, _)| invoke_hook(&sandbox, harness, payload))
        .collect::<TestResult<Vec<_>>>()?;

    // Assert
    let expected: Vec<_> = cases
        .into_iter()
        .map(|(_, _, frame)| (frame, String::new()))
        .collect();
    assert_eq!(actual, expected);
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
    let expected_frame = json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": SESSION_START_SKILL_POLICY
        }
    });
    assert_eq!(precompact, (String::new(), String::new()));
    assert_eq!(actual, vec![(expected_frame, String::new()); 4]);
    Ok(())
}
