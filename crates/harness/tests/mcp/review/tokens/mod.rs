mod hook;

use serde_json::json;
use skill_issue_domain::session::{DeliveryChannel, TerminalPayload};
use skill_issue_harness::mcp::McpOptions;

use super::result;
use crate::{
    error_code,
    fixture::{BODY, Error, Fixture},
    init, tool,
};

pub(super) const TOKEN_G1: &str = "st_0123456789abcdef0123456789abcdef";
pub(super) const TOKEN_G2: &str = "st_fedcba9876543210fedcba9876543210";
const TOKEN_STALE: &str = "st_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[test]
fn valid_session_token_on_unbound_load_stages_and_confirms_delivery() -> Result<(), Error> {
    // Arrange
    let base = Fixture::new()?;
    let session = base.session_ref();
    let fixture = base.with_token_lookup(TOKEN_G1, session.clone());
    let input = [
        init("2025-06-18"),
        tool(
            2,
            "load_skill",
            json!({"skill_id": "sql-opt", "session_token": TOKEN_G1}),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    let load = result(&frames[1]);
    assert_eq!(load["session_binding"], "bound");
    assert_eq!(load["context_generation"], 1);
    assert_eq!(load["delivery_state"], "load_requested");
    assert_eq!(load["invocation_id"], 41);
    assert_eq!(load.get("session_token_stale"), None);
    assert_eq!(fixture.staged().len(), 1);
    let terminals = fixture.terminals();
    assert_eq!(terminals.len(), 1);
    assert_eq!(terminals[0].session, session);
    assert_eq!(terminals[0].invocation_id, 41);
    assert_eq!(terminals[0].channel, DeliveryChannel::Mcp);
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
fn invalid_session_token_syntax_on_load_is_rejected_before_resolution() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        init("2025-06-18"),
        tool(
            2,
            "load_skill",
            json!({"skill_id": "sql-opt", "session_token": "bad-token"}),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    assert_eq!(error_code(&frames[1]), "INVALID_ARGS");
    assert!(fixture.staged().is_empty());
    assert!(fixture.terminals().is_empty());
    Ok(())
}

#[test]
fn already_delivered_token_bound_load_does_not_confirm_delivery_again() -> Result<(), Error> {
    // Arrange
    let base = Fixture::new()?.with_delivered(DeliveryChannel::Mcp);
    let session = base.session_ref();
    let fixture = base.with_token_lookup(TOKEN_G1, session);
    let input = [
        init("2025-06-18"),
        tool(
            2,
            "load_skill",
            json!({"skill_id": "sql-opt", "session_token": TOKEN_G1}),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    let load = result(&frames[1]);
    assert_eq!(load["delivery_state"], "delivered");
    assert_eq!(load.get("invocation_id"), None);
    assert!(fixture.terminals().is_empty());
    Ok(())
}

#[test]
fn launcher_bound_load_accepts_matching_token_without_auto_confirming() -> Result<(), Error> {
    // Arrange
    let base = Fixture::new()?;
    let session = base.session_ref();
    let fixture = base.with_token_lookup(TOKEN_G1, session);
    let binding = fixture.binding()?;
    let input = [
        init("2025-06-18"),
        tool(
            2,
            "load_skill",
            json!({"skill_id": "sql-opt", "session_token": TOKEN_G1}),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, Some(binding), McpOptions::default())?;

    // Assert
    let load = result(&frames[1]);
    assert_eq!(load["session_binding"], "bound");
    assert_eq!(load["delivery_state"], "load_requested");
    assert_eq!(fixture.staged().len(), 1);
    assert!(fixture.terminals().is_empty());
    Ok(())
}

#[test]
fn launcher_bound_load_rejects_mismatched_or_unknown_session_token() -> Result<(), Error> {
    // Arrange
    let base = Fixture::new()?;
    let other_gen = base.session_ref().with_generation(2);
    let fixture = base.with_token_lookup(TOKEN_G2, other_gen);
    let binding = fixture.binding()?;
    let input = [
        init("2025-06-18"),
        tool(
            2,
            "load_skill",
            json!({"skill_id": "sql-opt", "session_token": TOKEN_G2}),
        ),
        tool(
            3,
            "load_skill",
            json!({"skill_id": "sql-opt", "session_token": TOKEN_STALE}),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, Some(binding), McpOptions::default())?;

    // Assert
    assert_eq!(error_code(&frames[1]), "SESSION_BINDING_CONFLICT");
    assert_eq!(error_code(&frames[2]), "SESSION_BINDING_CONFLICT");
    assert!(fixture.staged().is_empty());
    assert!(fixture.terminals().is_empty());
    Ok(())
}

#[test]
fn stale_session_token_on_unbound_load_reports_stale_without_staging() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        init("2025-06-18"),
        tool(
            2,
            "load_skill",
            json!({"skill_id": "sql-opt", "session_token": TOKEN_STALE}),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    let load = result(&frames[1]);
    assert_eq!(load["session_binding"], "unbound");
    assert_eq!(load["session_token_stale"], true);
    assert_eq!(load.get("context_generation"), None);
    assert!(fixture.staged().is_empty());
    assert!(fixture.terminals().is_empty());
    Ok(())
}

#[test]
fn resource_and_reference_attach_generation_and_stale_scope_fields() -> Result<(), Error> {
    // Arrange
    let base = Fixture::new()?;
    let session = base.session_ref();
    let fixture = base.with_token_lookup(TOKEN_G1, session);
    let input = [
        init("2025-06-18"),
        tool(
            2,
            "read_skill_resource",
            json!({"skill_id": "sql-opt", "path": "references/a.md", "session_token": TOKEN_G1}),
        ),
        tool(
            3,
            "read_skill_resource",
            json!({"skill_id": "sql-opt", "path": "references/a.md", "session_token": TOKEN_STALE}),
        ),
        tool(
            4,
            "load_skill_reference",
            json!({"skill_key": "sql-opt", "session_token": TOKEN_G1}),
        ),
        tool(
            5,
            "load_skill_reference",
            json!({"skill_key": "sql-opt", "session_token": TOKEN_STALE}),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    let bound_res = result(&frames[1]);
    let stale_res = result(&frames[2]);
    let bound_ref = result(&frames[3]);
    let stale_ref = result(&frames[4]);
    assert_eq!(bound_res["session_binding"], "bound");
    assert_eq!(bound_res["context_generation"], 1);
    assert_eq!(bound_res.get("session_token_stale"), None);
    assert_eq!(stale_res["session_binding"], "unbound");
    assert_eq!(stale_res.get("context_generation"), None);
    assert_eq!(stale_res["session_token_stale"], true);
    assert_eq!(bound_ref["session_binding"], "bound");
    assert_eq!(bound_ref["context_generation"], 1);
    assert_eq!(bound_ref.get("session_token_stale"), None);
    assert_eq!(stale_ref["session_binding"], "unbound");
    assert_eq!(stale_ref.get("context_generation"), None);
    assert_eq!(stale_ref["session_token_stale"], true);
    Ok(())
}
