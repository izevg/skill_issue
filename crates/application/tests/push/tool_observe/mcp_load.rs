use skill_issue_application::ports::LoadStageOutcome;
use skill_issue_application::push::{
    McpInvocation, McpLoadPayload, McpLoadSkillObservation, McpVisibilityReceipt, ToolInput,
    ToolObserveDeps, ToolObserveOutcome, ToolObserveRequest, handle_tool_observed,
};
use skill_issue_domain::governor::derive_mcp_invocation_id;
use skill_issue_domain::session::{DeliveryChannel, SkillKey, TerminalPayload, TransitionOutcome};

use super::*;

mod origins;

const BODY_64: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn unbound_payload() -> McpLoadPayload {
    McpLoadPayload {
        schema_version: "1".into(),
        session_binding: "unbound".into(),
        context_generation: None,
        scope_root_id: ROOT_ID.into(),
        skill_id: "sql-opt".into(),
        content: BODY_64.into(),
        content_fingerprint: "sha256:fp-sql-opt".into(),
        file_sha256: "sha256:file-sql-opt".into(),
        total_bytes: BODY_64.len() as u64,
        offset_bytes: 0,
        returned_bytes: BODY_64.len() as u64,
        next_offset: None,
        truncated: false,
        invocation_id: None,
    }
}

fn bound_payload(generation: u64, invocation_id: u64) -> McpLoadPayload {
    McpLoadPayload {
        session_binding: "bound".into(),
        context_generation: Some(generation),
        invocation_id: Some(invocation_id),
        ..unbound_payload()
    }
}

fn obs(
    requested: &str,
    is_error: bool,
    has_raw_response: bool,
    response: Option<McpLoadPayload>,
) -> McpLoadSkillObservation {
    McpLoadSkillObservation {
        requested_skill: Some(requested.into()),
        expected_fingerprint: None,
        input_conflict: false,
        has_range: false,
        is_error,
        truncated: None,
        ranged_or_partial: None,
        has_raw_response,
        response,
        diagnostic: None,
    }
}

struct CaseSpec<'a> {
    session_id: &'a str,
    tool_id: &'a str,
    stage: LoadStageOutcome,
    body_hash: Option<&'a str>,
    terminal_inv: Option<u64>,
    visibility: Option<bool>,
    live_bytes: u64,
}

fn unbound_spec<'a>(
    session_id: &'a str,
    tool_id: &'a str,
    body_hash: Option<&'a str>,
    receipt: bool,
) -> CaseSpec<'a> {
    CaseSpec {
        session_id,
        tool_id,
        stage: LoadStageOutcome::Staged,
        body_hash,
        terminal_inv: None,
        visibility: receipt.then_some(true),
        live_bytes: 64,
    }
}

fn bound_spec<'a>(session_id: &'a str, tool_id: &'a str, stage: LoadStageOutcome) -> CaseSpec<'a> {
    CaseSpec {
        session_id,
        tool_id,
        stage,
        body_hash: Some("file-sql-opt"),
        terminal_inv: Some(41),
        visibility: Some(true),
        live_bytes: 64,
    }
}

fn run_mcp_case(
    spec: CaseSpec<'_>,
    observation: McpLoadSkillObservation,
) -> Result<
    (
        ToolObserveOutcome,
        u64,
        crate::fixtures::memory_store::MemoryStore,
    ),
    String,
> {
    run_with_origin(spec, observation, 2_000, |_, _| {})
}

fn run_with_origin(
    spec: CaseSpec<'_>,
    observation: McpLoadSkillObservation,
    event_ts_ms: i64,
    edit_origin: impl FnOnce(&mut McpInvocation, &mut VisibilityInput),
) -> Result<
    (
        ToolObserveOutcome,
        u64,
        crate::fixtures::memory_store::MemoryStore,
    ),
    String,
> {
    let (sref, store, fs, clock) = native_fixture(spec.session_id, 2_000)?;
    set_live_artifact_bytes(&fs, spec.live_bytes)?;
    if let Some(hex) = spec.body_hash {
        fs.set_digest(BODY_64.as_bytes(), hex);
    }
    let key = SkillKey::new(ROOT_ID, "sql-opt", "sha256:fp-sql-opt");
    let inv = spec
        .terminal_inv
        .unwrap_or_else(|| derive_mcp_invocation_id(&sref, spec.tool_id));
    store
        .stages
        .set((sref.clone(), key.clone(), inv), spec.stage);
    store
        .terminals
        .set((sref.clone(), key, inv), TransitionOutcome::Applied);
    let deps = ToolObserveDeps {
        store: &store,
        fs: &fs,
        clock: &clock,
    };
    let visibility_receipt = spec.visibility.map(|whole| {
        let bridge = MemoryFs::default();
        let mut visibility = VisibilityInput {
            body: BODY_64,
            digest: "file-sql-opt",
            time_ms: 2_000,
        };
        let mut origin = McpInvocation {
            session: sref.clone(),
            tool_id: spec.tool_id.into(),
            bound_id: spec.terminal_inv,
            channel: DeliveryChannel::Mcp,
            key: SkillKey::new(ROOT_ID, "sql-opt", "sha256:fp-sql-opt"),
            event_ts_ms,
        };
        edit_origin(&mut origin, &mut visibility);
        bridge.set_digest(visibility.body.as_bytes(), visibility.digest);
        Box::new(McpVisibilityReceipt::from_verified_insertion(
            &bridge,
            origin,
            visibility.body,
            whole,
            visibility.time_ms,
        ))
    });
    let req = ToolObserveRequest {
        session: sref,
        tool_id: spec.tool_id.into(),
        input: ToolInput::McpLoadSkill {
            observation: Box::new(observation),
            visibility_receipt,
        },
        workspace_rel_path: None,
        host_receipt: None,
        event_ts_ms,
    };
    Ok((handle_tool_observed(&deps, &req), inv, store))
}

fn set_live_artifact_bytes(fs: &MemoryFs, bytes: u64) -> Result<(), String> {
    let mut stats = fs.stats.borrow_mut();
    let artifact = stats
        .get_mut(&(ROOT_ID.into(), SKILL_PATH.into()))
        .ok_or("fixture missing stat route")?
        .as_mut()
        .map_err(|error| error.to_string())?
        .as_mut()
        .ok_or("fixture missing artifact")?;
    artifact.utf8_bytes = bytes;
    Ok(())
}

struct VisibilityInput {
    body: &'static str,
    digest: &'static str,
    time_ms: i64,
}

#[test]
fn verified_visibility_receipt_promotes_unbound_mcp_load_to_delivered() -> Result<(), String> {
    // Arrange
    let observation = obs("SQL-OPT", false, true, Some(unbound_payload()));
    let spec = unbound_spec("mcp-ok", "call-mcp-1", Some("file-sql-opt"), true);

    // Act
    let (out, inv, store) = run_mcp_case(spec, observation)?;

    // Assert
    let terminals = store.terminal_calls.borrow();
    assert_eq!(out, ToolObserveOutcome::DeliveredMcp);
    assert_eq!(store.stage_calls.borrow().len(), 1);
    assert_eq!(terminals.len(), 1);
    assert_eq!(terminals[0].channel, DeliveryChannel::Mcp);
    assert_eq!(terminals[0].invocation_id, inv);
    assert_eq!(
        terminals[0].payload,
        TerminalPayload::FullSuccess {
            digest: "sha256:file-sql-opt".into(),
            bytes: 64,
            receipt_ts_ms: 2_000,
            whole_untransformed: true,
        }
    );
    Ok(())
}

#[test]
fn authenticated_observation_without_visibility_receipt_records_load_requested_never_delivered()
-> Result<(), String> {
    // Arrange
    let observation = obs("sql-opt", false, true, Some(unbound_payload()));
    let spec = unbound_spec("mcp-plain", "call-plain-1", Some("file-sql-opt"), false);

    // Act
    let (out, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(out, ToolObserveOutcome::LoadRequested);
    assert_eq!(store.stage_calls.borrow().len(), 1);
    assert!(store.terminal_calls.borrow().is_empty());
    Ok(())
}

#[test]
fn verified_visibility_receipt_promotes_bound_mcp_load_without_restaging() -> Result<(), String> {
    // Arrange
    let mut observation = obs("sql-opt", false, true, Some(bound_payload(1, 41)));
    observation.expected_fingerprint = Some("sha256:fp-sql-opt".into());
    let spec = bound_spec(
        "mcp-bound-ok",
        "call-bound-1",
        LoadStageOutcome::DuplicateReceipt,
    );

    // Act
    let (out, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    let terminals = store.terminal_calls.borrow();
    assert_eq!(out, ToolObserveOutcome::DeliveredMcp);
    assert!(store.stage_calls.borrow().is_empty());
    assert_eq!(terminals.len(), 1);
    assert_eq!(terminals[0].invocation_id, 41);
    Ok(())
}

#[test]
fn bound_mcp_load_with_mismatched_generation_is_rejected_without_staging() -> Result<(), String> {
    // Arrange
    let observation = obs("sql-opt", false, true, Some(bound_payload(99, 41)));
    let spec = bound_spec(
        "mcp-bound-stale",
        "call-bound-stale",
        LoadStageOutcome::Staged,
    );

    // Act
    let (out, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(out, ToolObserveOutcome::NoOp);
    assert!(store.stage_calls.borrow().is_empty());
    assert!(store.terminal_calls.borrow().is_empty());
    Ok(())
}

fn only_terminal(store: &crate::fixtures::memory_store::MemoryStore) -> Option<TerminalPayload> {
    let calls = store.terminal_calls.borrow();
    (calls.len() == 1).then(|| calls[0].payload.clone())
}

#[test]
fn mismatched_expected_fingerprint_selector_never_reaches_delivered() -> Result<(), String> {
    // Arrange
    let mut observation = obs("sql-opt", false, true, Some(unbound_payload()));
    observation.expected_fingerprint = Some("sha256:other-pin".into());
    let spec = unbound_spec("mcp-pin-mismatch", "call-pin", Some("file-sql-opt"), true);

    // Act
    let (out, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(out, ToolObserveOutcome::LoadUnknown);
    assert!(matches!(
        only_terminal(&store),
        Some(TerminalPayload::Partial { .. })
    ));
    Ok(())
}

#[test]
fn forged_sha256_in_mcp_load_response_never_reaches_delivered() -> Result<(), String> {
    // Arrange
    let observation = obs("sql-opt", false, true, Some(unbound_payload()));
    let spec = unbound_spec(
        "mcp-forged",
        "call-forged",
        Some("tampered-body-hash"),
        true,
    );

    // Act
    let (out, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(out, ToolObserveOutcome::LoadUnknown);
    assert!(matches!(
        only_terminal(&store),
        Some(TerminalPayload::Partial { .. })
    ));
    Ok(())
}

#[test]
fn absent_mcp_tool_response_records_honest_load_requested_only() -> Result<(), String> {
    // Arrange
    let observation = obs("sql-opt", false, false, None);
    let spec = unbound_spec("mcp-absent", "call-absent", None, false);

    // Act
    let (out, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(out, ToolObserveOutcome::LoadRequested);
    assert_eq!(store.stage_calls.borrow().len(), 1);
    assert!(store.terminal_calls.borrow().is_empty());
    Ok(())
}

#[test]
fn errored_mcp_load_records_unknown_and_never_promotes() -> Result<(), String> {
    // Arrange
    let observation = obs("sql-opt", true, true, Some(unbound_payload()));
    let spec = unbound_spec("mcp-err", "call-err", None, true);

    // Act
    let (out, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(out, ToolObserveOutcome::LoadUnknown);
    assert!(matches!(
        store.terminal_calls.borrow().as_slice(),
        [call] if matches!(call.payload, TerminalPayload::Failed { .. })
    ));
    Ok(())
}

#[test]
fn already_delivered_binding_is_never_downgraded_by_subsequent_errored_load() -> Result<(), String>
{
    // Arrange
    let mut observation = obs("sql-opt", true, true, Some(unbound_payload()));
    observation.truncated = Some(true);
    let spec = CaseSpec {
        stage: LoadStageOutcome::AlreadyDelivered,
        ..unbound_spec("mcp-keep-deliv", "call-later-err", None, true)
    };

    // Act
    let (out, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(out, ToolObserveOutcome::NoOp);
    assert!(store.terminal_calls.borrow().is_empty());
    Ok(())
}

#[test]
fn unbound_incomplete_visibility_only_commits_a_partial_terminal() -> Result<(), String> {
    let observation = obs("sql-opt", false, true, Some(unbound_payload()));
    let spec = CaseSpec {
        visibility: Some(false),
        ..unbound_spec("mcp-partial", "call-partial", Some("file-sql-opt"), true)
    };

    let (outcome, _, store) = run_mcp_case(spec, observation)?;
    let terminal = only_terminal(&store);

    assert_eq!(outcome, ToolObserveOutcome::LoadUnknown);
    assert!(matches!(terminal, Some(TerminalPayload::Partial { .. })));
    Ok(())
}

#[test]
fn bound_incomplete_visibility_preserves_the_original_invocation() -> Result<(), String> {
    let observation = obs("sql-opt", false, true, Some(bound_payload(1, 41)));
    let spec = CaseSpec {
        visibility: Some(false),
        ..bound_spec("bound-partial", "call", LoadStageOutcome::PendingConflict)
    };

    let (outcome, _, store) = run_mcp_case(spec, observation)?;
    let terminals = store.terminal_calls.borrow();

    assert_eq!(outcome, ToolObserveOutcome::LoadUnknown);
    assert!(store.stage_calls.borrow().is_empty());
    assert!(matches!(terminals.as_slice(),
        [report] if report.invocation_id == 41 && matches!(report.payload, TerminalPayload::Partial { .. })));
    Ok(())
}
