use serde_json::{Value, json};
use skill_issue_harness::{HarnessId::*, SkillEvent};

use super::{Error, mcp_obs, sample_load_json};
use crate::parse;

type OuterMeta = (Option<String>, bool, Option<bool>, Option<bool>);

fn outer_meta(event: &SkillEvent) -> Result<OuterMeta, Error> {
    match event {
        SkillEvent::ToolObserved {
            tool_id,
            is_error,
            truncated,
            ranged_or_partial,
            ..
        } => Ok((tool_id.clone(), *is_error, *truncated, *ranged_or_partial)),
        _ => Err("expected ToolObserved event".into()),
    }
}

fn error_envelope_json() -> Value {
    json!({
        "schema_version": "1",
        "error": {"code": "SKILL_NOT_FOUND", "message": "not found", "retryable": false}
    })
}

fn codex_frame(tool_name: &str, response: Value, result: Option<Value>) -> Value {
    let mut frame = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "codex-car",
        "cwd": "/proj",
        "tool_name": tool_name,
        "tool_use_id": "call-car",
        "tool_input": {"skill_id": "pdf-extract"},
        "tool_response": response
    });
    if let Some(extra) = result {
        frame["tool_result"] = extra;
    }
    frame
}

#[test]
fn antigravity_mcp_load_propagates_outer_tool_metadata_fields() -> Result<(), Error> {
    // Arrange
    let frame = json!({
        "hookEventName": "PostToolUse",
        "conversationId": "agy-flags",
        "workspacePaths": ["/proj"],
        "isError": true,
        "truncated": true,
        "rangedOrPartial": true,
        "toolCall": {
            "name": "mcp__skill-issue__load_skill",
            "id": "call-agy-flags",
            "args": {"skill_id": "pdf-extract"}
        },
        "toolResult": sample_load_json(false)
    });

    // Act
    let event = parse(Antigravity, &frame.to_string())?;

    // Assert
    assert_eq!(
        outer_meta(&event)?,
        (Some("call-agy-flags".into()), true, Some(true), Some(true))
    );
    Ok(())
}

#[test]
fn command_mcp_load_propagates_top_level_flags_and_zero_exit_code() -> Result<(), Error> {
    // Arrange
    let mut flagged = codex_frame(
        "mcp__skill_issue__load_skill",
        sample_load_json(false),
        None,
    );
    flagged["is_error"] = json!(true);
    flagged["truncated"] = json!(true);
    flagged["ranged_or_partial"] = json!(true);
    let mut zero_exit = codex_frame(
        "mcp__skill_issue__load_skill",
        sample_load_json(false),
        None,
    );
    zero_exit["exit_code"] = json!(0);
    let mut nonzero_exit = codex_frame(
        "mcp__skill_issue__load_skill",
        sample_load_json(false),
        None,
    );
    nonzero_exit["exit_code"] = json!(2);

    // Act
    let flagged_event = parse(Codex, &flagged.to_string())?;
    let zero_event = parse(Codex, &zero_exit.to_string())?;
    let nonzero_event = parse(Codex, &nonzero_exit.to_string())?;

    // Assert
    assert_eq!(
        outer_meta(&flagged_event)?,
        (Some("call-car".into()), true, Some(true), Some(true))
    );
    assert!(!outer_meta(&zero_event)?.1);
    assert!(outer_meta(&nonzero_event)?.1);
    Ok(())
}

#[test]
fn response_error_field_distinguishes_benign_empty_values_from_messages() -> Result<(), Error> {
    // Arrange
    let text = sample_load_json(false).to_string();
    let cases = [
        json!({"content": [{"type": "text", "text": text}], "error": null}),
        json!({"content": [{"type": "text", "text": text}], "error": false}),
        json!({"content": [{"type": "text", "text": text}], "error": ""}),
        json!({"content": [{"type": "text", "text": text}], "error": "boom"}),
    ];

    // Act
    let errors = cases
        .map(|resp| parse(Codex, &codex_frame("load_skill", resp, None).to_string()))
        .into_iter()
        .map(|ev| Ok::<_, Error>(mcp_obs(&ev?).ok_or("missing obs")?.is_error))
        .collect::<Result<Vec<_>, _>>()?;

    // Assert
    assert_eq!(errors, [false, false, false, true]);
    Ok(())
}

#[test]
fn matching_dual_mcp_views_return_payload_without_conflict() -> Result<(), Error> {
    // Arrange
    let load = sample_load_json(false);
    let response = json!({
        "content": [{"type": "text", "text": load.to_string()}],
        "structuredContent": load
    });
    let frame = codex_frame("mcp__orca__load_skill", response, None);

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;

    // Assert
    assert_eq!(
        obs.response.as_ref().map(|p| p.skill_id.as_str()),
        Some("pdf-extract")
    );
    assert_eq!(obs.ranged_or_partial, None);
    assert_eq!(obs.diagnostic, None);
    Ok(())
}

#[test]
fn mismatched_dual_mcp_views_mark_conflicting_views_and_drop_payload() -> Result<(), Error> {
    // Arrange
    let left = sample_load_json(false);
    let mut right = sample_load_json(false);
    right["skill_id"] = json!("other-skill");
    let response = json!({
        "content": [{"type": "text", "text": left.to_string()}],
        "structuredContent": right
    });
    let frame = codex_frame("mcp__skill_issue__load_skill", response, None);

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected MCP load observation")?;

    // Assert
    assert_eq!(obs.response, None);
    assert_eq!(obs.ranged_or_partial, Some(true));
    assert_eq!(obs.diagnostic, Some("conflicting_mcp_views"));
    Ok(())
}

#[test]
fn matching_dual_mcp_error_envelopes_are_recognized_without_conflict() -> Result<(), Error> {
    // Arrange
    let envelope = error_envelope_json();
    let response = json!({
        "content": [{"type": "text", "text": envelope.to_string()}],
        "structuredContent": envelope
    });
    let frame = codex_frame("mcp__orca__load_skill", response, None);

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected recognized gateway error")?;

    // Assert
    assert!(obs.is_error);
    assert_eq!(obs.response, None);
    assert_eq!(obs.ranged_or_partial, None);
    assert_eq!(obs.diagnostic, None);
    Ok(())
}

#[test]
fn non_load_skill_tool_carrying_load_payload_is_never_hijacked() -> Result<(), Error> {
    // Arrange
    let frame = codex_frame("mcp__orca__echo_json", sample_load_json(false), None);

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
fn identical_dual_carriers_preserve_schema_one_payload_on_gateway() -> Result<(), Error> {
    // Arrange
    let load = sample_load_json(false);
    let frame = codex_frame("mcp__orca__load_skill", load.clone(), Some(load));

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected merged gateway payload")?;

    // Assert
    assert!(obs.has_raw_response);
    assert_eq!(
        obs.response.as_ref().map(|p| p.skill_id.as_str()),
        Some("pdf-extract")
    );
    assert_eq!(obs.ranged_or_partial, None);
    assert_eq!(obs.diagnostic, None);
    Ok(())
}

#[test]
fn identical_dual_carriers_with_non_v1_schema_are_ignored_on_gateway() -> Result<(), Error> {
    // Arrange
    let mut load = sample_load_json(false);
    load["schema_version"] = json!("2");
    let frame = codex_frame("mcp__orca__load_skill", load.clone(), Some(load));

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
fn conflicting_dual_carriers_drop_payload_and_flag_partial() -> Result<(), Error> {
    // Arrange
    let first = sample_load_json(false);
    let mut second = sample_load_json(false);
    second["skill_id"] = json!("other-skill");
    let frame = codex_frame("mcp__skill_issue__load_skill", first, Some(second));

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected conflicting dual-carrier observation")?;

    // Assert
    assert!(obs.has_raw_response);
    assert_eq!(obs.response, None);
    assert_eq!(obs.ranged_or_partial, Some(true));
    assert_eq!(obs.diagnostic, Some("conflicting_tool_carriers"));
    Ok(())
}

#[test]
fn identical_dual_error_envelopes_on_gateway_are_recognized_cleanly() -> Result<(), Error> {
    // Arrange
    let env = error_envelope_json();
    let frame = codex_frame("mcp__orca__load_skill", env.clone(), Some(env));

    // Act
    let event = parse(Codex, &frame.to_string())?;
    let obs = mcp_obs(&event).ok_or("expected dual error envelope observation")?;

    // Assert
    assert!(obs.is_error);
    assert_eq!(obs.response, None);
    assert_eq!(obs.ranged_or_partial, None);
    assert_eq!(obs.diagnostic, None);
    Ok(())
}

#[test]
fn gateway_mixed_carrier_recognizes_single_valid_side_in_either_order() -> Result<(), Error> {
    // Arrange
    let load = sample_load_json(false);
    let noise = json!({"ok": true});
    let left_valid = codex_frame("mcp__orca__load_skill", load.clone(), Some(noise.clone()));
    let right_valid = codex_frame("mcp__orca__load_skill", noise.clone(), Some(load));
    let both_noise = codex_frame("mcp__orca__load_skill", noise.clone(), Some(noise));

    // Act
    let left_ev = parse(Codex, &left_valid.to_string())?;
    let right_ev = parse(Codex, &right_valid.to_string())?;
    let noise_ev = parse(Codex, &both_noise.to_string())?;

    // Assert
    let left_obs = mcp_obs(&left_ev).ok_or("expected left-valid gateway observation")?;
    let right_obs = mcp_obs(&right_ev).ok_or("expected right-valid gateway observation")?;
    assert_eq!(left_obs.response, None);
    assert_eq!(left_obs.diagnostic, Some("conflicting_tool_carriers"));
    assert_eq!(right_obs.response, None);
    assert_eq!(right_obs.diagnostic, Some("conflicting_tool_carriers"));
    assert_eq!(
        noise_ev,
        SkillEvent::Ignore {
            drop_reason: "unsupported_tool"
        }
    );
    Ok(())
}

#[test]
fn nested_result_or_output_envelope_never_falls_through_to_content() -> Result<(), Error> {
    // Arrange
    let content = json!([{"type": "text", "text": sample_load_json(false).to_string()}]);
    let nested_result = codex_frame(
        "mcp__skill_issue__load_skill",
        json!({"result": {"result": {"ok": true}, "content": content}}),
        None,
    );
    let nested_output = codex_frame(
        "mcp__skill_issue__load_skill",
        json!({"result": {"output": {"ok": true}, "content": content}}),
        None,
    );

    // Act
    let res_ev = parse(Codex, &nested_result.to_string())?;
    let out_ev = parse(Codex, &nested_output.to_string())?;

    // Assert
    let res_obs = mcp_obs(&res_ev).ok_or("expected nested result observation")?;
    let out_obs = mcp_obs(&out_ev).ok_or("expected nested output observation")?;
    assert_eq!(res_obs.response, None);
    assert_eq!(out_obs.response, None);
    Ok(())
}

#[test]
fn payload_error_field_allows_null_and_rejects_unrecognized_errors() -> Result<(), Error> {
    // Arrange
    let mut null_err = sample_load_json(false);
    null_err["error"] = Value::Null;
    let mut unknown_err = sample_load_json(false);
    unknown_err["error"] = json!({"code": "UNLISTED_CODE"});
    let null_frame = codex_frame("mcp__skill_issue__load_skill", null_err, None);
    let unknown_frame = codex_frame("mcp__skill_issue__load_skill", unknown_err, None);

    // Act
    let null_ev = parse(Codex, &null_frame.to_string())?;
    let unknown_ev = parse(Codex, &unknown_frame.to_string())?;

    // Assert
    let null_obs = mcp_obs(&null_ev).ok_or("expected null-error observation")?;
    let unknown_obs = mcp_obs(&unknown_ev).ok_or("expected unrecognized-error observation")?;
    assert!(!null_obs.is_error);
    assert_eq!(
        null_obs.response.as_ref().map(|p| p.skill_id.as_str()),
        Some("pdf-extract")
    );
    assert_eq!(null_obs.diagnostic, None);
    assert!(unknown_obs.is_error);
    assert_eq!(unknown_obs.response, None);
    assert_eq!(unknown_obs.diagnostic, Some("unrecognized_error_payload"));
    Ok(())
}
