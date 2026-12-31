use std::{
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::{
    ClockPort, DebitSessionFence, FenceResult, PermitAdmission, ScorerWireOutcome, StateStorePort,
    TransportDenial,
};
use skill_issue_application::scoring::{BatchRunError, pipeline::EndpointGate};
use skill_issue_domain::{
    breaker::{BreakerMode, BreakerParams, BreakerState, CompletionOutcome, TripOrigin},
    governor::{CommittedPermit, OperationScope, PostLimit, SkipReason},
};

use super::{
    ENDPOINT, TestResult, completion, database, permit_request, session, spent, start, unbound,
};

fn trip_before_probe(store: &SqliteStore, cause: CompletionOutcome) -> TestResult<BreakerParams> {
    let request = permit_request(unbound("trip"), DebitSessionFence::Unbound, 10_000);
    let permit = spent(store.admit_and_consume_post_permit(&request)?)?;
    let mut trip = completion(permit, cause);
    trip.params = BreakerParams::new(1, 1_000, 1)?;
    store.finalize_breaker_outcome(&trip)?;
    Ok(trip.params)
}

fn online_post(
    store: &SqliteStore,
    clock: &dyn ClockPort,
    params: BreakerParams,
    reply: ScorerWireOutcome,
) -> Result<ScorerWireOutcome, BatchRunError> {
    let gate = EndpointGate {
        store,
        clock,
        endpoint_key: ENDPOINT,
        params,
    };
    let scope = OperationScope::OnlineEval {
        run_id: "run".into(),
        case_id: "turn".into(),
    };
    let grant = permit_request(scope, DebitSessionFence::Unbound, clock.now_ms()).grant;
    gate.send(grant.scope, &grant.config, 1_000, |_, _, _| reply)
}

// Each trusted store sample advances beyond the one-millisecond probe lease.
struct ProbeClock(AtomicU64);

impl ClockPort for ProbeClock {
    fn now_ms(&self) -> u64 {
        self.0.fetch_add(2, Ordering::Relaxed)
    }
}

#[test]
fn half_open_probe_expiry_preserves_the_auth_origin_admission_error() -> TestResult {
    // Arrange
    let (_dir, store, _) = database()?;
    let params = trip_before_probe(&store, CompletionOutcome::Auth)?;
    let clock = Arc::new(ProbeClock(AtomicU64::new(11_000)));
    let store = SqliteStore::open_with_clock(store.path(), clock.clone())?;
    let denial = BatchRunError::AuthFailed("auth-origin breaker denial".into());

    // Act
    let result = online_post(&store, clock.as_ref(), params, ScorerWireOutcome::Timeout);
    let state = store.load_breaker(ENDPOINT)?;

    // Assert
    assert_eq!(result, Err(denial));
    assert_eq!(state.trip_origin, Some(TripOrigin::Auth));
    assert_eq!(state.epoch, 2);
    assert!(matches!(state.mode, BreakerMode::HalfOpen(_)));
    Ok(())
}

#[test]
fn half_open_probe_budget_denial_releases_ownership_and_refreshes_cooldown() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let params = trip_before_probe(&store, CompletionOutcome::Timeout)?;
    clock.set(11_000);

    // Act
    let result = online_post(&store, clock.as_ref(), params, ScorerWireOutcome::Timeout);
    let state = store.load_breaker(ENDPOINT)?;

    // Assert
    assert_eq!(result, Err(BatchRunError::Skipped(SkipReason::Budget)));
    assert_eq!(state.mode, BreakerMode::Open);
    assert_eq!(state.trip_origin, Some(TripOrigin::Transport));
    assert_eq!(state.epoch, 3);
    assert_eq!(state.open_until_ms, 12_000);
    Ok(())
}

#[test]
fn online_redirect_completes_one_durable_debit_with_the_received_http_class() -> TestResult {
    // Arrange
    let (_directory, store, clock) = database()?;
    let db = rusqlite::Connection::open(store.path())?;
    let redirect = ScorerWireOutcome::TransportPolicyDenied(TransportDenial::Redirect(302));

    // Act
    let reply = online_post(&store, clock.as_ref(), Default::default(), redirect.clone());
    let observed: (i64, i64, i64, String, String) = db.query_row(
        "SELECT count(*), sum(d.completed), u.posts_sent, b.state, b.last_error_kind
         FROM endpoint_debits d JOIN operation_usage u USING (operation_id, endpoint_key)
         JOIN circuit_breaker b USING (endpoint_key)
         WHERE d.endpoint_key = ?1 AND u.operation_kind = 'online_eval'
         GROUP BY u.aggregate_id, u.posts_sent, b.state, b.last_error_kind",
        [ENDPOINT],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        },
    )?;

    // Assert
    assert_eq!(reply, Ok(redirect));
    assert_eq!(observed, (1, 1, 1, "closed".into(), "http_3xx".into()));
    Ok(())
}

#[test]
fn doctor_probe_caps_each_independent_operation_at_one_post() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    clock.set(10_000);
    let mut request = doctor_request("first", ENDPOINT);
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

fn doctor_request(
    operation: &str,
    endpoint: &str,
) -> skill_issue_application::ports::PostDebitRequest {
    let mut req = permit_request(
        OperationScope::DoctorProbe {
            operation_id: operation.into(),
        },
        DebitSessionFence::Unbound,
        10_000,
    );
    req.endpoint_key = endpoint.into();
    req
}

#[test]
fn in_progress_search_charges_the_shared_doctor_minute_before_completion() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    clock.set(10_000);
    let search = permit_request(unbound("search"), DebitSessionFence::Unbound, 10_000);
    let doctor = doctor_request("doctor", ENDPOINT);
    // Act
    let admitted = store.admit_and_consume_post_permit(&search)?;
    let refused = store.admit_and_consume_post_permit(&doctor)?;
    let pending: (u64, u64) = rusqlite::Connection::open(store.path())?.query_row(
        "SELECT count(*),sum(completed) FROM endpoint_debits",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // Assert
    assert!(matches!(
        admitted,
        PermitAdmission::Admitted(CommittedPermit {
            id: 1,
            consumed: true,
            ..
        })
    ));
    assert_eq!(refused, PermitAdmission::Denied(SkipReason::Budget));
    assert_eq!(pending, (1, 0));
    Ok(())
}

#[test]
fn doctor_endpoint_switch_has_independent_minute_room_but_cannot_rebill_an_operation() -> TestResult
{
    // Arrange
    let (_dir, store, clock) = database()?;
    clock.set(10_000);
    let first = doctor_request("original", ENDPOINT);
    let repeated = doctor_request("original", "second");
    let fresh = doctor_request("fresh", "second");
    // Act
    let a = spent(store.admit_and_consume_post_permit(&first)?)?;
    let replay = store.admit_and_consume_post_permit(&repeated)?;
    let b = spent(store.admit_and_consume_post_permit(&fresh)?)?;
    let db = rusqlite::Connection::open(store.path())?;
    let ledger = db
        .prepare("SELECT endpoint_key,permit_id,ordinal FROM endpoint_debits ORDER BY permit_id")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u64>(1)?,
                r.get::<_, u64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    // Assert
    assert_eq!(a.scope, first.grant.scope);
    assert_eq!(replay, PermitAdmission::Denied(SkipReason::Budget));
    assert_eq!(b.scope, fresh.grant.scope);
    assert_eq!(ledger, [(ENDPOINT.into(), 1, 0), ("second".into(), 2, 0)]);
    Ok(())
}

#[test]
fn session_capacity_is_shared_across_endpoints() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    clock.set(10_000);
    let target = session()?;
    start(&store, &target)?;
    let request = |op: &str, endpoint: &str| {
        let mut req = permit_request(
            OperationScope::BoundSearch {
                session_id: target.key.canonical_session_id(),
                operation_id: op.into(),
                turn_seq: None,
            },
            DebitSessionFence::BoundSearch {
                session: target.clone(),
                turn_seq: None,
            },
            10_000,
        );
        req.grant.config.max_posts_per_session = PostLimit::AtMost(NonZeroU32::MIN);
        req.endpoint_key = endpoint.into();
        req
    };
    // Act
    let first = store.admit_and_consume_post_permit(&request("a", "one"))?;
    let next = store.admit_and_consume_post_permit(&request("b", "two"))?;
    // Assert
    assert!(matches!(
        first,
        PermitAdmission::Admitted(CommittedPermit {
            id: 1,
            consumed: true,
            ..
        })
    ));
    assert_eq!(next, PermitAdmission::Denied(SkipReason::Budget));
    Ok(())
}

#[test]
fn phase_admission_requires_capacity_for_every_remaining_group() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    clock.set(10_000);
    let mut req = permit_request(unbound("phase"), DebitSessionFence::Unbound, 10_000);
    req.grant.config.max_posts_per_turn = PostLimit::AtMost(NonZeroU32::new(2).ok_or("Zero cap")?);
    req.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    // Act
    let initial = store.admit_and_consume_post_permit(&req)?;
    req.required_posts = 3;
    let phase = store.admit_and_consume_post_permit(&req)?;
    let debits: u64 = rusqlite::Connection::open(store.path())?.query_row(
        "SELECT count(*) FROM endpoint_debits",
        [],
        |r| r.get(0),
    )?;
    // Assert
    assert!(matches!(
        initial,
        PermitAdmission::Admitted(CommittedPermit {
            id: 1,
            consumed: true,
            ..
        })
    ));
    assert_eq!(phase, PermitAdmission::Denied(SkipReason::Budget));
    assert_eq!(debits, 1);
    Ok(())
}
