use skill_issue_domain::DomainError;
use skill_issue_domain::breaker::{
    BatchChunkOutcome, BatchReduction, BreakerMode, BreakerParams, BreakerState, CompletionOutcome,
    FailureClass, TripOrigin, allow_request, claim_probe, complete_fenced, record_failure,
    record_http_429, record_success, reduce_batch_outcomes,
};

fn open_with(
    params: BreakerParams,
    class: FailureClass,
    at_ms: i64,
) -> Result<BreakerState, DomainError> {
    record_failure(&BreakerState::closed(), params, class, None, 0, at_ms)
        .ok_or(DomainError::EmptyField("recorded breaker failure"))
}

#[test]
fn threshold_two_stays_closed_after_first_failure() -> Result<(), DomainError> {
    // Arrange
    let params = BreakerParams::new(2, 60_000, 10_000)?;
    let closed = BreakerState::closed();

    // Act
    let next = record_failure(&closed, params, FailureClass::Transport, None, 0, 1_000);

    // Assert
    assert_eq!(
        next.as_ref().map(|s| (&s.mode, s.consecutive_failures)),
        Some((&BreakerMode::Closed, 1))
    );
    Ok(())
}

#[test]
fn auth_failure_opens_immediately_with_auth_origin() -> Result<(), DomainError> {
    // Arrange
    let params = BreakerParams::new(5, 60_000, 10_000)?;

    // Act
    let next = open_with(params, FailureClass::Auth, 1_000)?;

    // Assert
    assert_eq!(next.mode, BreakerMode::Open);
    assert_eq!(next.trip_origin, Some(TripOrigin::Auth));
    Ok(())
}

#[test]
fn open_breaker_denies_before_cooldown_expiry() -> Result<(), DomainError> {
    // Arrange
    let params = BreakerParams::new(1, 5_000, 2_000)?;
    let open = open_with(params, FailureClass::Http5xx, 1_000)?;

    // Act
    let allowed = allow_request(&open, 5_999);

    // Assert
    assert!(!allowed);
    Ok(())
}

#[test]
fn half_open_lease_rejects_takeover_at_inclusive_boundary() -> Result<(), DomainError> {
    // Arrange
    let params = BreakerParams::new(1, 5_000, 2_000)?;
    let open = open_with(params, FailureClass::Http5xx, 1_000)?;
    let claimed = claim_probe(&open, params, "p1", 6_000)
        .ok_or(DomainError::EmptyField("claimed probe lease"))?;

    // Act
    let takeover = claim_probe(&claimed, params, "p2", 8_000);

    // Assert
    assert_eq!(takeover, None);
    Ok(())
}

#[test]
fn half_open_local_policy_denial_reopens_preserving_origin_and_count() -> Result<(), DomainError> {
    // Arrange
    let params = BreakerParams::new(1, 5_000, 2_000)?;
    let open = open_with(params, FailureClass::Auth, 1_000)?;
    let claimed = claim_probe(&open, params, "p1", 6_000)
        .ok_or(DomainError::EmptyField("claimed probe lease"))?;

    // Act
    let reopened = complete_fenced(
        &claimed,
        params,
        Some("p1"),
        claimed.epoch,
        CompletionOutcome::LocalPolicyDenied,
        6_500,
    );

    // Assert
    assert_eq!(
        reopened
            .as_ref()
            .map(|s| (&s.mode, s.trip_origin, s.consecutive_failures)),
        Some((&BreakerMode::Open, Some(TripOrigin::Auth), 1))
    );
    Ok(())
}

#[test]
fn http_429_embargo_remains_monotone_after_success() -> Result<(), DomainError> {
    // Arrange
    let params = BreakerParams::new(1, 60_000, 10_000)?;
    let after_429 = record_http_429(
        &BreakerState::closed(),
        params,
        None,
        0,
        Some(120_000),
        1_000,
    )
    .ok_or(DomainError::EmptyField("recorded HTTP 429"))?;
    let probed = claim_probe(&after_429, params, "p1", 100_000)
        .ok_or(DomainError::EmptyField("claimed probe lease"))?;

    // Act
    let closed = record_success(&probed, Some("p1"), probed.epoch, 100_000);

    // Assert
    assert_eq!(closed.as_ref().map(|s| s.retry_until_ms), Some(121_000));
    Ok(())
}

#[test]
fn batch_reducer_prefers_auth_over_transport_and_bad_chunks() {
    // Arrange
    let outcomes = [
        BatchChunkOutcome::BadChunk,
        BatchChunkOutcome::TransportOrTransient,
        BatchChunkOutcome::Auth,
        BatchChunkOutcome::Valid,
    ];

    // Act
    let reduction = reduce_batch_outcomes(&outcomes);

    // Assert
    assert_eq!(reduction, BatchReduction::Auth);
}
