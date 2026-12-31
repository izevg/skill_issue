use skill_issue_domain::DomainError;
use skill_issue_domain::breaker::{
    BatchChunkOutcome, BatchReduction, BreakerMode, BreakerParams, BreakerState, CompletionOutcome,
    FailureClass, ProbeLease, TripOrigin, allow_request, claim_probe, complete_fenced,
    record_failure, record_http_429, record_success, reduce_batch_outcomes,
};

fn probe_state() -> BreakerState {
    BreakerState {
        mode: BreakerMode::HalfOpen(ProbeLease {
            owner: "probe-a".into(),
            epoch: 2,
            lease_until_ms: 5_000,
        }),
        epoch: 2,
        ..BreakerState::closed()
    }
}

macro_rules! admission_at {
    ($name:ident, $now:literal, $expected:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let state = probe_state();

            // Act
            let allowed = allow_request(&state, $now);

            // Assert
            assert_eq!(allowed, $expected);
        }
    };
}

admission_at!(half_open_admits_requests_after_lease_expiry, 5_001, true);
admission_at!(half_open_denies_requests_at_lease_expiry, 5_000, false);

#[test]
fn half_open_assigns_the_next_epoch_after_lease_expiry() {
    // Arrange
    let state = probe_state();
    let params = BreakerParams::default();

    // Act
    let actual = claim_probe(&state, params, "probe-b", 5_001).map(|next| next.mode);

    // Assert
    assert_eq!(
        actual,
        Some(BreakerMode::HalfOpen(ProbeLease {
            owner: "probe-b".into(),
            epoch: 3,
            lease_until_ms: 15_001,
        }))
    );
}

macro_rules! stale_completion {
    ($name:ident, $owner:literal, $epoch:literal, $now:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let state = probe_state();

            // Act
            let actual = record_success(&state, Some($owner), $epoch, $now);

            // Assert
            assert_eq!(actual, None);
        }
    };
}

stale_completion!(completion_requires_the_lease_owner, "probe-b", 2, 5_000);
stale_completion!(completion_requires_the_lease_epoch, "probe-a", 1, 5_000);
stale_completion!(completion_requires_an_unexpired_lease, "probe-a", 2, 5_001);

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
