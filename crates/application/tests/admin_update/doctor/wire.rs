use super::*;
use skill_issue_domain::breaker::CompletionOutcome;

macro_rules! degraded_probe {
    ($name:ident, $wire:expr, $completion:expr, $diagnostic:literal) => {
        #[test]
        fn $name() -> Result<(), String> {
            // Arrange
            let h = DoctorHarness::new(ProbeMode::Noul, $wire)?;
            h.store.permit(FIRST, doctor("wire"), 1, 1, 1_000);

            // Act
            let result = h
                .run("wire", false, None)
                .map_err(|error| error.to_string())?;

            // Assert
            assert!(matches!(
                result.probe_status,
                ProbeStatus::Degraded {
                    reason: $diagnostic,
                    ..
                }
            ));
            assert_eq!(result.posts_sent, 1);
            let finalized = h.store.finalized.borrow();
            assert_eq!(finalized.len(), 1);
            assert_eq!(finalized[0].outcome, $completion);
            Ok(())
        }
    };
}

degraded_probe!(
    timeout_settles_as_timeout,
    ScorerWireOutcome::Timeout,
    CompletionOutcome::Timeout,
    "transport"
);
degraded_probe!(
    server_error_settles_as_http_5xx,
    ScorerWireOutcome::Http5xx {
        status: 503,
        detail: "Service unavailable".into()
    },
    CompletionOutcome::Http5xx,
    "transport"
);
degraded_probe!(
    transport_failure_settles_as_transport,
    ScorerWireOutcome::Transport("Connection reset".into()),
    CompletionOutcome::Transport,
    "transport"
);

#[test]
fn malformed_response_retains_the_parse_diagnostic() -> Result<(), String> {
    // Arrange
    let detail = "Missing expected scores";
    let h = DoctorHarness::new(
        ProbeMode::Noul,
        ScorerWireOutcome::ParseError(detail.into()),
    )?;
    h.store.permit(FIRST, doctor("wire"), 1, 1, 1_000);

    // Act
    let result = h
        .run("wire", false, None)
        .map_err(|error| error.to_string())?;

    // Assert
    assert_eq!(
        result.probe_status,
        ProbeStatus::Degraded {
            reason: "bad_response",
            detail: detail.into()
        }
    );
    assert_eq!(result.posts_sent, 1);
    let finalized = h.store.finalized.borrow();
    assert_eq!(finalized.len(), 1);
    assert_eq!(finalized[0].outcome, CompletionOutcome::Parse);
    Ok(())
}
