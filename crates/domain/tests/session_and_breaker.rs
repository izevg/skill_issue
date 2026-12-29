//! Formal-correspondence tests for `session` (`THM-SM-01`..`12`) and `breaker` (`THM-CB-01`..`03`).

use skill_issue_domain::DomainError;
use skill_issue_domain::breaker::{
    BreakerMode, BreakerParams, BreakerState, FailureClass, TripOrigin, allow_request, claim_probe,
    parse_retry_after_delta_ms, record_failure, record_http_429, record_success,
};
use skill_issue_domain::session::{
    DeliveryChannel, PendingSlot, ScopeKey, SessionEvent, SessionRef, SessionState, SkillKey,
    SuppressionDecision, SuppressionReason, TerminalPayload, TransitionOutcome, apply_event,
    compact_generation, fork_session, is_present, retire_session, should_suppress,
    should_suppress_reentry,
};

fn base_session() -> SessionState {
    let scope = ScopeKey::new("/repo/app", "wt-main");
    SessionState::new(SessionRef::root(scope, "sess-1"))
}

fn skill_key(version: &str) -> SkillKey {
    SkillKey::new("global", "rust-testing", version)
}

fn pending_slot(channel: DeliveryChannel, inv: u64, version: &str) -> PendingSlot {
    PendingSlot {
        invocation_id: inv,
        channel,
        version_hash: version.to_string(),
        generation: 1,
        expected_bytes: 512,
        expected_digest: "sha256:abc".to_string(),
        deadline_ms: 1_000,
        whole_file: true,
        tool_id: (channel == DeliveryChannel::Native).then(|| "tool-1".to_string()),
    }
}

fn emit_rec(
    state: &mut SessionState,
    target: &SessionRef,
    event_id: &str,
    key: &SkillKey,
    turn_seq: u64,
    explicit_reask: bool,
) -> TransitionOutcome {
    apply_event(
        state,
        SessionEvent::EmitRecommendation {
            target: target.clone(),
            event_id: event_id.to_string(),
            key: key.clone(),
            turn_seq,
            explicit_reask,
        },
    )
}

fn deliver_via_channel(channel: DeliveryChannel, inv: u64) -> SessionState {
    let mut state = base_session();
    let target = state.session_ref.clone();
    let key = skill_key("v1");
    apply_event(
        &mut state,
        SessionEvent::RequestLoad {
            target: target.clone(),
            event_id: format!("req-{inv}"),
            key: key.clone(),
            slot: pending_slot(channel, inv, "v1"),
        },
    );
    apply_event(
        &mut state,
        SessionEvent::LoadTerminal {
            target,
            event_id: format!("term-{inv}"),
            key,
            invocation_id: inv,
            channel,
            payload: TerminalPayload::FullSuccess {
                digest: "sha256:abc".to_string(),
                bytes: 512,
                receipt_ts_ms: 900,
                whole_untransformed: true,
            },
        },
    );
    state
}

#[test]
fn emit_and_request_never_establish_delivery() {
    let mut state = base_session();
    let target = state.session_ref.clone();
    let key = skill_key("v1");

    let rec = emit_rec(&mut state, &target, "e1", &key, 1, false);
    let req = apply_event(
        &mut state,
        SessionEvent::RequestLoad {
            target,
            event_id: "e2".to_string(),
            key: key.clone(),
            slot: pending_slot(DeliveryChannel::Mcp, 7, "v1"),
        },
    );

    assert_eq!(rec, TransitionOutcome::Applied);
    assert_eq!(req, TransitionOutcome::Applied);
    assert_eq!(
        should_suppress(&state, &key),
        SuppressionDecision::Suppress(SuppressionReason::LoadPending)
    );
    assert_eq!(
        state
            .bindings
            .get(&("global".to_string(), "rust-testing".to_string()))
            .map(|b| is_present(&state, b, &key)),
        Some(false)
    );
}

#[test]
fn four_delivery_paths_establish_identical_presence_and_suppression() {
    let key = skill_key("v1");
    let mcp = deliver_via_channel(DeliveryChannel::Mcp, 1);
    let cli = deliver_via_channel(DeliveryChannel::Cli, 2);
    let matched_native = deliver_via_channel(DeliveryChannel::Native, 3);
    let mut unsolicited_native = base_session();
    let target = unsolicited_native.session_ref.clone();
    apply_event(
        &mut unsolicited_native,
        SessionEvent::CatalogUpdated {
            target: target.clone(),
            event_id: "cat".to_string(),
            new_key: key.clone(),
        },
    );
    apply_event(
        &mut unsolicited_native,
        SessionEvent::NativeReadObserved {
            target,
            event_id: "n1".to_string(),
            key: key.clone(),
            tool_id: "tool-unsol".to_string(),
            digest: "sha256:abc".to_string(),
            bytes: 512,
            receipt_ts_ms: 900,
            whole_untransformed: true,
        },
    );

    let expected = SuppressionDecision::Suppress(SuppressionReason::AlreadyDelivered);
    assert_eq!(should_suppress(&mcp, &key), expected);
    assert_eq!(should_suppress(&cli, &key), expected);
    assert_eq!(should_suppress(&matched_native, &key), expected);
    assert_eq!(should_suppress(&unsolicited_native, &key), expected);
}

#[test]
fn stale_generation_wrong_child_and_wrong_scope_are_rejected() {
    let mut state = base_session();
    let key = skill_key("v1");
    let mut stale_ref = state.session_ref.clone();
    stale_ref.generation = 2;
    let wrong_child = SessionRef::child(ScopeKey::new("/repo/app", "wt-main"), "sess-1", "child-a");
    let wrong_scope = SessionRef::root(ScopeKey::new("/repo/other", "wt-main"), "sess-1");

    assert_eq!(
        emit_rec(&mut state, &stale_ref, "e1", &key, 1, false),
        TransitionOutcome::NoOp
    );
    assert_eq!(
        emit_rec(&mut state, &wrong_child, "e2", &key, 1, false),
        TransitionOutcome::NoOp
    );
    assert_eq!(
        emit_rec(&mut state, &wrong_scope, "e3", &key, 1, false),
        TransitionOutcome::NoOp
    );
}

#[test]
fn duplicate_replay_and_tombstone_prevent_revival() {
    let mut state = base_session();
    let target = state.session_ref.clone();
    let key = skill_key("v1");

    let first = emit_rec(&mut state, &target, "dup-1", &key, 1, false);
    let replay = emit_rec(&mut state, &target, "dup-1", &key, 2, true);
    retire_session(&mut state);
    let revived = emit_rec(&mut state, &target, "after-retire", &key, 3, true);

    assert_eq!(first, TransitionOutcome::Applied);
    assert_eq!(replay, TransitionOutcome::NoOp);
    assert_eq!(revived, TransitionOutcome::NoOp);
    assert!(state.retired);
}

#[test]
fn compact_generation_and_fork_isolate_state() {
    let mut parent = base_session();
    let key = skill_key("v1");
    let target = parent.session_ref.clone();
    emit_rec(&mut parent, &target, "e1", &key, 1, false);

    let child = fork_session(&parent, "sub-1");
    let compacted = compact_generation(&mut parent);
    let stale_after = emit_rec(&mut parent, &target, "e2", &key, 2, true);

    assert_eq!(compacted, TransitionOutcome::Applied);
    assert_eq!(parent.session_ref.generation, 2);
    assert_eq!(stale_after, TransitionOutcome::NoOp);
    assert_eq!(child.as_ref().map(|c| c.session_ref.generation), Some(1));
    assert_eq!(child.as_ref().map(|c| c.bindings.is_empty()), Some(true));
}

#[test]
fn recommended_suppresses_without_reask_or_cooled_reentry() {
    let mut state = base_session();
    let target = state.session_ref.clone();
    let key = skill_key("v1");
    emit_rec(&mut state, &target, "e1", &key, 1, false);
    apply_event(
        &mut state,
        SessionEvent::SetReentryArmed {
            target,
            event_id: "e2".to_string(),
            key: key.clone(),
            armed: true,
        },
    );

    assert_eq!(
        should_suppress_reentry(&state, &key, 2, false),
        SuppressionDecision::Suppress(SuppressionReason::AlreadyRecommended)
    );
    assert_eq!(
        should_suppress_reentry(&state, &key, 3, false),
        SuppressionDecision::Allow
    );
    assert_eq!(
        should_suppress_reentry(&state, &key, 2, true),
        SuppressionDecision::Allow
    );
}

#[test]
fn breaker_threshold_off_by_one_and_auth_immediate_open() -> Result<(), DomainError> {
    let params = BreakerParams::new(2, 60_000, 10_000)?;
    let closed = BreakerState::closed();

    let after_one = record_failure(&closed, params, FailureClass::Transport, None, 0, 1_000);
    let after_two = after_one
        .as_ref()
        .and_then(|s| record_failure(s, params, FailureClass::Timeout, None, 0, 2_000));
    let auth_open = record_failure(&closed, params, FailureClass::Auth, None, 0, 1_000);

    assert_eq!(
        after_one
            .as_ref()
            .map(|s| (&s.mode, s.consecutive_failures)),
        Some((&BreakerMode::Closed, 1))
    );
    assert_eq!(
        after_two.as_ref().map(|s| (&s.mode, s.trip_origin)),
        Some((&BreakerMode::Open, Some(TripOrigin::Transport)))
    );
    assert_eq!(
        auth_open.as_ref().map(|s| (&s.mode, s.trip_origin)),
        Some((&BreakerMode::Open, Some(TripOrigin::Auth)))
    );
    Ok(())
}

#[test]
fn breaker_lease_expiry_boundary_and_epoch_fencing() -> Result<(), DomainError> {
    let params = BreakerParams::new(1, 5_000, 2_000)?;
    let open = record_failure(
        &BreakerState::closed(),
        params,
        FailureClass::Http5xx,
        None,
        0,
        1_000,
    );
    let early_claim = open
        .as_ref()
        .and_then(|s| claim_probe(s, params, "p1", 5_999));
    let claimed = open
        .as_ref()
        .and_then(|s| claim_probe(s, params, "p1", 6_000));
    let lease_epoch = claimed.as_ref().map_or(0, |s| s.epoch);
    let takeover_at_boundary = claimed
        .as_ref()
        .and_then(|s| claim_probe(s, params, "p2", 8_000));
    let takeover_after = claimed
        .as_ref()
        .and_then(|s| claim_probe(s, params, "p2", 8_001));
    let stale_done = takeover_after
        .as_ref()
        .and_then(|s| record_success(s, Some("p1"), lease_epoch, 8_001));

    assert_eq!(early_claim, None);
    assert_eq!(takeover_at_boundary, None);
    assert!(takeover_after.is_some());
    assert_eq!(stale_done, None);
    assert!(!allow_request(
        &open.unwrap_or_else(BreakerState::closed),
        5_999
    ));
    Ok(())
}

#[test]
fn http_429_retry_until_is_monotone_and_parses_retry_after() -> Result<(), DomainError> {
    let params = BreakerParams::new(1, 60_000, 10_000)?;
    let delta_secs = parse_retry_after_delta_ms("120", 1_000);
    let http_date = parse_retry_after_delta_ms("Thu, 01 Jan 1970 00:02:00 GMT", 1_000);
    let past_date = parse_retry_after_delta_ms("Thu, 01 Jan 1970 00:00:00 GMT", 1_000);
    let first = record_http_429(&BreakerState::closed(), params, None, 0, delta_secs, 1_000);
    let probed = first
        .as_ref()
        .and_then(|s| claim_probe(s, params, "p1", 100_000));
    let shorter = probed
        .as_ref()
        .and_then(|s| record_http_429(s, params, Some("p1"), s.epoch, Some(5_000), 100_000));
    let closed_after_ok = probed
        .as_ref()
        .and_then(|s| record_success(s, Some("p1"), s.epoch, 100_000));

    assert_eq!(delta_secs, Some(120_000));
    assert_eq!(http_date, Some(119_000));
    assert_eq!(past_date, None);
    assert_eq!(first.as_ref().map(|s| s.retry_until_ms), Some(121_000));
    assert_eq!(shorter.as_ref().map(|s| s.retry_until_ms), Some(160_000));
    assert_eq!(
        closed_after_ok.as_ref().map(|s| s.retry_until_ms),
        Some(121_000)
    );
    Ok(())
}
