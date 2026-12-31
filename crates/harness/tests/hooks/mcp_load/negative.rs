use serde_json::{Value, json};
use skill_issue_application::push::McpLoadSkillObservation;
use skill_issue_harness::{HarnessId::*, SkillEvent};

use super::{Error, mcp_obs, sample_load_json};
use crate::parse;

fn parse_codex_response(
    tool_response: Value,
    tool_result: Option<Value>,
) -> Result<McpLoadSkillObservation, Error> {
    let mut frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-neg",
        "cwd": "/proj",
        "tool_name": "mcp__skill_issue__load_skill",
        "tool_use_id": "call-neg",
        "tool_input": {"skill_id": "pdf-extract"},
        "tool_response": tool_response
    });
    if let Some(result) = tool_result {
        frame["tool_result"] = result;
    }
    let event = parse(Codex, &frame.to_string())?;
    Ok(mcp_obs(&event)
        .ok_or("expected MCP load observation")?
        .clone())
}

fn wrapped_response_with(key: &str, value: Value) -> Value {
    let mut obj = json!({
        "content": [{"type": "text", "text": sample_load_json(false).to_string()}]
    });
    obj[key] = value;
    obj
}

fn content_item_with(key: &str, value: Value) -> Value {
    let mut item = json!({"type": "text", "text": sample_load_json(false).to_string()});
    item[key] = value;
    json!({"content": [item]})
}

#[test]
fn response_partial_flag_is_preserved_with_valid_bytes() -> Result<(), Error> {
    // Arrange
    let response = wrapped_response_with("partial", json!(true));

    // Act
    let obs = parse_codex_response(response, None)?;

    // Assert
    assert_eq!(obs.ranged_or_partial, Some(true));
    Ok(())
}

#[test]
fn response_ranged_or_partial_flag_is_preserved_with_valid_bytes() -> Result<(), Error> {
    // Arrange
    let response = wrapped_response_with("ranged_or_partial", json!(true));

    // Act
    let obs = parse_codex_response(response, None)?;

    // Assert
    assert_eq!(obs.ranged_or_partial, Some(true));
    Ok(())
}

#[test]
fn response_nonzero_exit_code_marks_observation_errored() -> Result<(), Error> {
    // Arrange
    let response = wrapped_response_with("exit_code", json!(1));

    // Act
    let obs = parse_codex_response(response, None)?;

    // Assert
    assert!(obs.is_error);
    Ok(())
}

#[test]
fn content_item_truncated_flag_marks_observation_truncated() -> Result<(), Error> {
    // Arrange
    let response = content_item_with("truncated", json!(true));

    // Act
    let obs = parse_codex_response(response, None)?;

    // Assert
    assert_eq!(obs.truncated, Some(true));
    Ok(())
}

#[test]
fn content_item_is_error_flag_marks_observation_errored() -> Result<(), Error> {
    // Arrange
    let response = content_item_with("isError", json!(true));

    // Act
    let obs = parse_codex_response(response, None)?;

    // Assert
    assert!(obs.is_error);
    Ok(())
}

#[test]
fn simultaneous_failed_tool_result_invalidates_valid_tool_response() -> Result<(), Error> {
    // Arrange
    let response = wrapped_response_with("isError", json!(false));
    let failed_result = Some(json!({"is_error": true, "exit_code": 2}));

    // Act
    let obs = parse_codex_response(response, failed_result)?;

    // Assert
    assert!(obs.is_error);
    assert_eq!(obs.response, None);
    Ok(())
}

#[test]
fn truncated_content_text_never_falls_back_to_structured_content() -> Result<(), Error> {
    // Arrange
    let response = json!({
        "content": [{"type": "text", "text": "{\"schema_version\":\"1\",\"content\":\"...[truncated]"}],
        "structuredContent": sample_load_json(false),
        "isError": false
    });

    // Act
    let obs = parse_codex_response(response, None)?;

    // Assert
    assert!(obs.has_raw_response);
    assert_eq!(obs.response, None);
    assert_eq!(obs.ranged_or_partial, None);
    assert_eq!(obs.diagnostic, Some("malformed_mcp_text_json"));
    Ok(())
}

#[test]
fn unreadable_non_object_tool_input_sets_input_conflict() -> Result<(), Error> {
    // Arrange
    let frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-bad-in",
        "cwd": "/proj",
        "tool_name": "mcp__skill_issue__load_skill",
        "tool_use_id": "call-bad-in",
        "tool_input": "{not-json",
        "tool_response": sample_load_json(false)
    });

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;

    // Assert
    assert!(obs.input_conflict);
    assert_eq!(obs.diagnostic, Some("malformed_tool_input"));
    Ok(())
}

#[test]
fn unrelated_gateway_server_with_non_skill_issue_response_is_ignored() -> Result<(), Error> {
    // Arrange
    let frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-other",
        "cwd": "/proj",
        "tool_name": "mcp__other_server__load_skill",
        "tool_use_id": "call-other",
        "tool_input": {"skill_id": "pdf-extract"},
        "tool_response": {"ok": true}
    });

    // Act
    let event = parse(Codex, &frame.to_string())?;

    // Assert
    assert_eq!(
        event,
        SkillEvent::Ignore {
            drop_reason: "unsupported_tool"
        }
    );
    Ok(())
}

#[test]
fn conflicting_tool_ids_are_rejected_before_dispatch() {
    let frame = json!({
        "hook_event_name":"PostToolUse", "session_id":"host", "cwd":"/proj",
        "tool_name":"load_skill", "tool_use_id":"call-a", "tool_id":"call-b",
        "tool_input":{"skill_id":"pdf-extract"}, "tool_response":sample_load_json(false)
    });

    let event = parse(Codex, &frame.to_string());

    assert!(event.is_err());
}

#[test]
fn dual_exit_codes_preserve_failure() -> Result<(), Error> {
    let response = json!({"result":sample_load_json(false),"exit_code":0,"exitCode":1});

    let observation = parse_codex_response(response, None)?;

    assert!(observation.is_error);
    Ok(())
}

#[test]
fn nested_tool_call_failure_is_not_masked_by_a_clean_response() -> Result<(), Error> {
    let frame = json!({
        "hookEventName":"PostToolUse", "conversationId":"agy", "workspacePaths":["/proj"],
        "toolCall": {"id":"call", "name":"load_skill", "args":{"skill_id":"pdf-extract"},
                     "exit_code":0, "exitCode":1},
        "toolResult":sample_load_json(false)
    });

    let event = parse(Antigravity, &frame.to_string())?;
    let observation = mcp_obs(&event).ok_or("missing observation")?;

    assert!(observation.is_error);
    Ok(())
}
