use serde_json::json;
use skill_issue_application::{ApplicationError, ports::LifecycleTransition};
use skill_issue_harness::mcp::{McpOptions, error_envelope};

use crate::{
    error_code,
    fixture::{BODY, Error, Fixture},
    init, request, tool,
};

#[test]
fn claim_without_launcher_verification_cannot_stage_delivery() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        request(
            1,
            "initialize",
            json!({"_meta":{"session":{"harness_id":"codex","host_session_id":"root"}}}),
        ),
        tool(2, "load_skill", json!({"skill_id":"sql-opt"})),
    ];

    // Act
    let frames = fixture.transcript(&input, None, McpOptions::default())?;

    // Assert
    let load = &frames[1]["result"]["structuredContent"];
    assert_eq!(load["session_binding"], "unbound");
    assert_eq!(load["content"], BODY);
    assert_eq!(load.get("context_generation"), None);
    assert_eq!(load.get("delivery_state"), None);
    assert_eq!(load.get("invocation_id"), None);
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn verified_binding_stages_whole_content_without_confirming_delivery() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let binding = fixture.binding()?;
    let input = [
        init("2025-06-18"),
        tool(2, "load_skill", json!({"skill_id":"sql-opt"})),
    ];

    // Act
    let frames = fixture.transcript(&input, Some(binding), McpOptions::default())?;

    // Assert
    let load = &frames[1]["result"]["structuredContent"];
    assert_eq!(load["session_binding"], "bound");
    assert_eq!(load["delivery_state"], "load_requested");
    assert_eq!(load["context_generation"], 1);
    assert_eq!(load["invocation_id"], 41);
    let stages = fixture.staged();
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0].slot.invocation_id, 41);
    assert_eq!(stages[0].slot.expected_bytes, BODY.len() as u64);
    assert_eq!(stages[0].slot.deadline_ms, 6000);
    Ok(())
}

#[test]
fn conflicting_claim_rejects_initialize_and_keeps_tools_unavailable() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let binding = fixture.binding()?;
    let input = [
        request(
            1,
            "initialize",
            json!({"_meta":{"session":{"harness_id":"codex","host_session_id":"other"}}}),
        ),
        tool(2, "load_skill", json!({"skill_id":"sql-opt"})),
    ];

    // Act
    let frames = fixture.transcript(&input, Some(binding), McpOptions::default())?;

    // Assert
    assert_eq!(
        frames[0]["error"]["data"]["error"]["code"],
        "SESSION_BINDING_CONFLICT"
    );
    assert_eq!(frames[1]["error"]["code"], -32002);
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn stale_fingerprint_returns_no_file_content() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let input = [
        init("2025-06-18"),
        tool(
            2,
            "load_skill",
            json!({
                "skill_id":"sql-opt","expected_fingerprint":format!("sha256:{}", "0".repeat(64))
            }),
        ),
    ];

    // Act
    let frames = fixture.transcript(&input, Some(fixture.binding()?), McpOptions::default())?;

    // Assert
    assert_eq!(error_code(&frames[1]), "FINGERPRINT_MISMATCH");
    assert_eq!(
        frames[1]["result"]["structuredContent"].get("content"),
        None
    );
    assert!(fixture.staged().is_empty());
    Ok(())
}

#[test]
fn ambiguity_is_preserved_in_resource_error() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let args = json!({"skill_id":"sql-opt","section":"Shared"});

    // Act
    let frames = read_resource(&fixture, args)?;

    // Assert
    assert_eq!(error_code(&frames[1]), "AMBIGUOUS_RESOURCE");
    assert_eq!(
        frames[1]["result"]["structuredContent"]["error"]["details"]["candidates"],
        json!(["references/a.md", "references/b.md"])
    );
    Ok(())
}

#[test]
fn traversal_never_echoes_the_requested_path() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let args = json!({"skill_id":"sql-opt","path":"../private-marker"});

    // Act
    let frames = read_resource(&fixture, args)?;

    // Assert
    assert_eq!(error_code(&frames[1]), "PATH_TRAVERSAL");
    assert!(!frames[1].to_string().contains("private-marker"));
    Ok(())
}

fn read_resource(
    fixture: &Fixture,
    args: serde_json::Value,
) -> Result<Vec<serde_json::Value>, Error> {
    let input = [init("2025-06-18"), tool(2, "read_skill_resource", args)];
    fixture.transcript(&input, None, McpOptions::default())
}

#[test]
fn error_envelopes_hide_scorer_diagnostics_and_preserve_public_reason() {
    // Arrange
    let errors = [
        ApplicationError::ScorerAuthFailed("test-secret".into()),
        ApplicationError::ScorerUnavailable {
            reason: "invocation_budget".into(),
            detail: "test-secret".into(),
        },
        ApplicationError::PrivacyPolicyBlocked("test-secret".into()),
    ];

    // Act
    let envelopes = errors.each_ref().map(error_envelope);

    // Assert
    assert_eq!(
        envelopes
            .each_ref()
            .map(|value| value["error"]["code"].clone()),
        [
            json!("SCORER_AUTH_FAILED"),
            json!("SCORER_UNAVAILABLE"),
            json!("PRIVACY_POLICY_BLOCKED"),
        ]
    );
    assert_eq!(
        envelopes[1]["error"]["details"]["reason"],
        "invocation_budget"
    );
    assert!(
        envelopes
            .iter()
            .all(|value| !value.to_string().contains("test-secret"))
    );
}

#[test]
fn public_error_categories_preserve_retryability_without_private_details() {
    // Arrange
    let message = String::from("private detail");
    let cases = [
        (
            ApplicationError::StoreUnavailable(message.clone()),
            "STORE_BUSY",
            true,
        ),
        (
            ApplicationError::StoreCorrupt(message.clone()),
            "STORE_CORRUPT",
            false,
        ),
        (
            ApplicationError::ResourceNotFound(message.clone()),
            "RESOURCE_NOT_FOUND",
            false,
        ),
        (
            ApplicationError::PreImageMismatch(message.clone()),
            "PRE_IMAGE_MISMATCH",
            false,
        ),
        (
            ApplicationError::PostImageMismatch(message.clone()),
            "POST_IMAGE_MISMATCH",
            false,
        ),
        (
            ApplicationError::GuardedWriteRequired(message.clone()),
            "GUARDED_WRITE_REQUIRED",
            false,
        ),
        (
            ApplicationError::UpdateFailed(message.clone()),
            "INTERNAL_ERROR",
            false,
        ),
        (
            ApplicationError::ScorerConfigInvalid(message.clone()),
            "SCORER_CONFIG_INVALID",
            false,
        ),
        (
            ApplicationError::ScorerModelPinMissing(message.clone()),
            "SCORER_MODEL_PIN_MISSING",
            false,
        ),
        (
            ApplicationError::ScorerTransportPolicyDenied(message.clone()),
            "SCORER_TRANSPORT_POLICY_DENIED",
            false,
        ),
        (
            ApplicationError::Domain(skill_issue_domain::DomainError::EmptyField(
                "private detail",
            )),
            "INVALID_ARGS",
            false,
        ),
    ];

    // Act
    let values = cases.each_ref().map(|(error, _, _)| error_envelope(error));

    // Assert
    let expected = cases.map(|(_, code, retry)| (json!(code), json!(retry)));
    assert_eq!(
        values.each_ref().map(|value| (
            value["error"]["code"].clone(),
            value["error"]["retryable"].clone()
        )),
        expected
    );
    assert!(
        values
            .iter()
            .all(|value| !value.to_string().contains(&message))
    );
}

#[test]
fn public_containment_codes_are_allowlisted() {
    // Arrange
    let codes = [
        "SYMLINK_ESCAPE",
        "SYMLINK_LOOP",
        "DEPTH_EXCEEDED",
        "PERMISSION_DENIED",
        "INVALID_FILE_TYPE",
        "PRIVATE_CODE",
    ];

    // Act
    let replies = codes.map(|code| {
        error_envelope(&ApplicationError::ContainmentDenied {
            code,
            detail: "private detail".into(),
        })
    });

    // Assert
    assert_eq!(
        replies.map(|reply| reply["error"]["code"].clone()),
        [
            json!("SYMLINK_ESCAPE"),
            json!("SYMLINK_LOOP"),
            json!("DEPTH_EXCEEDED"),
            json!("PERMISSION_DENIED"),
            json!("INVALID_FILE_TYPE"),
            json!("INTERNAL_ERROR"),
        ]
    );
}

#[test]
fn overlay_recovery_error_reports_backup_and_nested_codes_without_private_details() {
    // Arrange
    let error = ApplicationError::OverlayRecovery {
        backup_id: "bkp-42".into(),
        refresh: Box::new(ApplicationError::StoreUnavailable("private-refresh".into())),
        restore: Box::new(ApplicationError::PostImageMismatch(
            "private-restore".into(),
        )),
    };

    // Act
    let envelope = error_envelope(&error);

    // Assert
    assert_eq!(envelope["error"]["code"], "OVERLAY_RECOVERY_REQUIRED");
    assert_eq!(envelope["error"]["retryable"], false);
    assert_eq!(
        envelope["error"]["details"],
        json!({
            "rolled_back": false,
            "recovery_backup_id": "bkp-42",
            "refresh_error": "STORE_BUSY",
            "rollback_error": "POST_IMAGE_MISMATCH",
        })
    );
    assert!(!envelope.to_string().contains("private-refresh"));
    assert!(!envelope.to_string().contains("private-restore"));
}

#[test]
fn startup_validates_scorer_before_accepting_mcp_requests() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?.with_bad_scorer();

    // Act
    let result = fixture.exchange(b"{}\n", &|| Ok(None), McpOptions::default());

    // Assert
    assert_eq!(
        result.err().map(|error| error.to_string()).as_deref(),
        Some("MCP startup configuration failed")
    );
    Ok(())
}

#[test]
fn hook_runner_uses_verified_event_metadata_for_lifecycle() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let binding = fixture.binding()?;
    let start = r#"{"hook_event_name":"SessionStart","session_id":"root","source":"startup"}"#;

    // Act
    let response = fixture.run_start(start, binding);

    // Assert
    let frame: serde_json::Value = serde_json::from_str(&response.stdout)?;
    assert_eq!(response.exit_code, 0);
    assert_eq!(
        frame,
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": skill_issue_harness::SESSION_START_SKILL_POLICY
            }
        })
    );
    assert_eq!(response.stderr, "");
    let events = fixture.lifecycle();
    assert_eq!(events.len(), 1);
    assert!(matches!(&events[0], LifecycleTransition::Start(_)));
    Ok(())
}

#[test]
fn hook_runner_refuses_unknown_child_instead_of_using_parent() -> Result<(), Error> {
    // Arrange
    let fixture = Fixture::new()?;
    let binding = fixture.binding()?;
    let start = r#"{"hook_event_name":"SessionStart","session_id":"root","is_subagent":true}"#;

    // Act
    let response = fixture.run_start(start, binding);

    // Assert
    assert_eq!(response.exit_code, 0);
    assert_eq!(response.stdout, "");
    assert_eq!(
        response.stderr,
        "skill-issue: hook session binding unavailable or conflicting\n"
    );
    assert!(fixture.lifecycle().is_empty());
    Ok(())
}
