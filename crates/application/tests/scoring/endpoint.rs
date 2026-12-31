use skill_issue_application::ports::{ClaimedProbe, FenceResult, ScorerWireOutcome};
use skill_issue_application::scoring::{
    BatchRunError, pipeline::EndpointGate, run_live_scored_batch, run_scored_batch,
};
use skill_issue_domain::breaker::{BreakerMode, BreakerState, ProbeLease, TripOrigin};
use skill_issue_domain::governor::SkipReason;

use super::*;

macro_rules! retry_boundary {
    ($test:ident, $retry_until:literal, $expected:expr) => {
        #[test]
        fn $test() -> Result<(), String> {
            // Arrange
            let fixture = BatchFixture::new()?;
            fixture.store.breakers.set(
                FIRST.into(),
                BreakerState {
                    retry_until_ms: $retry_until,
                    ..BreakerState::closed()
                },
            );

            // Act
            let outcome =
                run_scored_batch(&fixture.deps(), &fixture.request()).map(|run| run.posts_sent);

            // Assert
            assert_eq!(outcome, $expected);
            Ok(())
        }
    };
}

retry_boundary!(
    retry_after_blocks_until_deadline,
    2_001,
    Err(BatchRunError::Skipped(SkipReason::RetryAfter))
);
retry_boundary!(retry_after_releases_at_deadline, 2_000, Ok(1));
retry_boundary!(expired_retry_after_allows_dispatch, 1_999, Ok(1));

#[test]
fn serial_endpoint_gate_declines_zero_remaining_budget() -> Result<(), String> {
    // Arrange
    let fixture = BatchFixture::new()?;
    let gate = EndpointGate {
        store: &fixture.store,
        clock: &fixture.clock,
        endpoint_key: FIRST,
        params: fixture.config.global.breaker,
    };

    // Act
    let outcome = gate.send(
        bound(&fixture.session, "scoring"),
        &fixture.config.global.invocation,
        0,
        |_, _, _| ScorerWireOutcome::Timeout,
    );

    // Assert
    assert_eq!(
        outcome,
        Err(BatchRunError::Skipped(SkipReason::DeadlineExpired))
    );
    assert_eq!(fixture.store.admit_calls.borrow().len(), 0);
    Ok(())
}

fn configure_half_open(fixture: &BatchFixture, live: ProbeLease) -> BreakerState {
    let open = BreakerState {
        mode: BreakerMode::Open,
        epoch: 1,
        consecutive_failures: 1,
        opened_at_ms: Some(1_000),
        open_until_ms: 2_000,
        retry_until_ms: 0,
        trip_origin: Some(TripOrigin::Auth),
    };
    let lease = ProbeLease {
        owner: "mine".into(),
        epoch: 2,
        lease_until_ms: 2_500,
    };
    fixture.store.breakers.set(
        FIRST.into(),
        BreakerState {
            mode: BreakerMode::HalfOpen(live),
            epoch: 2,
            ..open.clone()
        },
    );
    fixture.store.probe_replies.set(
        (FIRST.into(), 2_000),
        Some(ClaimedProbe {
            owner: lease.owner.clone(),
            epoch: 2,
            breaker: BreakerState {
                mode: BreakerMode::HalfOpen(lease),
                epoch: 2,
                ..open.clone()
            },
        }),
    );
    fixture.store.completions.set(
        (FIRST.into(), 2),
        FenceResult::Accepted(BreakerState::closed()),
    );
    open
}

#[test]
fn matching_owner_may_send_a_probe_after_auth_cooldown() -> Result<(), String> {
    // Arrange
    let fixture = BatchFixture::new()?;
    let prior = configure_half_open(
        &fixture,
        ProbeLease {
            owner: "mine".into(),
            epoch: 2,
            lease_until_ms: 2_500,
        },
    );
    let key = cache::key(&fixture);

    // Act
    let result = run_live_scored_batch(&fixture.deps(), &fixture.request(), &prior, &key)
        .map(|run| run.posts_sent);

    // Assert
    assert_eq!(result, Ok(1));
    assert_eq!(fixture.scorer.noul_calls.borrow()[0].deadline_ms, 2_500);
    Ok(())
}

#[test]
fn displaced_auth_probe_owner_cannot_dispatch() -> Result<(), String> {
    // Arrange
    let fixture = BatchFixture::new()?;
    let prior = configure_half_open(
        &fixture,
        ProbeLease {
            owner: "new-owner".into(),
            epoch: 2,
            lease_until_ms: 2_500,
        },
    );
    let key = cache::key(&fixture);

    // Act
    let result = run_live_scored_batch(&fixture.deps(), &fixture.request(), &prior, &key);

    // Assert
    assert_eq!(
        result,
        Err(BatchRunError::AuthFailed(
            "auth-origin breaker denial".into()
        ))
    );
    assert_eq!(fixture.scorer.total_posts(), 0);
    Ok(())
}
