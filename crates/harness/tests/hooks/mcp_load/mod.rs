mod carriers;
mod negative;

use serde_json::{Value, json};
use skill_issue_application::push::McpLoadSkillObservation;
use skill_issue_harness::{HarnessId::*, SkillEvent};

use crate::parse;

type Error = Box<dyn std::error::Error>;

pub(super) fn sample_load_json(truncated: bool) -> Value {
    let body = "---\nname: pdf-extract\n---\n# PDF\n";
    json!({
        "schema_version": "1",
        "session_binding": "unbound",
        "scope_root_id": "global",
        "skill_id": "pdf-extract",
        "content": body,
        "content_fingerprint": "sha256:fp-pdf",
        "file_sha256": "sha256:file-pdf",
        "total_bytes": body.len(),
        "offset_bytes": 0,
        "returned_bytes": body.len(),
        "next_offset": null,
        "truncated": truncated
    })
}

pub(super) fn mcp_obs(event: &SkillEvent) -> Option<&McpLoadSkillObservation> {
    match event {
        SkillEvent::ToolObserved { mcp_load, .. } => mcp_load.as_deref(),
        _ => None,
    }
}

#[test]
fn codex_parses_mcp_wrapped_content_text_load_skill() -> Result<(), Error> {
    // Arrange
    let load = sample_load_json(false);
    let frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-1",
        "cwd": "/proj",
        "tool_name": "mcp__skill_issue__load_skill",
        "tool_use_id": "call-1",
        "tool_input": {"skill_id": "pdf-extract"},
        "tool_response": {
            "content": [{"type": "text", "text": load.to_string()}],
            "isError": false
        }
    });

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;
    let payload = obs
        .response
        .as_ref()
        .ok_or("expected parsed load payload")?;

    // Assert
    assert_eq!(obs.requested_skill.as_deref(), Some("pdf-extract"));
    assert!(!obs.is_error);
    assert!(!obs.has_range);
    assert_eq!(payload.skill_id, "pdf-extract");
    assert_eq!(payload.session_binding, "unbound");
    assert_eq!(payload.next_offset, None);
    Ok(())
}

#[test]
fn claude_parses_mcp_content_array_and_gateway_prefixed_name() -> Result<(), Error> {
    // Arrange
    let load = sample_load_json(false);
    let frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "claude-1",
        "cwd": "/proj",
        "tool_name": "mcp__orca__load_skill",
        "tool_use_id": "call-2",
        "tool_input": {"skill_key": "pdf-extract"},
        "tool_response": [{"type": "text", "text": load.to_string()}]
    });

    // Act
    let event = parse(Claude, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;
    let payload = obs
        .response
        .as_ref()
        .ok_or("expected parsed load payload")?;

    // Assert
    assert_eq!(obs.requested_skill.as_deref(), Some("pdf-extract"));
    assert_eq!(payload.scope_root_id, "global");
    assert_eq!(payload.content_fingerprint, "sha256:fp-pdf");
    Ok(())
}

#[test]
fn antigravity_parses_direct_json_and_hyphenated_load_skill_name() -> Result<(), Error> {
    // Arrange
    let load = sample_load_json(false);
    let frame = json!({
        "hookEventName": "PostToolUse",
        "conversationId": "agy-1",
        "workspacePaths": ["/proj"],
        "toolCall": {
            "name": "mcp__skill-issue__load_skill",
            "id": "call-agy-1",
            "args": {"skill_id": "pdf-extract"}
        },
        "toolResult": load
    });

    // Act
    let event = parse(Antigravity, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;
    let payload = obs
        .response
        .as_ref()
        .ok_or("expected parsed load payload")?;

    // Assert
    assert_eq!(obs.requested_skill.as_deref(), Some("pdf-extract"));
    assert!(!obs.is_error);
    assert_eq!(payload.skill_id, "pdf-extract");
    Ok(())
}

#[test]
fn cursor_parses_dot_prefixed_load_skill_with_absent_response() -> Result<(), Error> {
    // Arrange
    let frame = json!({
        "hook_event_name": "postToolUse",
        "conversation_id": "cur-1",
        "workspace_roots": ["/proj"],
        "tool_name": "skill-issue.load_skill",
        "tool_use_id": "call-cur-1",
        "tool_input": {"skill_id": "pdf-extract"}
    });

    // Act
    let event = parse(Cursor, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;

    // Assert
    assert_eq!(obs.requested_skill.as_deref(), Some("pdf-extract"));
    assert!(!obs.has_raw_response);
    assert_eq!(obs.response, None);
    assert!(!obs.is_error);
    Ok(())
}

#[test]
fn stringified_tool_input_preserves_range_and_expected_fingerprint_selectors() -> Result<(), Error>
{
    // Arrange
    let pin = format!("sha256:{}", "a".repeat(64));
    let input_str =
        json!({"skill_id": "pdf-extract", "offset_bytes": 0, "expected_fingerprint": pin})
            .to_string();
    let frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-str-in",
        "cwd": "/proj",
        "tool_name": "mcp__skill_issue__load_skill",
        "tool_use_id": "call-str-in",
        "tool_input": input_str,
        "tool_response": sample_load_json(false)
    });

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;

    // Assert
    assert!(obs.has_range);
    assert_eq!(obs.expected_fingerprint.as_deref(), Some(pin.as_str()));
    assert!(!obs.input_conflict);
    Ok(())
}

#[test]
fn generic_gateway_schema_one_error_envelope_is_recognized() -> Result<(), Error> {
    // Arrange
    let err_json = json!({"schema_version": "1", "error": {"code": "SKILL_NOT_FOUND", "message": "not found", "retryable": false}}).to_string();
    let frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-gw-err",
        "cwd": "/proj",
        "tool_name": "mcp__orca__load_skill",
        "tool_use_id": "call-gw-err",
        "tool_input": {"skill_id": "pdf-extract"},
        "tool_response": {"content": [{"type": "text", "text": err_json}], "isError": true}
    });

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected recognized gateway error observation")?;

    // Assert
    assert!(obs.is_error);
    assert_eq!(obs.response, None);
    Ok(())
}

#[test]
fn lookalike_server_name_containing_skill_issue_substring_is_ignored() -> Result<(), Error> {
    // Arrange
    let frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-lookalike",
        "cwd": "/proj",
        "tool_name": "mcp__my_skill_issue_clone__load_skill",
        "tool_use_id": "call-lookalike",
        "tool_input": {"skill_id": "pdf-extract"}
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
fn omitted_next_offset_field_is_rejected_with_diagnostic() -> Result<(), Error> {
    // Arrange
    let mut load = sample_load_json(false);
    load.as_object_mut()
        .ok_or("object payload")?
        .remove("next_offset");
    let frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-no-next",
        "cwd": "/proj",
        "tool_name": "mcp__skill_issue__load_skill",
        "tool_use_id": "call-no-next",
        "tool_input": {"skill_id": "pdf-extract"},
        "tool_response": load
    });

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;

    // Assert
    assert_eq!(obs.response, None);
    assert_eq!(obs.diagnostic, Some("missing_next_offset"));
    Ok(())
}

#[test]
fn non_null_next_offset_is_preserved_for_partial_rejection() -> Result<(), Error> {
    // Arrange
    let mut load = sample_load_json(false);
    load["next_offset"] = json!(16);
    let frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-next-16",
        "cwd": "/proj",
        "tool_name": "mcp__skill_issue__load_skill",
        "tool_use_id": "call-next-16",
        "tool_input": {"skill_id": "pdf-extract"},
        "tool_response": load
    });

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;
    let payload = obs.response.as_ref().ok_or("expected parsed payload")?;

    // Assert
    assert_eq!(payload.next_offset, Some(16));
    Ok(())
}
