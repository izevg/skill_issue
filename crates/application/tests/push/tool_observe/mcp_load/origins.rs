use super::*;

macro_rules! wrong_receipt {
    ($test:ident, $edit:expr) => {
        #[test]
        fn $test() -> Result<(), String> {
            // Arrange
            let observation = obs("sql-opt", false, true, Some(unbound_payload()));
            let spec = unbound_spec(stringify!($test), "load", Some("file-sql-opt"), true);

            // Act
            let (outcome, _, store) = run_with_origin(spec, observation, 2_000, $edit)?;

            // Assert
            assert_eq!(outcome, ToolObserveOutcome::NoOp);
            assert_eq!(store.stage_calls.borrow().len(), 0);
            assert_eq!(store.terminal_calls.borrow().len(), 0);
            Ok(())
        }
    };
}

wrong_receipt!(ignores_receipt_from_previous_generation, |origin, _| {
    origin.session.generation += 1
});
wrong_receipt!(ignores_receipt_from_another_tool_call, |origin, _| origin
    .tool_id =
    "other".into());
wrong_receipt!(
    ignores_receipt_for_bound_invocation_in_unbound_call,
    |origin, _| origin.bound_id = Some(5)
);
wrong_receipt!(ignores_receipt_from_different_channel, |origin, _| origin
    .channel =
    DeliveryChannel::Cli);
wrong_receipt!(ignores_receipt_for_different_version, |origin, _| origin
    .key
    .version_hash =
    "older".into());
wrong_receipt!(ignores_receipt_for_earlier_event, |origin, _| origin
    .event_ts_ms =
    1_999);
wrong_receipt!(ignores_receipt_from_future, |_, visibility| visibility
    .time_ms =
    2_001);
wrong_receipt!(
    ignores_receipt_with_different_byte_count,
    |_, visibility| visibility.body = "short"
);
wrong_receipt!(ignores_receipt_with_different_digest, |_, visibility| {
    visibility.digest = "different"
});

#[test]
fn event_in_the_future_does_not_stage_a_load() -> Result<(), String> {
    // Arrange
    let observation = obs("sql-opt", false, true, Some(unbound_payload()));
    let spec = unbound_spec("future-event", "load", Some("file-sql-opt"), false);

    // Act
    let (outcome, _, store) = run_with_origin(spec, observation, 2_001, |_, _| {})?;

    // Assert
    assert_eq!(outcome, ToolObserveOutcome::NoOp);
    assert_eq!(store.stage_calls.borrow().len(), 0);
    Ok(())
}

#[test]
fn bound_error_without_receipt_preserves_pending_load() -> Result<(), String> {
    // Arrange
    let observation = obs("sql-opt", true, true, Some(bound_payload(1, 41)));
    let spec = CaseSpec {
        visibility: None,
        ..bound_spec(
            "bound-without-receipt",
            "load",
            LoadStageOutcome::PendingConflict,
        )
    };

    // Act
    let (outcome, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(outcome, ToolObserveOutcome::NoOp);
    assert_eq!(store.terminal_calls.borrow().len(), 0);
    Ok(())
}

macro_rules! wrong_payload {
    ($test:ident, $payload:expr) => {
        #[test]
        fn $test() -> Result<(), String> {
            // Arrange
            let observation = obs("sql-opt", false, true, Some($payload));
            let spec = unbound_spec(stringify!($test), "load", Some("file-sql-opt"), true);

            // Act
            let (outcome, _, store) = run_mcp_case(spec, observation)?;

            // Assert
            assert_eq!(outcome, ToolObserveOutcome::NoOp);
            assert_eq!(store.stage_calls.borrow().len(), 0);
            Ok(())
        }
    };
}

wrong_payload!(
    different_schema,
    McpLoadPayload {
        schema_version: "2".into(),
        ..unbound_payload()
    }
);
wrong_payload!(
    different_skill,
    McpLoadPayload {
        skill_id: "other".into(),
        ..unbound_payload()
    }
);
wrong_payload!(
    different_root,
    McpLoadPayload {
        scope_root_id: "extra".into(),
        ..unbound_payload()
    }
);
wrong_payload!(
    different_version,
    McpLoadPayload {
        content_fingerprint: "old".into(),
        ..unbound_payload()
    }
);

#[test]
fn present_undecodable_response_does_not_stage_load() -> Result<(), String> {
    // Arrange
    let observation = obs("sql-opt", false, true, None);
    let spec = unbound_spec("invalid-response", "load", None, false);

    // Act
    let (outcome, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(outcome, ToolObserveOutcome::NoOp);
    assert_eq!(store.stage_calls.borrow().len(), 0);
    Ok(())
}

#[test]
fn mismatched_live_artifact_byte_count_blocks_promotion() -> Result<(), String> {
    // Arrange
    let observation = obs("sql-opt", false, true, Some(unbound_payload()));
    let spec = CaseSpec {
        live_bytes: 65,
        ..unbound_spec(
            "mismatched-live-artifact",
            "load",
            Some("file-sql-opt"),
            true,
        )
    };

    // Act
    let (outcome, _, store) = run_mcp_case(spec, observation)?;

    // Assert
    assert_eq!(outcome, ToolObserveOutcome::NoOp);
    assert_eq!(store.stage_calls.borrow().len(), 0);
    assert_eq!(store.terminal_calls.borrow().len(), 0);
    Ok(())
}

#[test]
fn payload_truncation_prevents_full_success_even_without_outer_flag() -> Result<(), String> {
    // Arrange
    let payload = McpLoadPayload {
        truncated: true,
        ..unbound_payload()
    };
    let observation = obs("sql-opt", false, true, Some(payload));
    let spec = unbound_spec("truncated-payload", "load", Some("file-sql-opt"), true);

    // Act
    let (outcome, _, store) = run_mcp_case(spec, observation)?;
    let terminal = only_terminal(&store);

    // Assert
    assert_eq!(outcome, ToolObserveOutcome::LoadUnknown);
    assert_eq!(
        terminal,
        Some(TerminalPayload::Partial {
            reason: "mcp_load_partial_or_unverified".into()
        })
    );
    Ok(())
}
