use std::num::NonZeroU32;

use skill_issue_domain::governor::{
    AbstractCacheKey, AuthorizationState, CacheBatch, CachedObservation, ChoiceGroup, DebitLedger,
    DecisionInputs, GovernorDecision, GrantRequest, InvocationConfig, InvocationProfile,
    OperationScope, OrderedCandidateKey, OwnerState, PostLimit, SkipReason,
    batch_complete_and_valid, cache_is_fresh, decide, is_stable_ack,
};

fn cfg_with_ttl(cache_ttl_ms: u64) -> InvocationConfig {
    InvocationConfig {
        profile: InvocationProfile::Adaptive,
        max_posts_per_turn: NonZeroU32::new(6).map_or(PostLimit::Unlimited, PostLimit::AtMost),
        max_posts_per_minute: NonZeroU32::new(12).map_or(PostLimit::Unlimited, PostLimit::AtMost),
        max_posts_per_session: NonZeroU32::new(60).map_or(PostLimit::Unlimited, PostLimit::AtMost),
        debounce_ms: 1_500,
        cache_ttl_ms,
    }
}

fn choice_key(group_ids: [u32; 2]) -> AbstractCacheKey {
    AbstractCacheKey {
        schema_version: 1,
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

#[test]
fn choice_group_ids_must_match_ordered_sequence() {
    // Arrange
    let reversed_key = choice_key([1, 0]);
    let obs = [
        CachedObservation {
            handle: 0,
            score_bps: 6_000,
            group_id: 0,
            none_bps: Some(1_000),
        },
        CachedObservation {
            handle: 1,
            score_bps: 6_000,
            group_id: 1,
            none_bps: Some(1_000),
        },
    ];

    // Act
    let valid = batch_complete_and_valid(&obs, &reversed_key);

    // Assert
    assert!(!valid);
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
        observations: vec![
            CachedObservation {
                handle: 0,
                score_bps: 6_000,
                group_id: 0,
                none_bps: Some(1_000),
            },
            CachedObservation {
                handle: 1,
                score_bps: 6_000,
                group_id: 1,
                none_bps: Some(1_000),
            },
        ],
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
fn auth_denied_blocks_before_cache_hit() {
    // Arrange
    let config = cfg_with_ttl(60_000);

    // Act
    let result = decide_with_fresh_cache(config, AuthorizationState::AuthDenied, true);

    // Assert
    assert_eq!(result, GovernorDecision::SkipLocal(SkipReason::AuthFailed));
}

#[test]
fn preflight_denial_blocks_before_cache_hit() {
    // Arrange
    let config = cfg_with_ttl(60_000);

    // Act
    let result = decide_with_fresh_cache(config, AuthorizationState::Authorized, false);

    // Assert
    assert_eq!(
        result,
        GovernorDecision::SkipLocal(SkipReason::PreflightDenied)
    );
}

#[test]
fn pull_only_profile_reports_observation_only_on_push() {
    // Arrange
    let config = InvocationConfig {
        profile: InvocationProfile::PullOnly,
        ..cfg_with_ttl(60_000)
    };

    // Act
    let result = decide_with_fresh_cache(config, AuthorizationState::Authorized, true);

    // Assert
    assert_eq!(
        result,
        GovernorDecision::SkipLocal(SkipReason::ObservationOnly)
    );
}

#[test]
fn authorized_adaptive_request_receives_the_fresh_cache_entry() {
    // Arrange
    let config = cfg_with_ttl(60_000);

    // Act
    let result = decide_with_fresh_cache(config, AuthorizationState::Authorized, true);

    // Assert
    assert_eq!(result, GovernorDecision::ServeCache);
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
fn zero_effective_cache_ttl_disables_cache_freshness() {
    // Arrange
    let batch = CacheBatch {
        key: choice_key([0, 1]),
        created_ms: 1_999,
        ttl_ms: 60_000,
        observations: Vec::new(),
    };

    // Act
    let fresh = cache_is_fresh(&batch, 2_000, 0);

    // Assert
    assert!(!fresh);
}

#[test]
fn stable_ack_accepts_russian_thank_you_and_rejects_question() {
    // Arrange / Act
    let ru = is_stable_ack("\u{0441}\u{043f}\u{0430}\u{0441}\u{0438}\u{0431}\u{043e}!");
    let question = is_stable_ack("SQL?");

    // Assert
    assert!(ru);
    assert!(!question);
}
