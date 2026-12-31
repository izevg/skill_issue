use super::*;
use rusqlite::Connection;
use skill_issue_application::ports::ClockPort;

#[test]
fn stale_breaker_fence_cannot_charge_a_closed_breaker() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let mut request = permit_request(unbound("stale"), DebitSessionFence::Unbound, 10_000);
    request.fence.epoch += 1;

    // Act
    let denied = store.admit_and_consume_post_permit(&request)?;

    // Assert
    assert_eq!(denied, PermitAdmission::Denied(SkipReason::BreakerDenied));
    Ok(())
}

#[test]
fn persisted_debit_requires_the_exact_permit_and_fence() -> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let request = permit_request(unbound("exact"), DebitSessionFence::Unbound, 10_000);
    let permit = spent(store.admit_and_consume_post_permit(&request)?)?;
    let db = Connection::open(store.path())?;
    let correct = completion(permit.clone(), CompletionOutcome::Success);
    let wrong_charge = completion(
        CommittedPermit {
            charged_ms: 9_999,
            ..permit.clone()
        },
        CompletionOutcome::Success,
    );
    let wrong_scope = completion(
        CommittedPermit {
            scope: unbound("wrong"),
            ..permit
        },
        CompletionOutcome::Success,
    );

    // Act
    let wire: String = db.query_row("SELECT fence_json FROM endpoint_debits", [], |r| r.get(0))?;
    db.execute(
        "UPDATE endpoint_debits SET fence_json = '[null,1,null]'",
        [],
    )?;
    let wrong_fence = store.finalize_breaker_outcome(&correct)?;
    db.execute("UPDATE endpoint_debits SET fence_json = ?1", [&wire])?;
    let charge = store.finalize_breaker_outcome(&wrong_charge)?;
    let scope = store.finalize_breaker_outcome(&wrong_scope)?;
    let accepted = store.finalize_breaker_outcome(&correct)?;
    let repeated = store.finalize_breaker_outcome(&correct)?;

    // Assert
    assert_eq!(wire, "[null,0,null]");
    assert_eq!(
        [wrong_fence, charge, scope, repeated],
        std::array::from_fn(|_| FenceResult::StaleFence)
    );
    assert_eq!(accepted, FenceResult::Accepted(BreakerState::closed()));
    Ok(())
}

#[test]
fn completion_rejects_a_debit_newer_than_the_recovered_endpoint_clock() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let request = permit_request(unbound("charge"), DebitSessionFence::Unbound, 10_000);
    let permit = spent(store.admit_and_consume_post_permit(&request)?)?;
    let db = Connection::open(store.path())?;
    db.execute("DELETE FROM endpoint_clocks", [])?;
    clock.set(9_999);

    // Act
    let result = store.finalize_breaker_outcome(&completion(permit, CompletionOutcome::Auth))?;

    // Assert
    assert_eq!(result, FenceResult::StaleFence);
    Ok(())
}

fn probe(
    store: &SqliteStore,
    clock: &crate::TestClock,
) -> TestResult<skill_issue_application::ports::ClaimedProbe> {
    let request = permit_request(unbound("trip"), DebitSessionFence::Unbound, 10_000);
    let permit = spent(store.admit_and_consume_post_permit(&request)?)?;
    store.finalize_breaker_outcome(&completion(permit, CompletionOutcome::Timeout))?;
    let params = BreakerParams::default();
    let now = clock.now_ms() + u64::try_from(params.cooldown_ms)?;
    clock.set(now);
    store
        .claim_breaker_probe(&ClaimProbeRequest {
            endpoint_key: ENDPOINT.into(),
            owner: "probe".into(),
            now_ms: i64::try_from(now)?,
            params,
        })?
        .ok_or_else(|| "Missing half-open probe".into())
}

#[test]
fn permitless_probe_can_only_release_for_local_policy_denial() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let claimed = probe(&store, &clock)?;
    let mut request = BreakerFinalizeRequest {
        endpoint_key: ENDPOINT.into(),
        params: BreakerParams::default(),
        fence: BreakerFence::capture(&claimed.breaker),
        permit: None,
        after_embargo: None,
        paired_auth: None,
        outcome: CompletionOutcome::Success,
        now_ms: i64::try_from(clock.now_ms())?,
    };

    // Act
    let success = store.finalize_breaker_outcome(&request)?;
    request.outcome = CompletionOutcome::LocalPolicyDenied;
    let release = store.finalize_breaker_outcome(&request)?;

    // Assert
    assert_eq!(success, FenceResult::StaleFence);
    assert!(matches!(release, FenceResult::Accepted(_)));
    Ok(())
}

#[test]
fn probe_admission_includes_the_last_millisecond_of_its_lease() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let claimed = probe(&store, &clock)?;
    let fence = BreakerFence::capture(&claimed.breaker);
    let last = u64::try_from(fence.lease_until_ms.ok_or("Missing lease expiration")?)?;
    let mut request = permit_request(unbound("probe-post"), DebitSessionFence::Unbound, last);
    request.fence = fence;

    // Act
    clock.set(last);
    let at_end = store.admit_and_consume_post_permit(&request)?;
    clock.set(last + 1);
    let expired = store.admit_and_consume_post_permit(&request)?;

    // Assert
    assert!(matches!(at_end, PermitAdmission::Admitted(_)));
    assert_eq!(expired, PermitAdmission::TransportOrigin);
    Ok(())
}

#[test]
fn persisted_retry_after_blocks_before_but_allows_at_release() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let mut request = permit_request(unbound("throttled"), DebitSessionFence::Unbound, 10_000);
    request.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    let permit = spent(store.admit_and_consume_post_permit(&request)?)?;
    store.finalize_breaker_outcome(&completion(
        permit,
        CompletionOutcome::Http429 {
            retry_after_ms: Some(120_000),
        },
    ))?;
    let db = Connection::open(store.path())?;
    db.execute(
        "UPDATE circuit_breaker SET state = 'closed', trip_origin = NULL",
        [],
    )?;
    let live = store.load_breaker(ENDPOINT)?;
    let release = u64::try_from(live.retry_until_ms)?;
    let mut next = permit_request(unbound("next"), DebitSessionFence::Unbound, release);
    next.fence = BreakerFence::capture(&live);

    // Act
    clock.set(release - 1);
    let blocked = store.admit_and_consume_post_permit(&next)?;
    clock.set(release);
    let allowed = store.admit_and_consume_post_permit(&next)?;

    // Assert
    assert_eq!(blocked, PermitAdmission::Denied(SkipReason::RetryAfter));
    assert!(matches!(allowed, PermitAdmission::Admitted(_)));
    Ok(())
}

#[test]
fn grant_retry_and_inclusive_deadline_use_the_store_clock() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let mut request = permit_request(unbound("window"), DebitSessionFence::Unbound, 10_000);
    request.grant.retry_until_ms = 10_001;
    request.grant.deadline_ms = 10_002;

    // Act
    let before_retry = store.admit_and_consume_post_permit(&request)?;
    clock.set(10_002);
    let final_millisecond = store.admit_and_consume_post_permit(&request)?;
    clock.set(10_003);
    let expired = store.admit_and_consume_post_permit(&request)?;

    // Assert
    assert_eq!(
        before_retry,
        PermitAdmission::Denied(SkipReason::RetryAfter)
    );
    assert!(matches!(final_millisecond, PermitAdmission::Admitted(_)));
    assert_eq!(
        expired,
        PermitAdmission::Denied(SkipReason::DeadlineExpired)
    );
    Ok(())
}

#[test]
fn grant_retry_allows_admission_at_the_release_millisecond() -> TestResult {
    // Arrange
    let (_dir, store, clock) = database()?;
    let release = 10_001;
    let mut request = permit_request(unbound("released"), DebitSessionFence::Unbound, release);
    request.grant.retry_until_ms = release;
    clock.set(release);

    // Act
    let permit = spent(store.admit_and_consume_post_permit(&request)?)?;

    // Assert
    assert_eq!(
        permit,
        CommittedPermit {
            id: 1,
            scope: unbound("released"),
            charged_ms: release,
            consumed: true,
        }
    );
    Ok(())
}
