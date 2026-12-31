use std::{
    num::NonZeroU32,
    sync::{Arc, Barrier},
    thread,
};

#[path = "permits/fences.rs"]
mod fences;
#[path = "permits/guards.rs"]
mod guards;
#[path = "permits/topics.rs"]
mod topics;

use skill_issue_adapters::{scorer_cache::SqliteScorerCache, sqlite_store::SqliteStore};
use skill_issue_application::ports::{
    BreakerFence, BreakerFinalizeRequest, ClaimProbeRequest, ClaimPromptOwnerRequest,
    DebitSessionFence, DebounceMark, FenceResult, LifecycleTransition, PermitAdmission,
    PostDebitRequest, PromptOwnerOutcome, ReservePromptRequest, ScorerCachePort, SessionEventMeta,
    StateStorePort,
};
use skill_issue_domain::{
    breaker::{
        BreakerMode, BreakerParams, BreakerState, CompletionOutcome, ProbeLease, TripOrigin,
    },
    governor::{
        CommittedPermit, GrantRequest, InvocationConfig, InvocationProfile, OperationScope,
        PostLimit, SkipReason,
    },
};

use super::{TestResult, database, session, start};

const ENDPOINT: &str = "systemone-endpoint";

fn permit_request(
    scope: OperationScope,
    session_fence: DebitSessionFence,
    now: u64,
) -> PostDebitRequest {
    let single = PostLimit::AtMost(NonZeroU32::MIN);
    PostDebitRequest {
        endpoint_key: ENDPOINT.into(),
        fence: BreakerFence::capture(&BreakerState::closed()),
        session_fence,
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

fn bound_debounce_req(
    session: &skill_issue_domain::session::SessionRef,
    mark: DebounceMark,
    now: u64,
) -> PostDebitRequest {
    let scope = OperationScope::BoundSearch {
        session_id: session.key.canonical_session_id(),
        operation_id: "adaptive".into(),
        turn_seq: None,
    };
    let fence = DebitSessionFence::BoundSearch {
        session: session.clone(),
        turn_seq: None,
    };
    let mut req = permit_request(scope, fence, now);
    req.grant.config.debounce_ms = 1_500;
    req.debounce = Some((session.clone(), mark));
    req
}

#[test]
fn adaptive_debounce_survives_a_reopen_with_irreversible_digest_only() -> TestResult {
    // Arrange
    let (directory, store, clock) = database()?;
    clock.set(1_000);
    let session = session()?;
    start(&store, &session)?;
    let cache = SqliteScorerCache::new(directory.path().join("scores.sqlite3"));
    let mut identity = super::cache::key(skill_issue_application::scoring::scope_digest_for_bound(
        &session,
    ));
    identity.rendered_state = "AUDITMARKER_SECRET_PROMPT".into();
    let mark = DebounceMark {
        generation: session.generation,
        batch_digest: cache.batch_key_digest(&identity),
        admitted_ms: 1_000,
    };
    spent(store.admit_and_consume_post_permit(&bound_debounce_req(
        &session,
        mark.clone(),
        1_000,
    ))?)?;
    clock.set(1_050);
    let reopened = SqliteStore::open_with_clock(store.path(), clock.clone())?;
    let retry_mark = DebounceMark {
        admitted_ms: 1_050,
        ..mark.clone()
    };
    // Act
    let repeated =
        reopened.admit_and_consume_post_permit(&bound_debounce_req(&session, retry_mark, 1_050))?;
    identity.rendered_state.push_str(" updated");
    let updated_mark = DebounceMark {
        generation: session.generation,
        batch_digest: cache.batch_key_digest(&identity),
        admitted_ms: 1_050,
    };
    let other_batch = reopened.admit_and_consume_post_permit(&bound_debounce_req(
        &session,
        updated_mark,
        1_050,
    ))?;
    let restored = reopened.load_debounce_mark(&session)?;
    let db = rusqlite::Connection::open(reopened.path())?;
    let (stored, debits): (String, u64) = db.query_row(
        "SELECT last_admitted_batch_key, (SELECT COUNT(*) FROM endpoint_debits) FROM sessions",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let db_bytes = std::fs::read(reopened.path())?;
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
    assert!(stored.starts_with("v2:") && stored.len() == 67);
    assert!(
        !db_bytes
            .windows(b"AUDITMARKER_SECRET_PROMPT".len())
            .any(|w| w == b"AUDITMARKER_SECRET_PROMPT")
    );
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
    let (_directory, store, clock) = database()?;
    clock.set(10_000);
    let ready = Arc::new(Barrier::new(3));
    let compete = |operation| {
        let ready = Arc::clone(&ready);
        let store = store.clone();
        thread::spawn(move || {
            ready.wait();
            store.admit_and_consume_post_permit(&permit_request(
                unbound(operation),
                DebitSessionFence::Unbound,
                10_000,
            ))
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
fn bound_prompt_turn_cap_is_shared_with_linked_search() -> TestResult {
    // Arrange
    let (_directory, store, clock) = database()?;
    clock.set(10_000);
    let session = session()?;
    start(&store, &session)?;
    store.reserve_and_claim_prompt(&ReservePromptRequest {
        session: session.clone(),
        prompt_id: "prompt".into(),
        host_turn_id: None,
        request_digest: "digest".into(),
        event_ts_ms: 2,
        substantive: true,
        reset_pending: true,
        owner_token: "owner".into(),
    })?;
    let claimed = store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: session.clone(),
        prompt_id: "prompt".into(),
        turn_seq: 1,
        catalog_revision: 0,
        owner_token: "owner".into(),
        owner_lease_ms: 5_000,
        substantive: true,
        reset_pending: true,
        event_ts_ms: 2,
    })?;
    let session_id = session.key.canonical_session_id();
    let first = OperationScope::PromptTurn {
        session_id: session_id.clone(),
        turn_seq: 1,
    };
    let second = OperationScope::BoundSearch {
        session_id,
        operation_id: "linked".into(),
        turn_seq: Some(1),
    };
    let mut request = permit_request(
        first,
        DebitSessionFence::PromptTurn {
            session: session.clone(),
            prompt_id: "prompt".into(),
            turn_seq: 1,
            owner_token: "owner".into(),
        },
        10_000,
    );
    request.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    request.grant.config.max_posts_per_turn = PostLimit::AtMost(NonZeroU32::MIN);
    spent(store.admit_and_consume_post_permit(&request)?)?;
    request.grant.scope = second;
    request.session_fence = DebitSessionFence::BoundSearch {
        session,
        turn_seq: Some(1),
    };
    // Act
    let linked = store.admit_and_consume_post_permit(&request)?;
    // Assert
    assert_eq!(claimed, PromptOwnerOutcome::Claimed);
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
    let mut request = permit_request(unbound("pair"), DebitSessionFence::Unbound, 10_000);
    request.grant.config.max_posts_per_minute = PostLimit::Unlimited;
    let first = spent(store.admit_and_consume_post_permit(&request)?)?;
    let second = spent(store.admit_and_consume_post_permit(&request)?)?;
    Ok((first, second))
}

#[test]
fn verified_after_embargo_auth_preserves_retry_deadline() -> TestResult {
    // Arrange
    let (_directory, store, clock) = database()?;
    clock.set(10_000);
    let (rate, auth) = pair(&store)?;
    clock.set(10_001);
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
    let params = BreakerParams::default();
    let mut claim = ClaimProbeRequest {
        endpoint_key: ENDPOINT.into(),
        owner: "at-release".into(),
        params,
        now_ms: 130_000,
    };
    clock.set(130_000);
    let blocked = store.claim_breaker_probe(&claim)?;
    clock.set(130_001);
    claim.now_ms = 130_001;
    let released = store
        .claim_breaker_probe(&claim)?
        .ok_or("Expected half-open probe lease at release boundary")?;
    // Assert
    assert_eq!(changed, FenceResult::Accepted(durable.clone()));
    assert_eq!(durable.trip_origin, Some(TripOrigin::Auth));
    assert_eq!(durable.retry_until_ms, 130_001);
    assert_eq!(blocked, None);
    assert_eq!(released.owner, "at-release");
    assert_eq!(released.epoch, 3);
    assert_eq!(
        released.breaker.mode,
        BreakerMode::HalfOpen(ProbeLease {
            owner: "at-release".into(),
            epoch: 3,
            lease_until_ms: 130_001 + params.probe_lease_ms,
        })
    );
    Ok(())
}

#[test]
fn paired_auth_and_429_publish_one_combined_result() -> TestResult {
    // Arrange
    let (_directory, store, clock) = database()?;
    clock.set(10_000);
    let (rate, auth) = pair(&store)?;
    clock.set(10_001);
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
    let (_directory, store, clock) = database()?;
    clock.set(10_000);
    let spent = spent(store.admit_and_consume_post_permit(&permit_request(
        unbound("trip"),
        DebitSessionFence::Unbound,
        10_000,
    ))?)?;
    clock.set(10_001);
    let mut finalize = completion(spent, CompletionOutcome::Timeout);
    store.finalize_breaker_outcome(&finalize)?;
    let mut claim = ClaimProbeRequest {
        endpoint_key: ENDPOINT.into(),
        owner: "first".into(),
        params: BreakerParams::default(),
        now_ms: 70_001,
    };
    clock.set(70_001);
    let first = store
        .claim_breaker_probe(&claim)?
        .ok_or("Missing initial probe")?;
    clock.set(80_002);
    claim.now_ms = 80_002;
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
