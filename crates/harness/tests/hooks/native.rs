use super::{parse, path_fixture::native_path, recommend, render};
use serde_json::{Value, json};
use skill_issue_harness::{HarnessId::*, SkillEvent, SkillOutcome};
use std::path::PathBuf;

type Error = Box<dyn std::error::Error>;

#[test]
fn native_patch_headers_produce_both_paths_without_becoming_shell_commands() -> Result<(), Error> {
    // Arrange
    let patch = "*** Update File: src/old.rs\n*** Move to: src/new.rs";
    let codex = json!({"hook_event_name":"PostToolUse","cwd":"/proj","tool_name":"apply_patch","tool_input":{"command":patch}});
    let zcode = json!({"hook_event_name":"PostToolUse","cwd":"/proj","tool_name":"ApplyPatch","tool_input":{"patch_text":patch}});

    // Act
    let events = [
        parse(Codex, &codex.to_string())?,
        parse(ZCode, &zcode.to_string())?,
    ];

    // Assert
    let expected = Some(vec![
        native_path("/proj/src/old.rs"),
        native_path("/proj/src/new.rs"),
    ]);
    assert_eq!(
        events.each_ref().map(observed_paths),
        [expected.clone(), expected]
    );
    assert!(
        events
            .iter()
            .all(|event| matches!(event, SkillEvent::ToolObserved { command: None, .. }))
    );
    Ok(())
}

#[test]
fn codex_collects_paths_across_patch_fields() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hook_event_name":"PostToolUse","cwd":"/proj","tool_name":"apply_patch","tool_input":{"patch":"*** Add File: new.rs","command":"*** Delete File: old.rs"}}"#;

    // Act
    let event = parse(Codex, frame)?;

    // Assert
    assert_eq!(
        observed_paths(&event),
        Some(vec![
            native_path("/proj/new.rs"),
            native_path("/proj/old.rs")
        ])
    );
    Ok(())
}

#[test]
fn antigravity_reads_pascal_case_path() -> Result<(), Error> {
    // Arrange
    let input = r#"{"hookEventName":"PostToolUse","toolCall":{"name":"read_file","args":{"Path":"/proj/SKILL.md"}}}"#;

    // Act
    let event = parse(Antigravity, input)?;

    // Assert
    assert_eq!(
        observed_paths(&event),
        Some(vec![native_path("/proj/SKILL.md")])
    );
    Ok(())
}

#[test]
fn antigravity_ignores_each_non_null_artifact_metadata_spelling() -> Result<(), Error> {
    // Arrange
    let keys = ["ArtifactMetadata", "artifactMetadata", "artifact_metadata"];
    let frames = keys.map(|key| {
        json!({"hookEventName":"PostToolUse","toolCall":{
            "name":"edit_file", "args": { (key): {}, "Path":"/proj/SKILL.md"}
        }})
    });

    // Act
    let outcomes = frames.map(|frame| parse(Antigravity, &frame.to_string()));

    // Assert
    assert!(outcomes.iter().all(|event| matches!(
        event,
        Ok(SkillEvent::Ignore {
            drop_reason: "artifact"
        })
    )));
    Ok(())
}

#[test]
fn null_artifact_metadata_keeps_the_edit() -> Result<(), Error> {
    // Arrange
    let input = r#"{"hookEventName":"PostToolUse","toolCall":{"name":"edit_file","args":{"ArtifactMetadata":null,"Path":"/proj/edited"}}}"#;

    // Act
    let event = parse(Antigravity, input)?;

    // Assert
    assert_eq!(
        observed_paths(&event),
        Some(vec![native_path("/proj/edited")])
    );
    Ok(())
}

#[test]
fn kimi_write_and_bash_are_recognized() -> Result<(), Error> {
    // Arrange
    let write = r#"{"hook_event_name":"PostToolUse","tool_name":"Write","tool_input":{"path":"/proj/edit.txt"}}"#;
    let bash = r#"{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"cat edit.txt"}}"#;

    // Act
    let events = [parse(Kimi, write)?, parse(Kimi, bash)?];

    // Assert
    assert_eq!(
        observed_paths(&events[0]),
        Some(vec![native_path("/proj/edit.txt")])
    );
    assert_eq!(observed_command(&events[1]), Some("cat edit.txt"));
    Ok(())
}

#[test]
fn cursor_failed_stops_are_ineligible() {
    // Arrange
    let statuses = ["aborted", "error", "completed"];
    let frames =
        statuses.map(|status| json!({"hook_event_name":"stop","status":status,"loop_count":1}));

    // Act
    let outcomes = frames.map(|frame| parse(Cursor, &frame.to_string()));

    // Assert
    assert_eq!(
        outcomes.each_ref().map(|outcome| outcome
            .as_ref()
            .map(eligibility)
            .copied()
            .unwrap_or(false)),
        [false, false, true]
    );
    assert!(outcomes.iter().all(|outcome| matches!(
        outcome,
        Ok(SkillEvent::Stop {
            already_continuing: true,
            ..
        })
    )));
}

#[test]
fn claude_model_switch_stays_unsupported() -> Result<(), Error> {
    // Arrange
    let input = r#"{"hook_event_name":"PostModelSwitch","to_model":"new-model"}"#;

    // Act
    let event = parse(Claude, input)?;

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
fn antigravity_session_start_preserves_explicit_source() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hookEventName":"SessionStart","conversationId":"s","source":"resume"}"#;

    // Act
    let event = parse(Antigravity, frame)?;

    // Assert
    assert_eq!(start_source(&event), Some("resume"));
    Ok(())
}

#[test]
fn antigravity_stop_has_to_be_idle_with_clean_terminal_reason() {
    // Arrange
    let frames = [
        r#"{"hookEventName":"Stop","conversationId":"s","fullyIdle":true,"terminationReason":"model_stop","error":"tool failed"}"#,
        r#"{"hookEventName":"Stop","conversationId":"s","fullyIdle":true,"terminationReason":"model_stop","isError":true}"#,
        r#"{"hookEventName":"Stop","conversationId":"s","fullyIdle":true,"terminationReason":"timeout"}"#,
        r#"{"hookEventName":"Stop","fullyIdle":true,"terminationReason":"model_stop"}"#,
        r#"{"hookEventName":"Stop","conversationId":"s","fullyIdle":true,"terminationReason":"model_stop","error":""}"#,
    ];

    // Act
    let results = frames.map(|frame| parse(Antigravity, frame));

    // Assert
    assert_eq!(
        results
            .each_ref()
            .map(|event| event.as_ref().map(eligibility).copied().unwrap_or(false)),
        [false, false, false, false, true]
    );
}

#[test]
fn antigravity_tool_preserves_reported_failure() -> Result<(), Error> {
    // Arrange
    let frame = r#"{"hookEventName":"PostToolUse","isError":true,"toolCall":{"name":"run_command","args":{"CommandLine":"ls"}}}"#;

    // Act
    let event = parse(Antigravity, frame)?;

    // Assert
    assert!(matches!(
        event,
        SkillEvent::ToolObserved { is_error: true, .. }
    ));
    assert_eq!(observed_command(&event), Some("ls"));
    Ok(())
}

fn start_source(event: &SkillEvent) -> Option<&str> {
    match event {
        SkillEvent::SessionStart { source, .. } => source.as_deref(),
        _ => None,
    }
}

#[test]
fn command_hook_sends_recommendation_on_its_native_channel() -> Result<(), Error> {
    // Arrange
    let frames = [
        r#"{"hook_event_name":"SessionStart","session_id":"s"}"#,
        r#"{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}"#,
    ];

    // Act
    let replies = frames.map(|frame| render(Claude, frame, recommend()));
    let [start, tool] = replies;

    // Assert
    assert_eq!(channel(&start?.stdout)?, "SessionStart");
    assert_eq!(channel(&tool?.stdout)?, "PostToolUse");
    Ok(())
}

#[test]
fn claude_omits_user_notice_outside_session_start() -> Result<(), Error> {
    // Arrange
    let prompt = r#"{"hook_event_name":"UserPromptSubmit","prompt":"hello"}"#;
    let notice = SkillOutcome::UserNotice {
        user_text: "one-time notice".into(),
    };

    // Act
    let response = render(Claude, prompt, notice)?;

    // Assert
    assert_eq!(response.stdout, "");
    assert_eq!(response.stderr, "");
    Ok(())
}

fn eligibility(event: &SkillEvent) -> &bool {
    match event {
        SkillEvent::Stop { eligible, .. } => eligible,
        _ => &false,
    }
}

fn channel(stdout: &str) -> Result<Value, Error> {
    let reply: Value = serde_json::from_str(stdout)?;
    Ok(reply["hookSpecificOutput"]["hookEventName"].clone())
}

fn observed_paths(event: &SkillEvent) -> Option<Vec<PathBuf>> {
    match event {
        SkillEvent::ToolObserved { paths, .. } => Some(paths.iter().map(PathBuf::from).collect()),
        _ => None,
    }
}

fn observed_command(event: &SkillEvent) -> Option<&str> {
    match event {
        SkillEvent::ToolObserved { command, .. } => command.as_deref(),
        _ => None,
    }
}
