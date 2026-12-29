use skill_issue_application::ports::{FenceResult, PermitAdmission, StateStorePort};
use skill_issue_domain::{
    breaker::{BreakerState, CompletionOutcome},
    governor::{OperationScope, PostLimit, SkipReason},
};

use super::{ENDPOINT, TestResult, completion, database, permit_request, spent, unbound};

#[test]
fn doctor_probe_caps_each_independent_operation_at_one_post() -> TestResult {
    // Arrange
    let (_dir, store) = database()?;
    let mut request = permit_request(
        OperationScope::DoctorProbe {
            operation_id: "first".into(),
        },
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
fn a_durable_operation_cannot_switch_endpoint_midflight() -> TestResult {
    // Arrange
    let (_dir, store) = database()?;
    let mut req = permit_request(unbound("one-operation"), 10_000);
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
    let (_dir, store) = database()?;
    let mut req = permit_request(unbound("parallel"), 10_000);
    req.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    let first = spent(store.admit_and_consume_post_permit(&req)?)?;
    let second = spent(store.admit_and_consume_post_permit(&req)?)?;
    let mut parse = completion(first, CompletionOutcome::Parse);
    parse.now_ms = 11_000;
    store.finalize_breaker_outcome(&parse)?;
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
