use skill_issue_harness::{HarnessId, PayloadError, SkillEvent, SkillOutcome, adapter_for};

#[path = "hooks/path_fixture.rs"]
mod path_fixture;
use path_fixture::{native_frame, native_path};

#[path = "templates/contract.rs"]
mod contract;

const PLUGINS: [HarnessId; 4] = [
    HarnessId::Opencode,
    HarnessId::Hermes,
    HarnessId::Pi,
    HarnessId::Openclaw,
];

#[test]
fn all_runtime_adapters_parse_v1_subagent_reads() {
    // Arrange
    let input = r#"{"v":1,"event":"read","cwd":"/proj","files":["SKILL.md"],"session_id":"parent","child_id":"child-1","is_error":true,"truncated":true,"ranged_or_partial":true}"#;

    // Act
    let events = PLUGINS.map(|id| adapter_for(id).parse_event(&native_frame(input)));

    // Assert
    assert_eq!(events.map(is_child_read), [true; 4]);
}

fn is_child_read(event: Result<SkillEvent, PayloadError>) -> bool {
    let Ok(SkillEvent::ToolObserved {
        hint,
        paths,
        is_error: true,
        truncated: Some(true),
        ranged_or_partial: Some(true),
        ..
    }) = event
    else {
        return false;
    };
    hint.is_subagent
        && hint.host_session_id.as_deref() == Some("parent")
        && hint.child_id_opt.as_deref() == Some("child-1")
        && paths
            .iter()
            .map(std::path::PathBuf::from)
            .eq([native_path("/proj/SKILL.md")])
}

#[test]
fn plugin_stop_advisory_never_blocks() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input =
        r#"{"v":1,"event":"stop","cwd":"/proj","session_id":"s","already_continuing":true}"#;
    let adapter = adapter_for(HarnessId::Pi);
    let event = adapter.parse_event(&native_frame(input))?;
    let advisory = SkillOutcome::Recommend {
        model_text: "Load sql-opt.".into(),
        user_text: Some("Review".into()),
    };

    // Act
    let reply = adapter.render(&event, &advisory);

    // Assert
    assert!(matches!(
        event,
        SkillEvent::Stop {
            already_continuing: true,
            ..
        }
    ));
    assert_eq!(
        reply.stdout,
        "{\"v\":1,\"block\":false,\"model_text\":\"Load sql-opt.\",\"user_text\":\"Review\"}\n"
    );
    assert_eq!(reply.exit_code, 0);
    Ok(())
}

#[test]
fn incompatible_plugins_get_reinstall_diagnostic_and_advisory_ack()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let adapter = adapter_for(HarnessId::Hermes);
    let input = r#"{"v":99,"event":"future","content":"future payload"}"#;

    // Act
    let error = adapter
        .parse_event(input)
        .err()
        .ok_or("unexpected acceptance of plugin v99")?;
    let reply = adapter.fail_open(None, &error.to_string());

    // Assert
    assert_eq!(error, PayloadError::PluginVersion("hermes"));
    assert_eq!(reply.stdout, "{\"v\":1,\"block\":false}\n");
    assert_eq!(
        reply.stderr,
        "skill-issue: unsupported plugin protocol version; run skill-issue setup hermes\n"
    );
    assert_eq!(reply.exit_code, 0);
    Ok(())
}

#[test]
fn plugin_prompt_normalizes_without_inventing_child_id() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let payload = r#"{"v":1,"event":"prompt","session_id":"p","is_subagent":true,"prompt":"Find a skill","turn_id":"t"}"#;

    // Act
    let event = adapter_for(HarnessId::Opencode).parse_event(payload)?;

    // Assert
    assert_eq!(
        event
            .hint()
            .map(|hint| (hint.is_subagent, hint.child_id_opt.as_deref())),
        Some((true, None))
    );
    assert_eq!(prompt_details(&event), Some(("Find a skill", "t")));
    Ok(())
}

#[test]
fn plugin_silence_has_no_advisory_fields() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let adapter = adapter_for(HarnessId::Openclaw);
    let event = adapter.parse_event(r#"{"v":1,"event":"compact","session_id":"p"}"#)?;

    // Act
    let reply = adapter.render(&event, &SkillOutcome::Silent);

    // Assert
    assert_eq!(compact_reason(&event), Some("compact"));
    assert_eq!(reply.stdout, "{\"v\":1,\"block\":false}\n");
    assert_eq!(reply.stderr, "");
    Ok(())
}

#[test]
fn plugin_start_preserves_session_and_working_directory() -> Result<(), Box<dyn std::error::Error>>
{
    // Arrange
    let input = r#"{"v":1,"event":"start","session_id":"opened","cwd":"/work","model":" m "}"#;

    // Act
    let event = adapter_for(HarnessId::Openclaw).parse_event(&native_frame(input))?;

    // Assert
    let hint = event.hint().ok_or("missing start hint")?;
    assert!(matches!(event, SkillEvent::SessionStart { .. }));
    assert_eq!(hint.host_session_id.as_deref(), Some("opened"));
    assert_eq!(
        hint.cwd.as_deref().map(std::path::PathBuf::from),
        Some(native_path("/work"))
    );
    assert_eq!(hint.model.as_deref(), Some("m"));
    Ok(())
}

#[test]
fn plugin_session_start_sends_the_notice_only_to_the_user() -> Result<(), Box<dyn std::error::Error>>
{
    // Arrange
    let adapter = adapter_for(HarnessId::Openclaw);
    let input = r#"{"v":1,"event":"start","session_id":"s","cwd":"/work"}"#;
    let event = adapter.parse_event(&native_frame(input))?;
    let user_text = "The skill library needs attention.";
    let notice = SkillOutcome::UserNotice {
        user_text: user_text.into(),
    };

    // Act
    let reply = adapter.render(&event, &notice);
    let frame: serde_json::Value = serde_json::from_str(&reply.stdout)?;

    // Assert
    assert_eq!(
        frame,
        serde_json::json!({"v":1,"block":false,"user_text":user_text})
    );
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

fn compact_reason(event: &SkillEvent) -> Option<&str> {
    let SkillEvent::Compact { reason, .. } = event else {
        return None;
    };
    Some(reason)
}

#[test]
fn plugin_requires_context_for_start_and_an_operand_for_tool_events() {
    // Arrange
    let adapter = adapter_for(HarnessId::Opencode);
    let frames = [
        r#"{"v":1,"event":"start","session_id":"s"}"#,
        r#"{"v":1,"event":"start","cwd":"/proj"}"#,
        r#"{"v":1,"event":"shell","files":["/proj/irrelevant"]}"#,
        r#"{"v":1,"event":"edit","command":"irrelevant"}"#,
    ];

    // Act
    let events = frames.map(|frame| adapter.parse_event(&native_frame(frame)));

    // Assert
    let reasons = [
        "missing_start_context",
        "missing_start_context",
        "missing_tool_input",
        "missing_tool_input",
    ];
    assert_eq!(
        events,
        reasons.map(|drop_reason| Ok(SkillEvent::Ignore { drop_reason }))
    );
}

#[test]
fn plugin_fail_open_has_diagnostic_but_no_advisory_fields() -> Result<(), Box<dyn std::error::Error>>
{
    // Arrange
    let adapter = adapter_for(HarnessId::Opencode);
    let event = adapter
        .parse_event(r#"{"v":1,"event":"prompt","session_id":"s","prompt":"find skills"}"#)?;

    // Act
    let reply = adapter.render(
        &event,
        &SkillOutcome::FailOpen {
            diagnostic: "scoring unavailable".into(),
        },
    );

    // Assert
    assert_eq!(reply.stdout, "{\"v\":1,\"block\":false}\n");
    assert_eq!(reply.stderr, "skill-issue: scoring unavailable\n");
    assert_eq!(reply.exit_code, 0);
    Ok(())
}

#[test]
fn an_ignored_plugin_event_never_renders_a_recommendation() -> Result<(), Box<dyn std::error::Error>>
{
    // Arrange
    let adapter = adapter_for(HarnessId::Pi);
    let ignored = adapter.parse_event(r#"{"v":1,"event":"unknown"}"#)?;
    let outcome = SkillOutcome::Recommend {
        model_text: "ignored".into(),
        user_text: Some("ignored".into()),
    };

    // Act
    let reply = adapter.render(&ignored, &outcome);

    // Assert
    assert_eq!(reply.stdout, "{\"v\":1,\"block\":false}\n");
    assert_eq!(reply.stderr, "");
    Ok(())
}
