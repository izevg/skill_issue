use crate::{parse, render};
use serde_json::{Value, json};
use skill_issue_harness::{
    ALL_HARNESSES, HarnessId, HarnessId::*, SESSION_START_SKILL_POLICY, SkillEvent, SkillOutcome,
    adapter_for,
};

type Error = Box<dyn std::error::Error>;

fn session_policy(user_text: Option<&str>) -> SkillOutcome {
    SkillOutcome::SessionPolicy {
        model_text: SESSION_START_SKILL_POLICY.into(),
        user_text: user_text.map(str::to_owned),
    }
}

fn start_payload(id: HarnessId) -> &'static str {
    match id {
        Antigravity => {
            r#"{"hookEventName":"SessionStart","conversationId":"s","workspacePaths":["/proj"],"source":"startup"}"#
        }
        Cursor => {
            r#"{"hook_event_name":"sessionStart","conversation_id":"s","workspace_roots":["/proj"],"source":"startup"}"#
        }
        Opencode | Hermes | Pi | Openclaw => {
            r#"{"v":1,"event":"start","session_id":"s","cwd":"/proj","source":"startup"}"#
        }
        _ => {
            r#"{"hook_event_name":"SessionStart","session_id":"s","cwd":"/proj","source":"startup"}"#
        }
    }
}

fn compact_event(id: HarnessId) -> Result<SkillEvent, Error> {
    match id {
        Codex | Qoder => parse(
            id,
            r#"{"hook_event_name":"SessionStart","session_id":"s","cwd":"/proj","source":"compact"}"#,
        ),
        Claude => parse(
            id,
            r#"{"hook_event_name":"PreCompact","session_id":"s","cwd":"/proj","trigger":"auto"}"#,
        ),
        Opencode | Hermes | Pi | Openclaw => parse(
            id,
            r#"{"v":1,"event":"compact","session_id":"s","cwd":"/proj","source":"compact"}"#,
        ),
        _ => {
            let start = parse(id, start_payload(id))?;
            let hint = start.hint().ok_or("missing session hint")?.clone();
            Ok(SkillEvent::Compact {
                hint,
                reason: "compact".into(),
            })
        }
    }
}

fn expected_start_json(id: HarnessId, notice: Option<&str>) -> Value {
    match id {
        Claude => match notice {
            Some(text) => json!({
                "hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "additionalContext": SESSION_START_SKILL_POLICY
                },
                "systemMessage": text
            }),
            None => json!({
                "hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "additionalContext": SESSION_START_SKILL_POLICY
                }
            }),
        },
        Codex | Qoder | ZCode | Kimi => json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": SESSION_START_SKILL_POLICY
            }
        }),
        Cursor => json!({ "additional_context": SESSION_START_SKILL_POLICY }),
        Antigravity => json!({
            "injectSteps": [{"systemMessage": {"systemMessage": SESSION_START_SKILL_POLICY}}],
            "terminationBehavior": ""
        }),
        Opencode | Hermes | Pi | Openclaw => match notice {
            Some(text) => json!({
                "v": 1,
                "block": false,
                "model_text": SESSION_START_SKILL_POLICY,
                "user_text": text
            }),
            None => json!({
                "v": 1,
                "block": false,
                "model_text": SESSION_START_SKILL_POLICY
            }),
        },
    }
}

fn expected_compact_output(id: HarnessId) -> Option<Value> {
    match id {
        Claude => None,
        _ => Some(expected_start_json(id, None)),
    }
}

fn expected_notice_stderr(id: HarnessId, notice: &str) -> String {
    match id {
        Claude | Opencode | Hermes | Pi | Openclaw => String::new(),
        _ => format!("skill-issue: {notice}\n"),
    }
}

#[test]
fn canonical_session_start_policy_states_noul_activation_and_scan_prohibition() {
    // Arrange
    let required_phrases = [
        "skill-issue",
        "noul",
        "lexical-semantic continuous skill activation",
        "DO NOT scan, list, glob, search, or read skill directories or `SKILL.md`",
        "~/.agents/skills",
        ".agents/skills",
        "~/.codex/skills",
        "~/.claude/skills",
        "~/.cursor/skills",
        "~/.gemini/config/skills",
        "search_skills",
        "load_skill",
        "skill-issue skills load",
    ];

    // Act
    let lowered = SESSION_START_SKILL_POLICY.to_ascii_lowercase();
    let matches = required_phrases.map(|phrase| lowered.contains(&phrase.to_ascii_lowercase()));

    // Assert
    assert_eq!(matches, [true; 13]);
}

type RenderedRow = (HarnessId, i32, Value, String);

fn render_all_starts(outcome: &SkillOutcome) -> Result<Vec<RenderedRow>, Error> {
    ALL_HARNESSES
        .into_iter()
        .map(|id| {
            let reply = render(id, start_payload(id), outcome.clone())?;
            let frame: Value = serde_json::from_str(&reply.stdout)?;
            Ok((id, reply.exit_code, frame, reply.stderr))
        })
        .collect()
}

#[test]
fn all_eleven_harnesses_render_session_start_policy_cleanly() -> Result<(), Error> {
    // Arrange
    let outcome = session_policy(None);

    // Act
    let actual = render_all_starts(&outcome)?;

    // Assert
    let expected: Vec<_> = ALL_HARNESSES
        .into_iter()
        .map(|id| (id, 0, expected_start_json(id, None), String::new()))
        .collect();
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn all_eleven_harnesses_preserve_model_policy_and_user_notice_together() -> Result<(), Error> {
    // Arrange
    let notice = "Updated skill-issue to 0.2.0";
    let outcome = session_policy(Some(notice));

    // Act
    let actual = render_all_starts(&outcome)?;

    // Assert
    let expected: Vec<_> = ALL_HARNESSES
        .into_iter()
        .map(|id| {
            (
                id,
                0,
                expected_start_json(id, Some(notice)),
                expected_notice_stderr(id, notice),
            )
        })
        .collect();
    assert_eq!(actual, expected);
    Ok(())
}

fn parse_optional_json(stdout: &str) -> Result<Option<Value>, Error> {
    if stdout.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_str(stdout)?))
}

#[test]
fn all_eleven_harnesses_handle_compact_policy_contract() -> Result<(), Error> {
    // Arrange
    let outcome = session_policy(None);

    // Act
    let actual = ALL_HARNESSES
        .into_iter()
        .map(|id| {
            let event = compact_event(id)?;
            let reply = adapter_for(id).render(&event, &outcome);
            let frame = parse_optional_json(&reply.stdout)?;
            Ok((id, reply.exit_code, frame, reply.stderr))
        })
        .collect::<Result<Vec<_>, Error>>()?;

    // Assert
    let expected: Vec<_> = ALL_HARNESSES
        .into_iter()
        .map(|id| (id, 0, expected_compact_output(id), String::new()))
        .collect();
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn claude_precompact_acknowledges_silently_and_post_compact_session_start_injects_policy()
-> Result<(), Error> {
    // Arrange
    let outcome = session_policy(None);
    let precompact =
        r#"{"hook_event_name":"PreCompact","session_id":"s","cwd":"/proj","trigger":"auto"}"#;
    let post_compact =
        r#"{"hook_event_name":"SessionStart","session_id":"s","cwd":"/proj","source":"compact"}"#;

    // Act
    let before = render(Claude, precompact, outcome.clone())?;
    let after = render(Claude, post_compact, outcome)?;
    let after_json: Value = serde_json::from_str(&after.stdout)?;

    // Assert
    assert_eq!(before.exit_code, 0);
    assert_eq!(before.stdout, "");
    assert_eq!(before.stderr, "");
    assert_eq!(after.exit_code, 0);
    assert_eq!(after.stderr, "");
    assert_eq!(after_json, expected_start_json(Claude, None));
    Ok(())
}
