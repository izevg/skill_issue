use std::num::NonZeroU32;

use skill_issue_domain::governor::{
    AbstractCacheKey, AuthorizationState, CacheBatch, CachedObservation, ChoiceGroup,
    ChoiceGroupObservation, DebitLedger, DecisionInputs, GovernorDecision, GrantRequest,
    InvocationConfig, InvocationProfile, OperationScope, OrderedCandidateKey, OwnerState,
    PostLimit, ScoredObservations, SkipReason, batch_complete_and_valid, cache_is_fresh, decide,
    is_stable_ack, resolve_observations,
};

fn cfg_with_ttl(cache_ttl_ms: u64) -> InvocationConfig {
    InvocationConfig {
        profile: InvocationProfile::Adaptive,
        max_posts_per_turn: PostLimit::AtMost(NonZeroU32::MIN.saturating_add(5)),
        max_posts_per_minute: PostLimit::AtMost(NonZeroU32::MIN.saturating_add(11)),
        max_posts_per_session: PostLimit::AtMost(NonZeroU32::MIN.saturating_add(59)),
        debounce_ms: 1_500,
        cache_ttl_ms,
    }
}

fn choice_key(group_ids: [u32; 2]) -> AbstractCacheKey {
    AbstractCacheKey {
        schema_version: 2,
        endpoint_key: "ep".to_string(),
        model_pin: "pin".to_string(),
        policy_revision: 1,
        scope_digest: "scope".to_string(),
        catalog_fingerprint: "fp".to_string(),
        mode: "choice".to_string(),
        template_revision: 1,
        rendered_state: "state".to_string(),
        ordered_candidates: vec![
            OrderedCandidateKey {
                handle: 0,
                scope_root_id: "global".to_string(),
                skill_id: "a".to_string(),
                fingerprint: "fa".to_string(),
                approved_prompt: "pa".to_string(),
            },
            OrderedCandidateKey {
                handle: 1,
                scope_root_id: "global".to_string(),
                skill_id: "b".to_string(),
                fingerprint: "fb".to_string(),
                approved_prompt: "pb".to_string(),
            },
        ],
        authorized_request_bodies: vec!["g0".to_string(), "g1".to_string()],
        choice_groups: vec![
            ChoiceGroup {
                id: group_ids[0],
                handles: vec![0],
            },
            ChoiceGroup {
                id: group_ids[1],
                handles: vec![1],
            },
        ],
    }
}

fn obs(handle: u32, score_bps: u16, group_id: u32, none_bps: Option<u16>) -> CachedObservation {
    CachedObservation {
        handle,
        score_bps,
        group_id,
        none_bps,
    }
}

fn base_req(config: InvocationConfig) -> GrantRequest {
    GrantRequest {
        scope: OperationScope::PromptTurn {
            session_id: "s1".to_string(),
            turn_seq: 1,
        },
        now_ms: 2_000,
        retry_until_ms: 0,
        breaker_allowed: true,
        deadline_ms: 10_000,
        durable_available: true,
        config,
    }
}

fn decide_with_fresh_cache(
    config: InvocationConfig,
    auth_state: AuthorizationState,
    preflight_authorized: bool,
) -> GovernorDecision {
    let key = choice_key([0, 1]);
    let batch = CacheBatch {
        key: key.clone(),
        created_ms: 1_500,
        ttl_ms: 60_000,
        observations: vec![obs(0, 6_000, 0, Some(1_000)), obs(1, 6_000, 1, Some(1_000))],
    };
    let ledger = DebitLedger::empty();
    let req = base_req(config);
    decide(&DecisionInputs {
        config: &config,
        is_push: true,
        is_duplicate: false,
        stable_ack: false,
        empty_candidates: false,
        debounced: false,
        preflight_authorized,
        auth_state,
        owner_state: OwnerState::Idle,
        request_key: &key,
        cached: Some(&batch),
        ledger: &ledger,
        grant_req: &req,
    })
}

#[test]
fn choice_group_ids_must_match_ordered_sequence() {
    // Arrange
    let key = choice_key([1, 0]);
    let rows = [obs(0, 6_000, 0, Some(1_000)), obs(1, 6_000, 1, Some(1_000))];

    // Act
    let valid = batch_complete_and_valid(&rows, &key);

    // Assert
    assert!(!valid);
}

#[test]
fn only_authorized_adaptive_pushes_can_serve_fresh_cache() {
    // Arrange
    let adaptive = cfg_with_ttl(60_000);
    let pull_only = InvocationConfig {
        profile: InvocationProfile::PullOnly,
        ..adaptive
    };
    let cases = [
        (adaptive, AuthorizationState::AuthDenied, true),
        (adaptive, AuthorizationState::Authorized, false),
        (pull_only, AuthorizationState::Authorized, true),
        (adaptive, AuthorizationState::Authorized, true),
    ];

    // Act
    let decisions =
        cases.map(|(config, state, preflight)| decide_with_fresh_cache(config, state, preflight));

    // Assert
    assert_eq!(
        decisions,
        [
            GovernorDecision::SkipLocal(SkipReason::AuthFailed),
            GovernorDecision::SkipLocal(SkipReason::PreflightDenied),
            GovernorDecision::SkipLocal(SkipReason::ObservationOnly),
            GovernorDecision::ServeCache,
        ]
    );
}

#[test]
fn in_flight_owner_skips_without_debit() {
    // Arrange
    let config = cfg_with_ttl(0);
    let key = choice_key([0, 1]);
    let ledger = DebitLedger::empty();
    let req = base_req(config);
    // Act
    let decision = decide(&DecisionInputs {
        config: &config,
        is_push: true,
        is_duplicate: false,
        stable_ack: false,
        empty_candidates: false,
        debounced: false,
        preflight_authorized: true,
        auth_state: AuthorizationState::Authorized,
        owner_state: OwnerState::InFlight,
        request_key: &key,
        cached: None,
        ledger: &ledger,
        grant_req: &req,
    });
    // Assert
    assert_eq!(decision, GovernorDecision::SkipLocal(SkipReason::InFlight));
}

#[test]
fn cache_freshness_enforces_time_and_ttl_boundaries() {
    // Arrange
    let batch = CacheBatch {
        key: choice_key([0, 1]),
        created_ms: 100,
        ttl_ms: 10,
        observations: Vec::new(),
    };
    let cases = [
        (105, 0),
        (99, 10),
        (100, 10),
        (105, 10),
        (110, 10),
        (111, 10),
        (120, 10),
        (105, 5),
    ];

    // Act
    let fresh = cases.map(|(now, ttl)| cache_is_fresh(&batch, now, ttl));
    let stored_ttl_expired = cache_is_fresh(&CacheBatch { ttl_ms: 5, ..batch }, 105, 10);

    // Assert
    assert_eq!(
        fresh,
        [false, false, true, true, false, false, false, false]
    );
    assert!(!stored_ttl_expired);
}

#[test]
fn choice_validation_requires_in_range_group_members_and_sentinels() {
    // Arrange
    let key = choice_key([0, 1]);
    let first = obs(0, 6_000, 0, Some(1_000));
    let second = obs(1, 7_000, 1, Some(2_000));
    let cases = [
        [first.clone(), second.clone()],
        [obs(0, 6_000, 0, None), second.clone()],
        [obs(0, 6_000, 1, Some(1_000)), obs(1, 7_000, 0, Some(2_000))],
        [obs(0, 10_001, 0, Some(1_000)), second.clone()],
        [obs(0, 6_000, 0, Some(10_001)), second],
    ];

    // Act
    let valid = cases.map(|rows| batch_complete_and_valid(&rows, &key));

    // Assert
    assert_eq!(valid, [true, false, false, false, false]);
}

fn multi_member_key() -> AbstractCacheKey {
    let mut key = choice_key([0, 1]);
    key.authorized_request_bodies = vec!["g0".into()];
    key.choice_groups = vec![ChoiceGroup {
        id: 0,
        handles: vec![0, 1],
    }];
    key
}

fn shared_sentinel_cases() -> [[CachedObservation; 2]; 3] {
    [
        [obs(0, 8_000, 0, Some(5_000)), obs(1, 4_000, 0, Some(5_000))],
        [obs(0, 8_000, 0, Some(5_000)), obs(1, 4_000, 0, Some(4_500))],
        [obs(0, 8_000, 0, Some(5_000)), obs(1, 4_000, 0, None)],
    ]
}

#[test]
fn choice_cache_validation_requires_one_shared_sentinel() {
    // Arrange
    let key = multi_member_key();
    let cases = shared_sentinel_cases();

    // Act
    let valid = cases.map(|rows| batch_complete_and_valid(&rows, &key));

    // Assert
    assert_eq!(valid, [true, false, false]);
}

#[test]
fn choice_resolution_joins_a_shared_sentinel_to_the_group() {
    // Arrange
    let [uniform, conflicting, missing] = shared_sentinel_cases();

    // Act
    let resolved = resolve_observations("choice", &uniform);
    let conflicting_rejected = resolve_observations("choice", &conflicting).is_err();
    let missing_rejected = resolve_observations("choice", &missing).is_err();

    // Assert
    assert!(
        matches!(resolved, Ok(ScoredObservations::Choice(ref groups))
        if groups.len() == 1 && groups[0].none_bps == 5_000 && groups[0].candidates.len() == 2)
    );
    assert_eq!((conflicting_rejected, missing_rejected), (true, true));
}

#[test]
fn choice_margin_requires_strictly_exceeding_the_sentinel() {
    // Arrange
    let group = ChoiceGroupObservation {
        group_id: 0,
        none_bps: 5_000,
        candidates: Vec::new(),
    };
    let scores = [8_000, 5_000, 4_000];

    // Act
    let margins = scores.map(|score| group.passing_margin(score));

    // Assert
    assert_eq!(margins, [Some(3_000), None, None]);
}

#[test]
fn noul_resolution_requires_in_range_scores_without_a_sentinel() {
    // Arrange
    let cases = [
        [obs(0, 10_000, 0, None)],
        [obs(0, 10_001, 0, None)],
        [obs(0, 5_000, 0, Some(1_000))],
    ];

    // Act
    let [valid, over, sentinel] = cases.map(|rows| resolve_observations("noul", &rows));

    // Assert
    assert!(matches!(valid, Ok(ScoredObservations::Noul(ref rows))
        if rows.len() == 1 && rows[0].score_bps == 10_000));
    assert!(over.is_err());
    assert!(sentinel.is_err());
}

#[test]
fn choice_resolution_bounds_candidate_and_sentinel_bps() {
    // Arrange
    let cases = [
        [obs(0, 10_000, 0, Some(10_000))],
        [obs(0, 10_001, 0, Some(5_000))],
        [obs(0, 5_000, 0, Some(10_001))],
    ];

    // Act
    let [valid, score_over, sentinel_over] =
        cases.map(|rows| resolve_observations("choice", &rows));

    // Assert
    assert!(matches!(valid, Ok(ScoredObservations::Choice(ref groups))
        if groups.len() == 1 && groups[0].none_bps == 10_000 && groups[0].candidates[0].raw_bps == 10_000));
    assert!(score_over.is_err());
    assert!(sentinel_over.is_err());
}

#[test]
fn noul_cache_key_cannot_carry_groups_or_sentinel_observations() {
    // Arrange
    let mut key = choice_key([0, 1]);
    key.mode = "noul".into();
    key.ordered_candidates.truncate(1);
    key.authorized_request_bodies = vec!["n0".into()];
    key.choice_groups.clear();
    let mut with_groups = key.clone();
    with_groups.choice_groups = vec![ChoiceGroup {
        id: 0,
        handles: vec![0],
    }];
    let noul = [obs(0, 10_000, 0, None)];
    let with_sentinel = [obs(0, 5_000, 0, Some(1_000))];

    // Act
    let invalid_group = batch_complete_and_valid(&noul, &with_groups);
    let invalid_sentinel = batch_complete_and_valid(&with_sentinel, &key);
    let valid = batch_complete_and_valid(&noul, &key);

    // Assert
    assert_eq!(
        (invalid_group, invalid_sentinel, valid),
        (false, false, true)
    );
}

#[test]
fn stable_ack_accepts_russian_thank_you_and_rejects_question() {
    // Arrange
    let messages = [
        "\u{0441}\u{043f}\u{0430}\u{0441}\u{0438}\u{0431}\u{043e}!",
        "SQL?",
    ];

    // Act
    let recognized = messages.map(is_stable_ack);

    // Assert
    assert_eq!(recognized, [true, false]);
}
mod decisions;
