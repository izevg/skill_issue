use serde_json::{Value, json};
use skill_issue_application::{ApplicationError, push::McpInvocation};
use skill_issue_domain::session::{DeliveryChannel, SkillKey, TerminalPayload};
use skill_issue_harness::{
    HarnessId, SESSION_START_SKILL_POLICY,
    protocol::{HookBinding, HookEventEvidence, McpInsertion},
};

use super::{TOKEN_G1, TOKEN_G2};
use crate::fixture::{BODY, CATALOG, Error, FILE_SHA, Fixture, SKILL};

const PROMPT: &str = r#"{"hook_event_name":"UserPromptSubmit","session_id":"root","prompt":"Improve SQL queries","prompt_id":"p-1"}"#;
const START: &str = r#"{"hook_event_name":"SessionStart","session_id":"root","source":"startup"}"#;
const CLEAR: &str = r#"{"hook_event_name":"SessionStart","session_id":"root","source":"clear"}"#;
const RESUME: &str = r#"{"hook_event_name":"SessionStart","session_id":"root","source":"resume"}"#;

#[cfg(windows)]
const DRIVE: &str = "C:";
#[cfg(not(windows))]
const DRIVE: &str = "";

fn wt(path: &str) -> String {
    format!("{DRIVE}{path}")
}

fn unbound_load_payload() -> Value {
    json!({
        "schema_version": "1",
        "session_binding": "unbound",
        "scope_root_id": "global",
        "skill_id": SKILL,
        "content": BODY,
        "content_fingerprint": CATALOG,
        "file_sha256": format!("sha256:{FILE_SHA}"),
        "total_bytes": BODY.len(),
        "offset_bytes": 0,
        "returned_bytes": BODY.len(),
        "next_offset": null,
        "truncated": false
    })
}

fn codex_mcp_load_frame(cwd: &str, root: &str, tool_id: &str) -> String {
    json!({
        "hook_event_name": "PostToolUse",
        "session_id": "root",
        "cwd": cwd,
        "workspace_roots": [root],
        "tool_name": "mcp__skill_issue__load_skill",
        "tool_use_id": tool_id,
        "tool_input": {"skill_id": SKILL},
        "tool_response": unbound_load_payload()
    })
    .to_string()
}

fn context_of(stdout: &str) -> Result<String, Error> {
    let frame: Value = serde_json::from_str(stdout)?;
    Ok(frame["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .ok_or("missing additionalContext")?
        .to_owned())
}

fn evidence_for(
    binding: HookBinding,
    event_id: &str,
    mcp_insertion: Option<McpInsertion>,
) -> HookEventEvidence {
    HookEventEvidence {
        binding,
        parent: None,
        event_id: event_id.into(),
        host_turn_id: None,
        event_ts_ms: 1000,
        mcp_insertion,
    }
}

#[test]
fn prompt_hook_attaches_valid_session_token_to_recommendation() -> Result<(), Error> {
    // Arrange
    let base = Fixture::new()?.with_score(10_000);
    let session = base.session_ref();
    let fixture = base.with_delivery_token(session, TOKEN_G1);
    let binding = fixture.binding()?;

    // Act
    let response = fixture.run_prompt_event(PROMPT, binding, "p-1");

    // Assert
    assert_eq!(response.stderr, "");
    assert_eq!(
        context_of(&response.stdout)?,
        format!(
            "Relevant skills:\n- Required: {SKILL} \u{2014} SQL optimization\nLoad with load_skill(skill_id, session_token=\"{TOKEN_G1}\").\n"
        )
    );
    Ok(())
}

#[test]
fn prompt_hook_fails_open_when_session_token_lookup_errors() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?
        .with_score(10_000)
        .with_token_error(ApplicationError::StoreUnavailable("busy".into()));
    let binding = fixture.binding()?;

    // Act
    let response = fixture.run_prompt_event(PROMPT, binding, "p-1");

    // Assert
    assert_eq!(response.stderr, "");
    assert_eq!(
        context_of(&response.stdout)?,
        format!(
            "Relevant skills:\n- Required: {SKILL} \u{2014} SQL optimization\nLoad with load_skill(skill_id).\n"
        )
    );
    Ok(())
}

#[test]
fn session_start_emits_exact_generation_delivery_token() -> Result<(), Error> {
    // Arrange
    let base = Fixture::new()?;
    let session = base.session_ref();
    let fixture = base.with_delivery_token(session, TOKEN_G1);
    let binding = fixture.binding()?;

    // Act
    let response = fixture.run_start(START, binding);

    // Assert
    assert_eq!(response.stderr, "");
    assert_eq!(
        context_of(&response.stdout)?,
        format!(
            "{SESSION_START_SKILL_POLICY}Session delivery token: {TOKEN_G1} (pass as session_token to load_skill).\n"
        )
    );
    Ok(())
}

#[test]
fn clear_and_resume_resolve_next_and_fallback_generation_tokens() -> Result<(), Error> {
    // Arrange
    let base = Fixture::new()?;
    let gen1 = base.session_ref();
    let gen2 = gen1.with_generation(2);
    let both = base
        .with_delivery_token(gen1.clone(), TOKEN_G1)
        .with_delivery_token(gen2, TOKEN_G2);
    let fallback = Fixture::new()?.with_delivery_token(gen1, TOKEN_G1);

    // Act
    let clear_reply = both.run_start(CLEAR, both.binding()?);
    let resume_next = both.run_start(RESUME, both.binding()?);
    let resume_fallback = fallback.run_start(RESUME, fallback.binding()?);

    // Assert
    assert_eq!(
        context_of(&clear_reply.stdout)?,
        format!(
            "{SESSION_START_SKILL_POLICY}Session delivery token: {TOKEN_G2} (pass as session_token to load_skill).\n"
        )
    );
    assert_eq!(
        context_of(&resume_next.stdout)?,
        format!(
            "{SESSION_START_SKILL_POLICY}Session delivery token: {TOKEN_G2} (pass as session_token to load_skill).\n"
        )
    );
    assert_eq!(
        context_of(&resume_fallback.stdout)?,
        format!(
            "{SESSION_START_SKILL_POLICY}Session delivery token: {TOKEN_G1} (pass as session_token to load_skill).\n"
        )
    );
    Ok(())
}

#[test]
fn mcp_load_hook_with_matching_worktree_and_insertion_confirms_delivery() -> Result<(), Error> {
    // Arrange
    let tree = wt("/project");
    let fixture = Fixture::new()?.with_worktree(&tree);
    let session = fixture.session_ref();
    let binding = fixture.binding()?;
    let frame = codex_mcp_load_frame(&tree, &tree, "call-mcp-1");
    let insertion = McpInsertion {
        invocation: McpInvocation {
            session: session.clone(),
            tool_id: "call-mcp-1".into(),
            bound_id: None,
            channel: DeliveryChannel::Mcp,
            key: SkillKey::new("global", SKILL, CATALOG),
            event_ts_ms: 1000,
        },
        visible: BODY.into(),
        whole_untransformed: true,
        receipt_ts_ms: 1000,
    };

    // Act
    let response = fixture.run_hook_evidence(
        HarnessId::Codex,
        &frame,
        evidence_for(binding, "call-mcp-1", Some(insertion)),
        None,
    );

    // Assert
    assert_eq!(response.stderr, "");
    assert_eq!(fixture.staged().len(), 1);
    let terminals = fixture.terminals();
    assert_eq!(terminals.len(), 1);
    assert_eq!(terminals[0].session, session);
    assert!(matches!(
        &terminals[0].payload,
        TerminalPayload::FullSuccess {
            bytes,
            receipt_ts_ms: 1000,
            whole_untransformed: true,
            ..
        } if *bytes == BODY.len() as u64
    ));
    Ok(())
}

#[test]
fn mcp_load_hook_rejects_mismatched_cwd_or_workspace_root() -> Result<(), Error> {
    // Arrange
    let tree = wt("/project");
    let other = wt("/other");
    let fixture = Fixture::new()?.with_worktree(&tree);
    let bad_root = codex_mcp_load_frame(&tree, &other, "call-mcp-2");
    let bad_cwd = codex_mcp_load_frame(&other, &tree, "call-mcp-3");

    // Act
    let root_reply = fixture.run_hook_evidence(
        HarnessId::Codex,
        &bad_root,
        evidence_for(fixture.binding()?, "call-mcp-2", None),
        None,
    );
    let cwd_reply = fixture.run_hook_evidence(
        HarnessId::Codex,
        &bad_cwd,
        evidence_for(fixture.binding()?, "call-mcp-3", None),
        None,
    );

    // Assert
    assert_eq!(
        root_reply.stderr,
        "skill-issue: inconsistent_tool_worktree\n"
    );
    assert_eq!(
        cwd_reply.stderr,
        "skill-issue: inconsistent_tool_worktree\n"
    );
    assert!(fixture.staged().is_empty());
    assert!(fixture.terminals().is_empty());
    Ok(())
}

#[test]
fn mcp_load_hook_rejects_missing_or_conflicting_tool_id() -> Result<(), Error> {
    // Arrange
    let tree = wt("/project");
    let fixture = Fixture::new()?.with_worktree(&tree);
    let conflicting = codex_mcp_load_frame(&tree, &tree, "wrong-call");
    let agy_missing = json!({
        "hookEventName": "PostToolUse",
        "conversationId": "root",
        "workspacePaths": [tree],
        "toolCall": {
            "name": "mcp__skill-issue__load_skill",
            "args": {"skill_id": SKILL}
        },
        "toolResult": unbound_load_payload()
    })
    .to_string();
    let mut agy_session = fixture.session_ref();
    agy_session.key.harness = skill_issue_domain::session::HarnessNamespace::Antigravity;
    let agy_binding = HookBinding::from_verified_launcher(agy_session, "root".into(), None)
        .ok_or("invalid antigravity binding")?;

    // Act
    let conflict_reply = fixture.run_hook_evidence(
        HarnessId::Codex,
        &conflicting,
        evidence_for(fixture.binding()?, "call-mcp-1", None),
        None,
    );
    let missing_reply = fixture.run_hook_evidence(
        HarnessId::Antigravity,
        &agy_missing,
        evidence_for(agy_binding, "call-mcp-1", None),
        None,
    );

    // Assert
    assert_eq!(
        conflict_reply.stderr,
        "skill-issue: missing_or_conflicting_tool_id\n"
    );
    assert_eq!(
        missing_reply.stderr,
        "skill-issue: missing_or_conflicting_tool_id\n"
    );
    assert!(fixture.staged().is_empty());
    assert!(fixture.terminals().is_empty());
    Ok(())
}
