use super::{
    AbstractCacheKey, AuthorizationState, CacheBatch, DebitLedger, DecisionInputs,
    GovernorDecision, InvocationConfig, InvocationProfile, OwnerState, SkipReason, base_req,
    cfg_with_ttl, choice_key, decide, obs,
};

fn batch_for(key: &AbstractCacheKey) -> CacheBatch {
    CacheBatch {
        key: key.clone(),
        created_ms: 1_500,
        ttl_ms: 1_000,
        observations: vec![obs(0, 6000, 0, Some(1000)), obs(1, 6000, 1, Some(1000))],
    }
}

fn evaluate(
    config: InvocationConfig,
    key: &AbstractCacheKey,
    batch: Option<&CacheBatch>,
    is_push: bool,
    stable_ack: bool,
    debounced: bool,
) -> GovernorDecision {
    let ledger = DebitLedger::empty();
    let req = base_req(config);
    decide(&DecisionInputs {
        config: &config,
        is_push,
        stable_ack,
        debounced,
        is_duplicate: false,
        empty_candidates: false,
        preflight_authorized: true,
        auth_state: AuthorizationState::Authorized,
        owner_state: OwnerState::InFlight,
        request_key: key,
        cached: batch,
        ledger: &ledger,
        grant_req: &req,
    })
}

#[test]
fn only_adaptive_push_turns_skip_stable_acknowledgments() {
    // Arrange
    let key = choice_key([0, 1]);
    let cases = [
        (InvocationProfile::Adaptive, true),
        (InvocationProfile::Adaptive, false),
        (InvocationProfile::EveryTurn, true),
    ];

    // Act
    let result = cases.map(|(profile, is_push)| {
        let config = InvocationConfig {
            profile,
            ..cfg_with_ttl(0)
        };
        evaluate(config, &key, None, is_push, true, false)
    });

    // Assert
    assert_eq!(
        result,
        [
            GovernorDecision::SkipLocal(SkipReason::StableAck),
            GovernorDecision::SkipLocal(SkipReason::InFlight),
            GovernorDecision::SkipLocal(SkipReason::InFlight),
        ]
    );
}

#[test]
fn only_adaptive_push_turns_are_debounced() {
    // Arrange
    let key = choice_key([0, 1]);
    let cases = [
        (InvocationProfile::Adaptive, true),
        (InvocationProfile::Adaptive, false),
        (InvocationProfile::EveryTurn, true),
    ];

    // Act
    let result = cases.map(|(profile, is_push)| {
        let config = InvocationConfig {
            profile,
            ..cfg_with_ttl(0)
        };
        evaluate(config, &key, None, is_push, false, true)
    });

    // Assert
    assert_eq!(
        result,
        [
            GovernorDecision::SkipLocal(SkipReason::Debounced),
            GovernorDecision::SkipLocal(SkipReason::InFlight),
            GovernorDecision::SkipLocal(SkipReason::InFlight),
        ]
    );
}

#[test]
fn cache_miss_for_a_different_identity_an_expired_entry_or_an_incomplete_batch() {
    // Arrange
    let key = choice_key([0, 1]);
    let config = cfg_with_ttl(1_000);
    let wrong = AbstractCacheKey {
        scope_digest: "different-scope".into(),
        ..key.clone()
    };
    let expired = CacheBatch {
        created_ms: 1_000,
        ..batch_for(&key)
    };
    let incomplete = CacheBatch {
        observations: vec![],
        ..batch_for(&key)
    };
    let cases = [batch_for(&wrong), expired, incomplete];

    // Act
    let result = cases
        .each_ref()
        .map(|batch| evaluate(config, &key, Some(batch), true, false, false));

    // Assert
    assert_eq!(
        result,
        std::array::from_fn(|_| GovernorDecision::SkipLocal(SkipReason::InFlight))
    );
}
