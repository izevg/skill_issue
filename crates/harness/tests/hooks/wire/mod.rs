mod policy;

use std::path::PathBuf;

use crate::{parse, path_fixture::native_path, render};
use serde_json::json;
use skill_issue_harness::{HarnessId::*, SkillEvent, SkillOutcome};

type Error = Box<dyn std::error::Error>;

#[test]
fn unsupported_hooks_are_ignored_even_when_their_fields_are_unusable() {
    // Arrange
    let inputs = [
        (
            Qoder,
            r#"{"hook_event_name":"UserPromptSubmit","prompt":"ignored"}"#,
        ),
        (Codex, r#"{"hook_event_name":"PreCompact"}"#),
        (Kimi, r#"{"hook_event_name":"Stop"}"#),
        (Codex, r#"{"hook_event_name":"unknown","cwd":"relative"}"#),
        (Qoder, r#"{"hook_event_name":"SubagentStop"}"#),
    ];

    // Act
    let outcomes = inputs.map(|(host, input)| parse(host, input));

    // Assert
    assert!(outcomes.iter().all(|event| matches!(
        event,
        Ok(SkillEvent::Ignore {
            drop_reason: "unsupported_hook_event"
        })
    )));
}

#[test]
fn unknown_post_tool_names_are_ignored() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hook_event_name":"PostToolUse","tool_name":"Unsupported"}"#;

    // Act
    let event = parse(Codex, frame)?;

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
fn codex_stop_does_not_default_to_continuing() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hook_event_name":"Stop","session_id":"root"}"#;

    // Act
    let event = parse(Codex, frame)?;

    // Assert
    assert!(matches!(
        event,
        SkillEvent::Stop {
            already_continuing: false,
            eligible: true,
            ..
        }
    ));
    Ok(())
}

#[test]
fn zcode_compact_source_stays_a_start_event() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hook_event_name":"SessionStart","source":"compact"}"#;

    // Act
    let event = parse(ZCode, frame)?;

    // Assert
    assert!(matches!(
        event,
        SkillEvent::SessionStart {
            source: Some(_),
            ..
        }
    ));
    Ok(())
}

#[test]
fn cursor_file_edit_becomes_a_path_observation() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hook_event_name":"afterFileEdit","file_path":"/proj/edit.txt"}"#;

    // Act
    let event = parse(Cursor, frame)?;

    // Assert
    assert_eq!(edit_path(event), Some(native_path("/proj/edit.txt")));
    Ok(())
}

fn edit_path(event: SkillEvent) -> Option<PathBuf> {
    match event {
        SkillEvent::ToolObserved { paths, .. } => paths.first().map(PathBuf::from),
        _ => None,
    }
}

#[test]
fn command_tool_failure_uses_either_error_flag_or_nonzero_exit_status() {
    // Arrange
    let status = [(false, 3), (true, 0), (false, 0)];
    let frames = status.map(|(failed, code)| {
        json!({
            "hook_event_name":"PostToolUse","tool_name":"Bash","is_error":failed,
            "exit_code":code,"tool_input":{"command":"cat db/schema.sql"}
        })
    });

    // Act
    let outcomes = frames.map(|frame| parse(Codex, &frame.to_string()));

    // Assert
    assert_eq!(
        outcomes
            .each_ref()
            .map(|event| matches!(event, Ok(SkillEvent::ToolObserved { is_error: true, .. }))),
        [true, true, false]
    );
}

#[test]
fn affirmative_truncation_survives_a_false_nested_flag() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hook_event_name":"PostToolUse","tool_name":"Read","truncated":true,"tool_input":{"path":"/proj/SKILL.md"},"tool_result":{"truncated":false}}"#;

    // Act
    let event = parse(Claude, frame)?;

    // Assert
    assert!(matches!(
        event,
        SkillEvent::ToolObserved {
            truncated: Some(true),
            ..
        }
    ));
    Ok(())
}

#[test]
fn range_fields_are_inferred_only_for_reads_with_a_non_null_selector() {
    // Arrange
    let frames = [
        r#"{"hook_event_name":"PostToolUse","tool_name":"Read","tool_input":{"path":"/proj/SKILL.md","limit":null}}"#,
        r#"{"hook_event_name":"PostToolUse","tool_name":"Edit","tool_input":{"path":"/proj/SKILL.md","limit":2}}"#,
        r#"{"hook_event_name":"PostToolUse","tool_name":"Read","tool_input":{"path":"/proj/SKILL.md","limit":2}}"#,
    ];

    // Act
    let events = frames.map(|frame| parse(Claude, frame));

    // Assert
    assert!(matches!(
        &events[0],
        Ok(SkillEvent::ToolObserved {
            ranged_or_partial: None,
            ..
        })
    ));
    assert!(matches!(
        &events[1],
        Ok(SkillEvent::ToolObserved {
            ranged_or_partial: None,
            ..
        })
    ));
    assert!(matches!(
        &events[2],
        Ok(SkillEvent::ToolObserved {
            ranged_or_partial: Some(true),
            ..
        })
    ));
}

#[test]
fn degraded_antigravity_stop_acknowledges_without_model_text() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hookEventName":"Stop","conversationId":"s"}"#;
    let outcome = SkillOutcome::FailOpen {
        diagnostic: "unavailable".into(),
    };

    // Act
    let response = render(Antigravity, frame, outcome)?;

    // Assert
    assert_eq!(response.stdout, "{\"decision\":\"allow\"}\n");
    assert_eq!(response.stderr, "skill-issue: unavailable\n");
    Ok(())
}

#[test]
fn antigravity_start_notice_stays_in_diagnostics() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hookEventName":"SessionStart","conversationId":"s"}"#;
    let outcome = SkillOutcome::UserNotice {
        user_text: "update available".into(),
    };

    // Act
    let response = render(Antigravity, frame, outcome)?;

    // Assert
    assert_eq!(response.stdout, "{}\n");
    assert_eq!(response.stderr, "skill-issue: update available\n");
    Ok(())
}
