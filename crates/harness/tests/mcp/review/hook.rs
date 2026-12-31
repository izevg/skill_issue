use crate::fixture::{Error, Fixture, session};
use skill_issue_application::{
    ApplicationError,
    ports::{LifecycleTransition, UpdateLockedOps, UpdatePort},
};
use skill_issue_domain::{
    session::{HarnessNamespace, SessionRef},
    update::{Event, Target, Version},
};
use skill_issue_harness::{HarnessId, SESSION_START_SKILL_POLICY, protocol::HookBinding};

const PROMPT: &str = r#"{"hook_event_name":"UserPromptSubmit","session_id":"root","prompt":"Improve SQL queries","prompt_id":"p-1"}"#;
const START: &str = r#"{"hook_event_name":"SessionStart","session_id":"root","source":"startup"}"#;
const CHILD_START: &str =
    r#"{"hook_event_name":"SessionStart","session_id":"root","child_id":"child"}"#;

#[test]
fn prompt_reaches_application_and_renders_a_real_recommendation() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_score(10_000);
    let binding = fixture.binding()?;

    // Act
    let response = fixture.run_prompt_event(PROMPT, binding, "p-1");

    // Assert
    let frame: serde_json::Value = serde_json::from_str(&response.stdout)?;
    assert_eq!(response.exit_code, 0);
    assert_eq!(response.stderr, "");
    assert_eq!(fixture.prompt_ids(), ["p-1"]);
    assert_eq!(
        frame["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    let context = frame["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .ok_or("missing additionalContext string")?;
    assert_eq!(
        context,
        "Relevant skills:\n- Required: sql-opt \u{2014} SQL optimization\nLoad with load_skill(skill_id).\n"
    );
    Ok(())
}

#[test]
fn conflicting_payload_prompt_id_is_rejected_against_authenticated_event_id() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_score(10_000);
    let binding = fixture.binding()?;

    // Act
    let response = fixture.run_prompt_event(PROMPT, binding, "auth-ev-9");

    // Assert
    assert_eq!(response.exit_code, 0);
    assert_eq!(response.stdout, "");
    assert_eq!(
        response.stderr,
        "skill-issue: inconsistent_event_identity\n"
    );
    assert!(fixture.prompt_ids().is_empty());
    Ok(())
}

#[test]
fn scored_but_ineligible_candidate_does_not_emit_empty_context() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_score(0);
    let binding = fixture.binding()?;

    // Act
    let response = fixture.run_prompt_event(PROMPT, binding, "p-1");

    // Assert
    assert_eq!(fixture.prompt_ids(), ["p-1"]);
    assert_eq!(response.stdout, "");
    assert_eq!(response.stderr, "");
    Ok(())
}

#[test]
fn notice_port_failure_fails_open_without_disclosing_error_details() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_score(10_000);
    let stale = session()?.with_generation(2);
    let other = HookBinding::from_verified_launcher(stale, "root".into(), None)
        .ok_or("invalid test session")?;
    let reason = StubNotice::failing()?;

    // Act
    let reply = fixture.run_hook(START, other, None, Some(&reason));

    // Assert
    assert_eq!(reply.stdout, "");
    assert_eq!(
        reply.stderr,
        "skill-issue: session lifecycle processing failed\n"
    );
    Ok(())
}

#[test]
fn prompt_port_failure_becomes_a_safe_diagnostic() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?
        .with_prompt_failure(ApplicationError::StoreUnavailable("private details".into()));
    let binding = fixture.binding()?;

    // Act
    let reply = fixture.run_prompt_event(PROMPT, binding, "p-1");

    // Assert
    assert_eq!(reply.stderr, "skill-issue: store_unavailable\n");
    assert_eq!(reply.stdout, "");
    Ok(())
}

#[test]
fn tool_reads_record_touches_only_with_known_partial_visibility() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_workspace_target(Ok(Some("db/schema.sql".into())));
    let cases = [
        (
            "truncated",
            r#"{"hook_event_name":"PostToolUse","session_id":"root","tool_use_id":"truncated","tool_name":"Bash","tool_input":{"command":"cat db/schema.sql"},"truncated":true}"#,
        ),
        (
            "unknown",
            r#"{"hook_event_name":"PostToolUse","session_id":"root","tool_use_id":"unknown","tool_name":"Bash","tool_input":{"command":"cat db/schema.sql"}}"#,
        ),
        (
            "ranged",
            r#"{"hook_event_name":"PostToolUse","session_id":"root","tool_use_id":"ranged","tool_name":"Read","tool_input":{"file_path":"/repo/db/schema.sql","limit":1}}"#,
        ),
    ];
    let binding = fixture.binding()?;

    // Act
    let replies = cases.map(|(event_id, input)| {
        fixture.run_prompt_event(&native_frame(input), binding.clone(), event_id)
    });

    // Assert
    assert_eq!(fixture.touch_ids(), ["truncated", "ranged"]);
    assert!(
        replies
            .iter()
            .all(|reply| reply.stdout.is_empty() && reply.stderr.is_empty())
    );
    Ok(())
}

#[test]
fn conflicting_payload_tool_id_is_rejected_against_authenticated_event_id() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_workspace_target(Ok(Some("db/schema.sql".into())));
    let input = r#"{"hook_event_name":"PostToolUse","session_id":"root","tool_use_id":"spoofed-tool","tool_name":"Bash","tool_input":{"command":"cat db/schema.sql"},"truncated":true}"#;
    let binding = fixture.binding()?;

    // Act
    let reply = fixture.run_prompt_event(&native_frame(input), binding, "auth-tool-1");

    // Assert
    assert_eq!(reply.exit_code, 0);
    assert_eq!(reply.stdout, "");
    assert_eq!(reply.stderr, "skill-issue: inconsistent_event_identity\n");
    assert!(fixture.touch_ids().is_empty());
    Ok(())
}

#[test]
fn tool_observation_port_failure_writes_a_diagnostic_without_context() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_workspace_target(Err(ApplicationError::StoreUnavailable(
        "private detail".into(),
    )));
    let binding = fixture.binding()?;
    let input = r#"{"hook_event_name":"PostToolUse","session_id":"root","tool_name":"Bash","tool_input":{"command":"cat db/schema.sql"},"truncated":true}"#;

    // Act
    let response = fixture.run_start(input, binding);

    // Assert
    assert_eq!(response.stderr, "skill-issue: tool observation failed\n");
    assert_eq!(response.stdout, "");
    Ok(())
}

#[test]
fn stop_ignores_even_a_missing_launcher_binding() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let wrong_binding = fixture.binding()?;
    let input = r#"{"hook_event_name":"Stop","session_id":"other"}"#;

    // Act
    let response = fixture.run_start(input, wrong_binding);

    // Assert
    assert_eq!(response.stderr, "");
    assert!(fixture.lifecycle().is_empty());
    Ok(())
}

#[test]
fn resume_advances_context_generation_instead_of_starting_again() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let binding = fixture.binding()?;
    let resume = r#"{"hook_event_name":"SessionStart","session_id":"root","source":"resume"}"#;

    // Act
    let response = fixture.run_start(resume, binding);

    // Assert
    assert_eq!(response.stderr, "");
    assert!(matches!(
        fixture.lifecycle().as_slice(),
        [LifecycleTransition::Resume {
            expected_gen: 1,
            ..
        }]
    ));
    Ok(())
}

#[test]
fn clear_advances_context_generation_instead_of_starting_again() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let binding = fixture.binding()?;
    let clear = r#"{"hook_event_name":"SessionStart","session_id":"root","source":"clear"}"#;

    // Act
    let response = fixture.run_start(clear, binding);

    // Assert
    assert_eq!(response.stderr, "");
    assert!(matches!(
        fixture.lifecycle().as_slice(),
        [LifecycleTransition::Compact {
            expected_gen: 1,
            ..
        }]
    ));
    Ok(())
}

#[test]
fn child_start_rejects_each_mismatch_in_parent_evidence() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let binding = child_binding("child")?;
    let parent = session()?;
    let mut wrong_scope = parent.clone();
    wrong_scope.scope.worktree_id = "other".into();
    let mut wrong_harness = parent.clone();
    wrong_harness.key.harness = HarnessNamespace::Claude;
    let mut wrong_host = parent.clone();
    wrong_host.key.host = skill_issue_domain::session::HostIdentity::Root("wrong".into());

    // Act
    let rejected = [wrong_harness, wrong_scope, wrong_host]
        .map(|parent| fixture.run_hook(CHILD_START, binding.clone(), Some(parent), None));
    let accepted = fixture.run_hook(CHILD_START, binding, Some(parent), None);

    // Assert
    assert!(
        rejected
            .iter()
            .all(|reply| reply.stderr == "skill-issue: child session has no verified parent\n")
    );
    assert_eq!(accepted.stderr, "");
    assert!(matches!(
        fixture.lifecycle().as_slice(),
        [LifecycleTransition::Fork { .. }]
    ));
    Ok(())
}

#[test]
fn verified_child_binding_rejects_blank_alias_and_wrong_child_key() -> Result<(), Error> {
    // Arrange
    let correct = child_session("child")?;
    let blank = child_session("")?;
    let invalid_generation = session()?.with_generation(0);

    // Act
    let candidates = [
        HookBinding::from_verified_launcher(correct, "root".into(), Some("wrong".into())),
        HookBinding::from_verified_launcher(blank, "root".into(), Some(String::new())),
        HookBinding::from_verified_launcher(invalid_generation, "root".into(), None),
    ];

    // Assert
    assert!(candidates.iter().all(Option::is_none));
    Ok(())
}

fn child_binding(child: &str) -> Result<HookBinding, Error> {
    HookBinding::from_verified_launcher(child_session(child)?, "root".into(), Some(child.into()))
        .ok_or_else(|| "invalid test child binding".into())
}

fn child_session(child: &str) -> Result<SessionRef, Error> {
    let mut reference = session()?;
    reference.key.host = HookBinding::child_identity("root", child);
    Ok(reference)
}

#[cfg(windows)]
fn native_frame(input: &str) -> String {
    input.replace("\"/repo", "\"C:/repo")
}

#[cfg(not(windows))]
fn native_frame(input: &str) -> String {
    input.into()
}

#[test]
fn session_start_with_pending_update_notice_preserves_both_channels_on_claude_and_codex()
-> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let codex_binding = fixture.binding()?;
    let mut claude_session = session()?;
    claude_session.key.harness = HarnessNamespace::Claude;
    let claude_binding = HookBinding::from_verified_launcher(claude_session, "root".into(), None)
        .ok_or("invalid claude binding")?;
    let event = Event::Available {
        version: "0.2.0".into(),
    };
    let expected_notice = event.to_string();
    let notice = StubNotice::pending(event)?;

    // Act
    let claude = fixture.run_hook_for(
        HarnessId::Claude,
        START,
        claude_binding,
        "start-claude",
        None,
        Some(&notice),
    );
    let codex = fixture.run_hook_for(
        HarnessId::Codex,
        START,
        codex_binding,
        "start-codex",
        None,
        Some(&notice),
    );

    // Assert
    let claude_frame: serde_json::Value = serde_json::from_str(&claude.stdout)?;
    let codex_frame: serde_json::Value = serde_json::from_str(&codex.stdout)?;
    assert_eq!(
        claude_frame,
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": SESSION_START_SKILL_POLICY
            },
            "systemMessage": expected_notice
        })
    );
    assert_eq!(claude.stderr, "");
    assert_eq!(
        codex_frame,
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": SESSION_START_SKILL_POLICY
            }
        })
    );
    assert_eq!(codex.stderr, format!("skill-issue: {expected_notice}\n"));
    Ok(())
}

struct StubNotice {
    version: Version,
    pending: Option<Event>,
}

impl StubNotice {
    fn failing() -> Result<Self, Error> {
        Ok(Self {
            version: Version::parse("1.0.0").map_err(|error| format!("{error:?}"))?,
            pending: None,
        })
    }

    fn pending(event: Event) -> Result<Self, Error> {
        Ok(Self {
            version: Version::parse("0.1.0").map_err(|error| format!("{error:?}"))?,
            pending: Some(event),
        })
    }
}

impl UpdatePort for StubNotice {
    fn current_version(&self) -> Version {
        self.version
    }
    fn current_target(&self) -> Option<Target> {
        None
    }
    fn executable_path(&self) -> String {
        "skill-issue".into()
    }
    fn with_update_lock(
        &self,
        _: &mut dyn FnMut(&mut dyn UpdateLockedOps) -> Result<(), ApplicationError>,
    ) -> Result<(), ApplicationError> {
        Err(ApplicationError::StoreUnavailable(
            "unused update lock".into(),
        ))
    }
    fn claim_pending_notice(&self, _: &str) -> Result<Option<Event>, ApplicationError> {
        self.pending
            .clone()
            .map(Some)
            .ok_or_else(|| ApplicationError::StoreUnavailable("private update detail".into()))
    }
}
