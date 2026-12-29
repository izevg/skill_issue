use std::num::NonZeroU32;

use skill_issue_application::ports::{
    DebitSessionFence, FenceResult, PermitAdmission, StateStorePort,
};
use skill_issue_domain::{
    breaker::{BreakerState, CompletionOutcome},
    governor::{CommittedPermit, OperationScope, PostLimit, SkipReason},
};

use super::{
    ENDPOINT, TestResult, completion, database, permit_request, session, spent, start, unbound,
};

#[test]
fn doctor_probe_caps_each_independent_operation_at_one_post() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    clock.set(10_000);
    let mut request = permit_request(
        OperationScope::DoctorProbe {
            operation_id: "first".into(),
        },
        DebitSessionFence::Unbound,
        10_000,
    );
    request.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    // Act
    let first = store.admit_and_consume_post_permit(&request)?;
    let repeated = store.admit_and_consume_post_permit(&request)?;
    request.grant.scope = OperationScope::DoctorProbe {
        operation_id: "second".into(),
    };
    let separate = store.admit_and_consume_post_permit(&request)?;
    // Assert
    assert!(matches!(first, PermitAdmission::Admitted(_)));
    assert_eq!(repeated, PermitAdmission::Denied(SkipReason::Budget));
    assert!(matches!(separate, PermitAdmission::Admitted(_)));
    Ok(())
}

#[test]
fn per_endpoint_clock_floor_isolates_independent_endpoints_on_clock_regression() -> TestResult {
    // Arrange
    let (_directory, store, clock) = database()?;
    let endpoint_a = "https://scorer-a.example/v1/systemone";
    let endpoint_b = "https://scorer-b.example/v1/systemone";
    clock.set(10_000);
    let mut req_a = permit_request(unbound("op-a1"), DebitSessionFence::Unbound, 10_000);
    req_a.endpoint_key = endpoint_a.into();
    req_a.grant.deadline_ms = 15_000;
    let first_a = store.admit_and_consume_post_permit(&req_a)?;
    clock.set(5_000);
    let mut req_b = permit_request(unbound("op-b1"), DebitSessionFence::Unbound, 5_000);
    req_b.endpoint_key = endpoint_b.into();
    req_b.grant.deadline_ms = 6_000;
    let mut req_a_stale = permit_request(unbound("op-a2"), DebitSessionFence::Unbound, 5_000);
    req_a_stale.endpoint_key = endpoint_a.into();
    req_a_stale.grant.deadline_ms = 6_000;
    // Act
    let b_admitted = store.admit_and_consume_post_permit(&req_b)?;
    let a_clamped_denied = store.admit_and_consume_post_permit(&req_a_stale)?;
    // Assert
    assert!(matches!(first_a, PermitAdmission::Admitted(ref p) if p.charged_ms == 10_000));
    assert!(matches!(b_admitted, PermitAdmission::Admitted(ref p) if p.charged_ms == 5_000));
    assert_eq!(
        a_clamped_denied,
        PermitAdmission::Denied(SkipReason::DeadlineExpired)
    );
    Ok(())
}

#[test]
fn a_durable_operation_cannot_switch_endpoint_midflight() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    clock.set(10_000);
    let mut req = permit_request(unbound("one-operation"), DebitSessionFence::Unbound, 10_000);
    req.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    spent(store.admit_and_consume_post_permit(&req)?)?;
    req.endpoint_key = "other-endpoint".into();
    // Act
    let result = store.admit_and_consume_post_permit(&req)?;
    // Assert
    assert_eq!(result, PermitAdmission::Denied(SkipReason::Budget));
    Ok(())
}

#[test]
fn breaker_timestamps_do_not_regress_between_concurrent_completions() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    clock.set(10_000);
    let mut req = permit_request(unbound("parallel"), DebitSessionFence::Unbound, 10_000);
    req.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    let first = spent(store.admit_and_consume_post_permit(&req)?)?;
    let second = spent(store.admit_and_consume_post_permit(&req)?)?;
    clock.set(11_000);
    let mut parse = completion(first, CompletionOutcome::Parse);
    parse.now_ms = 11_000;
    store.finalize_breaker_outcome(&parse)?;
    clock.set(9_999);
    let mut success = completion(second, CompletionOutcome::Success);
    success.now_ms = 9_999;
    let db = rusqlite::Connection::open(store.path())?;
    let last_error: String = db.query_row(
        "SELECT last_error_kind FROM circuit_breaker WHERE endpoint_key = ?1",
        [ENDPOINT],
        |row| row.get(0),
    )?;
    // Act
    let applied = store.finalize_breaker_outcome(&success)?;
    let stamps: (i64, Option<String>, i64, i64) = db.query_row(
        "SELECT updated_at_ms, last_error_kind, last_error_at_ms, last_success_at_ms FROM circuit_breaker WHERE endpoint_key = ?1",
        [ENDPOINT], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
    // Assert
    assert_eq!(last_error, "parse");
    assert_eq!(applied, FenceResult::Accepted(BreakerState::closed()));
    assert_eq!(stamps, (11_000, None, 11_000, 11_000));
    Ok(())
}

#[test]
fn rolling_debit_expires_at_exactly_sixty_seconds() -> TestResult {
    // Arrange
    let (_directory, store, clock) = database()?;
    clock.set(1_000);
    spent(store.admit_and_consume_post_permit(&permit_request(
        unbound("first"),
        DebitSessionFence::Unbound,
        1_000,
    ))?)?;
    // Act
    clock.set(60_999);
    let prior = store.admit_and_consume_post_permit(&permit_request(
        unbound("boundary"),
        DebitSessionFence::Unbound,
        60_999,
    ))?;
    clock.set(61_000);
    let expired = store.admit_and_consume_post_permit(&permit_request(
        unbound("boundary"),
        DebitSessionFence::Unbound,
        61_000,
    ))?;
    // Assert
    assert_eq!(prior, PermitAdmission::Denied(SkipReason::Budget));
    assert!(matches!(
        expired,
        PermitAdmission::Admitted(CommittedPermit {
            charged_ms: 61_000,
            consumed: true,
            ..
        })
    ));
    Ok(())
}

#[test]
fn lifetime_session_debit_survives_a_new_turn_and_minute() -> TestResult {
    // Arrange
    let (_directory, store, clock) = database()?;
    clock.set(2_000);
    let session = session()?;
    start(&store, &session)?;
    let session_id = session.key.canonical_session_id();
    let request_for = |operation_id: &str, now| {
        let mut request = permit_request(
            OperationScope::BoundSearch {
                session_id: session_id.clone(),
                operation_id: operation_id.into(),
                turn_seq: None,
            },
            DebitSessionFence::BoundSearch {
                session: session.clone(),
                turn_seq: None,
            },
            now,
        );
        request.grant.config.max_posts_per_session = PostLimit::AtMost(NonZeroU32::MIN);
        request
    };
    spent(store.admit_and_consume_post_permit(&request_for("before", 2_000))?)?;
    // Act
    clock.set(72_000);
    let after = store.admit_and_consume_post_permit(&request_for("after", 72_000))?;
    // Assert
    assert_eq!(after, PermitAdmission::Denied(SkipReason::Budget));
    Ok(())
}
