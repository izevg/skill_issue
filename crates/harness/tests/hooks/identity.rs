use skill_issue_harness::{
    ALL_HARNESSES, HarnessId, HarnessId::*, SkillEvent, adapter_for, protocol::HookBinding,
};

use super::{parse, path_fixture::native_path};

#[test]
fn registry_covers_canonical_slugs() {
    // Arrange
    let slugs = [
        "codex",
        "antigravity",
        "claude",
        "cursor",
        "qoder",
        "zcode",
        "kimi",
        "opencode",
        "hermes",
        "pi",
        "openclaw",
    ];

    // Act
    let adapters = ALL_HARNESSES.map(adapter_for);

    // Assert
    assert_eq!(
        adapters.each_ref().map(|adapter| adapter.id().as_str()),
        slugs
    );
    assert_eq!(slugs.map(HarnessId::from_slug), ALL_HARNESSES.map(Some));
}

#[test]
fn zcode_reads_snake_case_identity_when_both_cases_are_present()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hook_event_name":"SessionStart","hookEventName":"Stop","session_id":"actual","sessionId":"ignored","cwd":"/repo"}"#;

    // Act
    let event = parse(ZCode, input)?;

    // Assert
    assert!(matches!(event, SkillEvent::SessionStart { .. }));
    assert_eq!(
        event
            .hint()
            .and_then(|hint| hint.host_session_id.as_deref()),
        Some("actual")
    );
    Ok(())
}

#[test]
fn claude_subagent_stop_preserves_child_identity() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hook_event_name":"SubagentStop","session_id":"root","agent_id":"c1","stop_hook_active":true}"#;

    // Act
    let event = parse(Claude, input)?;

    // Assert
    assert!(matches!(
        event,
        SkillEvent::Stop {
            already_continuing: true,
            ..
        }
    ));
    assert_eq!(
        event.hint().map(|hint| (
            hint.host_session_id.as_deref(),
            hint.child_id_opt.as_deref(),
            hint.is_subagent
        )),
        Some((Some("root"), Some("c1"), true))
    );
    Ok(())
}

#[test]
fn unknown_subagent_is_distinct_from_parent() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hook_event_name":"SubagentStop","session_id":"root"}"#;

    // Act
    let event = parse(Claude, input)?;

    // Assert
    assert!(matches!(event, SkillEvent::Stop { .. }));
    assert_eq!(
        event
            .hint()
            .map(|hint| (hint.is_subagent, hint.child_id_opt.as_deref())),
        Some((true, None))
    );
    Ok(())
}

#[test]
fn kimi_main_sentinel_is_not_a_child() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let main = r#"{"hook_event_name":"SessionStart","session_id":"root","agent_id":"main"}"#;
    let child = r#"{"hook_event_name":"SessionStart","session_id":"root","agent_id":"worker"}"#;

    // Act
    let events = [parse(Kimi, main)?, parse(Kimi, child)?];

    // Assert
    let identities = events.each_ref().map(|event| {
        event
            .hint()
            .map(|hint| (hint.is_subagent, hint.child_id_opt.as_deref()))
    });
    assert_eq!(
        identities,
        [Some((false, None)), Some((true, Some("worker")))]
    );
    Ok(())
}

#[test]
fn cursor_prefers_conversation_id_and_preserves_root_order()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hook_event_name":"sessionStart","conversation_id":"c","session_id":"s","workspace_roots":["/repo","/other","/repo"],"model":" m "}"#;

    // Act
    let event = parse(Cursor, input)?;

    // Assert
    let hint = event.hint().ok_or("missing session hint")?;
    assert!(matches!(event, SkillEvent::SessionStart { .. }));
    assert_eq!(hint.host_session_id.as_deref(), Some("c"));
    let roots: Vec<_> = hint.roots.iter().map(std::path::PathBuf::from).collect();
    assert_eq!(roots, [native_path("/repo"), native_path("/other")]);
    assert_eq!(
        hint.cwd.as_deref().map(std::path::PathBuf::from),
        Some(native_path("/repo"))
    );
    assert_eq!(hint.model.as_deref(), Some("m"));
    Ok(())
}

#[test]
fn cwd_cannot_supply_session_identity() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let input = r#"{"hook_event_name":"SessionStart","cwd":"/repo"}"#;

    // Act
    let event = parse(Codex, input)?;

    // Assert
    assert!(matches!(event, SkillEvent::SessionStart { .. }));
    assert_eq!(
        event.hint().map(|hint| hint.host_session_id.as_deref()),
        Some(None)
    );
    Ok(())
}

#[test]
fn child_key_keeps_host_and_child_boundaries() {
    use skill_issue_domain::session::HostIdentity;

    // Arrange
    let ids = [("parent", "xchild"), ("parentx", "child")];

    // Act
    let keys = ids.map(|(host, child)| HookBinding::child_identity(host, child));

    // Assert
    assert_eq!(
        keys,
        [
            HostIdentity::Child("6:parentxchild".into()),
            HostIdentity::Child("7:parentxchild".into())
        ]
    );
}

#[test]
fn antigravity_child_hint_cannot_be_mistaken_for_a_root() -> Result<(), Box<dyn std::error::Error>>
{
    // Arrange
    let input = r#"{"hookEventName":"SessionStart","conversationId":"p","childId":"worker","workspacePaths":["/repo"]}"#;

    // Act
    let event = parse(Antigravity, input)?;

    // Assert
    assert_eq!(
        event.hint().map(|hint| (
            hint.host_session_id.as_deref(),
            hint.child_id_opt.as_deref(),
            hint.is_subagent
        )),
        Some((Some("p"), Some("worker"), true))
    );
    Ok(())
}
