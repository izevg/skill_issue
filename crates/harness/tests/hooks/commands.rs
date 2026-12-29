use serde_json::{Value, json};
use skill_issue_harness::{
    ALL_HARNESSES, HarnessId::*, PayloadError, SkillEvent, SkillOutcome, adapter_for,
};

use super::{parse, path_fixture::native_path, recommend, render};

#[test]
fn codex_prompt_keeps_correlation_and_specific_context() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let adapter = adapter_for(Codex);
    let input = r#"{"hook_event_name":"UserPromptSubmit","session_id":"S","turn_id":"T","prompt":"Optimize SQL"}"#;

    // Act
    let event = adapter.parse_event(input)?;
    let response = adapter.render(&event, &recommend());

    // Assert
    assert_eq!(prompt_details(&event), Some(("Optimize SQL", "T")));
    assert_eq!(
        serde_json::from_str::<Value>(&response.stdout)?,
        json!({
            "hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"Load sql-opt using load_skill."}
        })
    );
    assert_eq!(response.stderr, "");
    Ok(())
}

fn prompt_details(event: &SkillEvent) -> Option<(&str, &str)> {
    match event {
        SkillEvent::PromptSubmit {
            prompt,
            turn_id: Some(turn),
            ..
        } => Some((prompt, turn)),
        _ => None,
    }
}

#[test]
fn antigravity_preinvocation_uses_protojson() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hookEventName":"PreInvocation","conversationId":"c","lastUserInput":"Optimize SQL","invocationNum":9}"#;

    // Act
    let response = render(Antigravity, input, recommend())?;

    // Assert
    assert_eq!(
        serde_json::from_str::<Value>(&response.stdout)?,
        json!({
            "injectSteps":[{"systemMessage":{"systemMessage":"Load sql-opt using load_skill."}}],
            "terminationBehavior":""
        })
    );
    assert!(response.stdout.ends_with('\n'));
    Ok(())
}

#[test]
fn antigravity_stop_gates_eligibility_but_never_blocks() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let adapter = adapter_for(Antigravity);
    let input = r#"{"hookEventName":"Stop","conversationId":"c","fullyIdle":true,"terminationReason":"NO_TOOL_CALL","continuationActive":true}"#;

    // Act
    let event = adapter.parse_event(input)?;
    let response = adapter.render(&event, &recommend());

    // Assert
    assert!(matches!(
        event,
        SkillEvent::Stop {
            eligible: true,
            already_continuing: true,
            ..
        }
    ));
    assert_eq!(response.stdout, "{\"decision\":\"allow\"}\n");
    Ok(())
}

#[test]
fn antigravity_non_idle_stop_is_ineligible() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hookEventName":"Stop","conversationId":"c","fullyIdle":false,"terminationReason":"NO_TOOL_CALL"}"#;

    // Act
    let event = parse(Antigravity, input)?;

    // Assert
    assert!(matches!(
        event,
        SkillEvent::Stop {
            eligible: false,
            ..
        }
    ));
    Ok(())
}

#[test]
fn antigravity_ignores_non_observation_hooks() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hookEventName":"PostInvocation","conversationId":"c"}"#;

    // Act
    let event = parse(Antigravity, input)?;

    // Assert
    assert_eq!(
        event,
        SkillEvent::Ignore {
            drop_reason: "unsupported_hook_event"
        }
    );
    Ok(())
}

#[test]
fn claude_user_notice_is_user_only() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hook_event_name":"SessionStart","source":"startup"}"#;

    // Act
    let response = render(
        Claude,
        input,
        SkillOutcome::UserNotice {
            user_text: "Update available".into(),
        },
    )?;

    // Assert
    assert_eq!(
        serde_json::from_str::<Value>(&response.stdout)?,
        json!({"systemMessage":"Update available"})
    );
    Ok(())
}

#[test]
fn cursor_shell_and_edits_have_distinct_output_channels() -> Result<(), Box<dyn std::error::Error>>
{
    // Arrange
    let shell =
        r#"{"hook_event_name":"postToolUse","tool_name":"Shell","tool_input":{"command":"ls"}}"#;
    let edit = r#"{"hook_event_name":"afterFileEdit","file_path":"/proj/README.md"}"#;

    // Act
    let shell_reply = render(Cursor, shell, recommend())?;
    let edit_reply = render(Cursor, edit, recommend())?;

    // Assert
    assert_eq!(
        serde_json::from_str::<Value>(&shell_reply.stdout)?,
        json!({"additional_context":"Load sql-opt using load_skill."})
    );
    assert_eq!(edit_reply.stdout, "");
    Ok(())
}

#[test]
fn kimi_disables_stdout_push() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input =
        r#"{"hook_event_name":"PostToolUse","tool_name":"Shell","tool_input":{"command":"ls"}}"#;

    // Act
    let response = render(Kimi, input, recommend())?;

    // Assert
    assert_eq!(response.stdout, "");
    assert_eq!(response.stderr, "");
    Ok(())
}

#[test]
fn read_metadata_precludes_full_delivery() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hook_event_name":"PostToolUse","tool_name":"Read","cwd":"/proj","truncated":false,"tool_input":{"file_path":"SKILL.md","limit":12},"tool_response":{"truncated":true}}"#;

    // Act
    let event = parse(Claude, input)?;

    // Assert
    assert_eq!(
        windowed_read(&event),
        Some(vec![native_path("/proj/SKILL.md")])
    );
    Ok(())
}

#[test]
fn antigravity_native_read_preserves_range_and_truncation() -> Result<(), Box<dyn std::error::Error>>
{
    // Arrange
    let input = r#"{"hookEventName":"PostToolUse","conversationId":"c","toolCall":{"name":"view_file","args":{"AbsolutePath":"/proj/SKILL.md","StartLine":3}},"toolResult":{"isTruncated":true}}"#;

    // Act
    let event = parse(Antigravity, input)?;

    // Assert
    assert_eq!(
        windowed_read(&event),
        Some(vec![native_path("/proj/SKILL.md")])
    );
    Ok(())
}

fn windowed_read(event: &SkillEvent) -> Option<Vec<std::path::PathBuf>> {
    match event {
        SkillEvent::ToolObserved {
            truncated: Some(true),
            ranged_or_partial: Some(true),
            paths,
            ..
        } => Some(paths.iter().map(std::path::PathBuf::from).collect()),
        _ => None,
    }
}

#[test]
fn qoder_shell_keeps_native_command_workdir_and_failure_status()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hook_event_name":"PostToolUse","tool_name":"Bash","cwd":"/proj","tool_input":{"command":"cat src/db.rs","workdir":"subdir"},"tool_result":{"exit_code":2}}"#;

    // Act
    let event = parse(Qoder, input)?;

    // Assert
    assert_eq!(
        shell_facts(&event),
        Some(("cat src/db.rs", native_path("/proj/subdir"), true))
    );
    Ok(())
}

fn shell_facts(event: &SkillEvent) -> Option<(&str, std::path::PathBuf, bool)> {
    match event {
        SkillEvent::ToolObserved {
            hint,
            command: Some(command),
            is_error,
            ..
        } => Some((command, hint.cwd.as_deref()?.into(), *is_error)),
        _ => None,
    }
}

#[test]
fn compact_events_keep_host_reason() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let start = r#"{"hook_event_name":"SessionStart","source":"compact","session_id":"s"}"#;
    let precompact = r#"{"hook_event_name":"PreCompact","trigger":"manual","session_id":"s"}"#;

    // Act
    let events = [
        parse(Codex, start)?,
        parse(Qoder, start)?,
        parse(Claude, precompact)?,
    ];

    // Assert
    let reasons = events.each_ref().map(|event| compact_reason(event));
    assert_eq!(reasons, [Some("compact"), Some("compact"), Some("manual")]);
    Ok(())
}

fn compact_reason(event: &SkillEvent) -> Option<&str> {
    let SkillEvent::Compact { reason, .. } = event else {
        return None;
    };
    Some(reason)
}

#[test]
fn malformed_inputs_fail_open_for_all_hosts() {
    // Arrange
    let frame = "{";
    let diagnostic = PayloadError::InvalidJson.to_string();

    // Act
    let calls = ALL_HARNESSES.map(|id| {
        let adapter = adapter_for(id);
        (
            adapter.parse_event(frame),
            adapter.fail_open(None, &diagnostic),
        )
    });

    // Assert
    assert_eq!(
        calls.each_ref().map(|(event, _)| event.as_ref().err()),
        [Some(&PayloadError::InvalidJson); 11]
    );
    assert_eq!(calls.each_ref().map(|(_, out)| out.exit_code), [0; 11]);
    assert_eq!(
        calls.each_ref().map(|(_, out)| out.stderr.as_str()),
        ["skill-issue: invalid hook JSON payload\n"; 11]
    );
    assert_eq!(
        calls.each_ref().map(|(_, out)| out.stdout.as_str()),
        [
            "",
            "{}\n",
            "",
            "",
            "",
            "",
            "",
            "{\"v\":1,\"block\":false}\n",
            "{\"v\":1,\"block\":false}\n",
            "{\"v\":1,\"block\":false}\n",
            "{\"v\":1,\"block\":false}\n",
        ]
    );
}
