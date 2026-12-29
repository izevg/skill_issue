use std::{
    num::NonZeroU32,
    sync::{Arc, Barrier},
    thread,
};

#[path = "permits/guards.rs"]
mod guards;

use skill_issue_application::ports::{
    BreakerFence, BreakerFinalizeRequest, ClaimProbeRequest, DebounceMark, FenceResult,
    LifecycleTransition, PermitAdmission, PostDebitRequest, ReservePromptRequest, SessionEventMeta,
    StateStorePort,
};
use skill_issue_domain::{
    breaker::{BreakerMode, BreakerParams, BreakerState, CompletionOutcome, TripOrigin},
    governor::{
        CommittedPermit, GrantRequest, InvocationConfig, InvocationProfile, OperationScope,
        PostLimit, SkipReason,
    },
};

use super::{TestResult, database, session, start};

const ENDPOINT: &str = "systemone-endpoint";

fn permit_request(scope: OperationScope, now: u64) -> PostDebitRequest {
    let single = PostLimit::AtMost(NonZeroU32::MIN);
    PostDebitRequest {
        endpoint_key: ENDPOINT.into(),
        fence: BreakerFence::capture(&BreakerState::closed()),
        required_posts: 1,
        debounce: None,
        grant: GrantRequest {
            scope,
            now_ms: now,
            retry_until_ms: 0,
            breaker_allowed: true,
            deadline_ms: now + 1_000,
            durable_available: true,
            config: InvocationConfig {
                profile: InvocationProfile::Adaptive,
                max_posts_per_turn: PostLimit::Unlimited,
                max_posts_per_minute: single,
                max_posts_per_session: PostLimit::Unlimited,
                debounce_ms: 0,
                cache_ttl_ms: 0,
            },
        },
    }
}

fn unbound(operation_id: &str) -> OperationScope {
    OperationScope::UnboundSearch {
        operation_id: operation_id.into(),
    }
}

#[test]
fn adaptive_debounce_survives_a_reopen_with_the_approved_key() -> TestResult {
    // Arrange
    let (_directory, store) = database()?;
    let session = session()?;
    start(&store, &session)?;
    let session_id = format!("{:?}:{:?}", session.key.harness, session.key.host);
    let scope = OperationScope::BoundSearch {
        session_id,
        operation_id: "adaptive".into(),
        turn_seq: None,
    };
    let mut req = permit_request(scope, 1_000);
    req.grant.config.debounce_ms = 1_500;
    let identity = super::cache::key(skill_issue_application::scoring::scope_digest_for_bound(
        &session,
    ));
    let mark = DebounceMark {
        generation: session.generation,
        batch_identity: identity,
        admitted_ms: 1_000,
    };
    req.debounce = Some((session.clone(), mark.clone()));
    spent(store.admit_and_consume_post_permit(&req)?)?;
    let reopened = skill_issue_adapters::sqlite_store::SqliteStore::open(store.path())?;
    req.grant.now_ms = 1_050;
    req.debounce = Some((
        session.clone(),
        DebounceMark {
            admitted_ms: 1_050,
            ..mark.clone()
        },
    ));
    // Act
    let repeated = reopened.admit_and_consume_post_permit(&req)?;
    let mut new_mark = req.debounce.take().ok_or("Missing debounce mark")?;
    new_mark
        .1
        .batch_identity
        .rendered_state
        .push_str(" updated");
    req.debounce = Some(new_mark);
    let other_batch = reopened.admit_and_consume_post_permit(&req)?;
    let restored = reopened.load_debounce_mark(&session)?;
    let db = rusqlite::Connection::open(reopened.path())?;
    let (stored, debits): (String, u64) = db.query_row(
        "SELECT last_admitted_batch_key, (SELECT COUNT(*) FROM endpoint_debits) FROM sessions",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    reopened.apply_lifecycle(&LifecycleTransition::Compact {
        meta: SessionEventMeta {
            session: session.clone(),
            source_id: "compacted".into(),
            event_ts_ms: 1_051,
        },
        expected_gen: session.generation,
    })?;
    let next = skill_issue_domain::session::SessionRef {
        generation: session.generation + 1,
        ..session
    };
    let reset = reopened.load_debounce_mark(&next)?;
    // Assert
    assert_eq!(repeated, PermitAdmission::Denied(SkipReason::Debounced));
    assert_eq!(other_batch, PermitAdmission::Denied(SkipReason::Budget));
    assert_eq!(restored, Some(mark));
    assert_eq!(reset, None);
    assert_eq!(debits, 1);
    assert_eq!(stored.len(), 64);
    assert!(stored.bytes().all(|byte| byte.is_ascii_hexdigit()));
    Ok(())
}

fn spent(outcome: PermitAdmission) -> TestResult<CommittedPermit> {
    match outcome {
        PermitAdmission::Admitted(permit) => Ok(permit),
        other => Err(format!("Expected admitted permit, received {other:?}").into()),
    }
}

#[test]
fn contested_rolling_capacity_is_debited_once() -> TestResult {
    // Arrange
    let (_directory, store) = database()?;
    let ready = Arc::new(Barrier::new(3));
    let compete = |operation| {
        let ready = Arc::clone(&ready);
        let store = store.clone();
        thread::spawn(move || {
            ready.wait();
            store.admit_and_consume_post_permit(&permit_request(unbound(operation), 10_000))
        })
    };
    let first = compete("first");
    let second = compete("second");
    // Act
    ready.wait();
    let outcomes = [
        first.join().map_err(|_| "First contender panicked")??,
        second.join().map_err(|_| "Second contender panicked")??,
    ];
    let admitted = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, PermitAdmission::Admitted(_)))
        .count();
    // Assert
    assert_eq!(admitted, 1);
    assert!(outcomes.contains(&PermitAdmission::Denied(SkipReason::Budget)));
    Ok(())
}

#[test]
fn rolling_debit_expires_at_exactly_sixty_seconds() -> TestResult {
    // Arrange
    let (_directory, store) = database()?;
    spent(store.admit_and_consume_post_permit(&permit_request(unbound("first"), 1_000))?)?;
    // Act
    let prior =
        store.admit_and_consume_post_permit(&permit_request(unbound("boundary"), 60_999))?;
    let expired =
        store.admit_and_consume_post_permit(&permit_request(unbound("boundary"), 61_000))?;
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
    let (_directory, store) = database()?;
    let session = session()?;
    start(&store, &session)?;
    let session_id = format!("{:?}:{:?}", session.key.harness, session.key.host);
    let request_for = |operation_id: &str, now| {
        let mut request = permit_request(
            OperationScope::BoundSearch {
                session_id: session_id.clone(),
                operation_id: operation_id.into(),
                turn_seq: None,
            },
            now,
        );
        request.grant.config.max_posts_per_session = PostLimit::AtMost(NonZeroU32::MIN);
        request
    };
    spent(store.admit_and_consume_post_permit(&request_for("before", 2_000))?)?;
    // Act
    let after = store.admit_and_consume_post_permit(&request_for("after", 72_000))?;
    // Assert
    assert_eq!(after, PermitAdmission::Denied(SkipReason::Budget));
    Ok(())
}

#[test]
fn bound_prompt_turn_cap_is_shared_with_linked_search() -> TestResult {
    // Arrange
    let (_directory, store) = database()?;
    let session = session()?;
    start(&store, &session)?;
    store.reserve_and_claim_prompt(&ReservePromptRequest {
        session: session.clone(),
        prompt_id: "prompt".into(),
        request_digest: "digest".into(),
        event_ts_ms: 2,
        substantive: true,
        reset_pending: true,
        owner_token: "owner".into(),
    })?;
    let session_id = format!("{:?}:{:?}", session.key.harness, session.key.host);
    let first = OperationScope::PromptTurn {
        session_id: session_id.clone(),
        turn_seq: 1,
    };
    let second = OperationScope::BoundSearch {
        session_id,
        operation_id: "linked".into(),
        turn_seq: Some(1),
    };
    let mut request = permit_request(first, 10_000);
    request.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    request.grant.config.max_posts_per_turn = PostLimit::AtMost(NonZeroU32::MIN);
    spent(store.admit_and_consume_post_permit(&request)?)?;
    request.grant.scope = second;
    // Act
    let linked = store.admit_and_consume_post_permit(&request)?;
    // Assert
    assert_eq!(linked, PermitAdmission::Denied(SkipReason::Budget));
    Ok(())
}

fn completion(permit: CommittedPermit, outcome: CompletionOutcome) -> BreakerFinalizeRequest {
    BreakerFinalizeRequest {
        endpoint_key: ENDPOINT.into(),
        params: BreakerParams::default(),
        fence: BreakerFence::capture(&BreakerState::closed()),
        permit: Some(permit),
        after_embargo: None,
        paired_auth: None,
        outcome,
        now_ms: 10_001,
    }
}

fn pair(store: &impl StateStorePort) -> TestResult<(CommittedPermit, CommittedPermit)> {
    let mut request = permit_request(unbound("pair"), 10_000);
    request.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    let first = spent(store.admit_and_consume_post_permit(&request)?)?;
    let second = spent(store.admit_and_consume_post_permit(&request)?)?;
    Ok((first, second))
}

#[test]
fn verified_after_embargo_auth_preserves_retry_deadline() -> TestResult {
    // Arrange
    let (_directory, store) = database()?;
    let (rate, auth) = pair(&store)?;
    let throttled = completion(
        rate.clone(),
        CompletionOutcome::Http429 {
            retry_after_ms: Some(120_000),
        },
    );
    store.finalize_breaker_outcome(&throttled)?;
    let mut denied = completion(auth, CompletionOutcome::Auth);
    denied.after_embargo = Some(rate);
    // Act
    let changed = store.finalize_breaker_outcome(&denied)?;
    let durable = store.load_breaker(ENDPOINT)?;
    let mut claim = ClaimProbeRequest {
        endpoint_key: ENDPOINT.into(),
        owner: "at-release".into(),
        params: BreakerParams::default(),
        now_ms: 130_000,
    };
    let blocked = store.claim_breaker_probe(&claim)?;
    claim.now_ms += 1;
    let released = store.claim_breaker_probe(&claim)?;
    // Assert
    assert_eq!(changed, FenceResult::Accepted(durable.clone()));
    assert_eq!(durable.trip_origin, Some(TripOrigin::Auth));
    assert_eq!(durable.retry_until_ms, 130_001);
    assert_eq!(blocked, None);
    assert!(released.is_some());
    Ok(())
}

#[test]
fn paired_auth_and_429_publish_one_combined_result() -> TestResult {
    // Arrange
    let (_directory, store) = database()?;
    let (rate, auth) = pair(&store)?;
    let mut request = completion(
        rate,
        CompletionOutcome::Http429 {
            retry_after_ms: Some(120_000),
        },
    );
    request.paired_auth = Some(auth);
    // Act
    let result = store.finalize_breaker_outcome(&request)?;
    let snapshot = store.read_ui_snapshot()?;
    // Assert
    assert!(matches!(
        result,
        FenceResult::Accepted(BreakerState {
            trip_origin: Some(TripOrigin::Auth),
            retry_until_ms: 130_001,
            ..
        })
    ));
    assert_eq!(snapshot.snapshot_event_seq, 1);
    Ok(())
}

#[test]
fn stale_probe_fence_cannot_release_a_reclaimed_lease() -> TestResult {
    // Arrange
    let (_directory, store) = database()?;
    let spent =
        spent(store.admit_and_consume_post_permit(&permit_request(unbound("trip"), 10_000))?)?;
    let mut finalize = completion(spent, CompletionOutcome::Timeout);
    store.finalize_breaker_outcome(&finalize)?;
    let mut claim = ClaimProbeRequest {
        endpoint_key: ENDPOINT.into(),
        owner: "first".into(),
        params: BreakerParams::default(),
        now_ms: 70_001,
    };
    let first = store
        .claim_breaker_probe(&claim)?
        .ok_or("Missing initial probe")?;
    claim.now_ms += 10_001;
    claim.owner = "second".into();
    let second = store
        .claim_breaker_probe(&claim)?
        .ok_or("Missing reclaimed probe")?;
    finalize.fence = BreakerFence::capture(&first.breaker);
    finalize.permit = None;
    finalize.outcome = CompletionOutcome::LocalPolicyDenied;
    finalize.now_ms = claim.now_ms;
    // Act
    let declined = store.finalize_breaker_outcome(&finalize)?;
    let current = store.load_breaker(ENDPOINT)?;
    // Assert
    assert_eq!(declined, FenceResult::StaleFence);
    assert_eq!(current, second.breaker);
    assert!(matches!(current.mode, BreakerMode::HalfOpen(lease) if lease.owner == "second"));
    Ok(())
}
