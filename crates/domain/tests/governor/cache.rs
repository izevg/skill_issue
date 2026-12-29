use std::num::NonZeroU32;

use skill_issue_domain::governor::{
    AbstractCacheKey, AuthorizationState, CacheBatch, CachedObservation, ChoiceGroup, DebitLedger,
    DecisionInputs, GovernorDecision, GrantRequest, InvocationConfig, InvocationProfile,
    OperationScope, OrderedCandidateKey, OwnerState, PostLimit, ScoredObservations, SkipReason,
    batch_complete_and_valid, cache_is_fresh, decide, is_stable_ack, resolve_observations,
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
    let valid = batch_complete_and_valid(
        &[obs(0, 6_000, 0, Some(1_000)), obs(1, 6_000, 1, Some(1_000))],
        &choice_key([1, 0]),
    );
    assert!(!valid);
}

#[test]
fn auth_and_preflight_and_profile_gate_cache_hits() {
    let config = cfg_with_ttl(60_000);
    assert_eq!(
        decide_with_fresh_cache(config, AuthorizationState::AuthDenied, true),
        GovernorDecision::SkipLocal(SkipReason::AuthFailed)
    );
    assert_eq!(
        decide_with_fresh_cache(config, AuthorizationState::Authorized, false),
        GovernorDecision::SkipLocal(SkipReason::PreflightDenied)
    );
    assert_eq!(
        decide_with_fresh_cache(
            InvocationConfig {
                profile: InvocationProfile::PullOnly,
                ..config
            },
            AuthorizationState::Authorized,
            true
        ),
        GovernorDecision::SkipLocal(SkipReason::ObservationOnly)
    );
    assert_eq!(
        decide_with_fresh_cache(config, AuthorizationState::Authorized, true),
        GovernorDecision::ServeCache
    );
}

#[test]
fn in_flight_owner_skips_without_debit() {
    let config = cfg_with_ttl(0);
    let key = choice_key([0, 1]);
    let ledger = DebitLedger::empty();
    let req = base_req(config);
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
    assert_eq!(decision, GovernorDecision::SkipLocal(SkipReason::InFlight));
}

#[test]
fn cache_freshness_enforces_all_time_and_ttl_boundaries() {
    let batch = CacheBatch {
        key: choice_key([0, 1]),
        created_ms: 100,
        ttl_ms: 10,
        observations: Vec::new(),
    };
    assert!(!cache_is_fresh(&batch, 105, 0));
    assert!(!cache_is_fresh(&batch, 99, 10));
    assert!(cache_is_fresh(&batch, 100, 10));
    assert!(cache_is_fresh(&batch, 105, 10));
    assert!(!cache_is_fresh(&batch, 110, 10));
    assert!(!cache_is_fresh(&batch, 111, 10));
    assert!(!cache_is_fresh(&batch, 120, 10));
    assert!(!cache_is_fresh(&batch, 105, 5));
    assert!(!cache_is_fresh(&CacheBatch { ttl_ms: 5, ..batch }, 105, 10));
}

#[test]
fn choice_validation_enforces_sentinel_uniformity_bounds_and_group_membership() {
    let key = choice_key([0, 1]);
    assert!(batch_complete_and_valid(
        &[obs(0, 6_000, 0, Some(1_000)), obs(1, 7_000, 1, Some(2_000))],
        &key
    ));
    assert!(!batch_complete_and_valid(
        &[obs(0, 6_000, 0, None), obs(1, 7_000, 1, Some(2_000))],
        &key
    ));
    assert!(!batch_complete_and_valid(
        &[obs(0, 6_000, 1, Some(1_000)), obs(1, 7_000, 0, Some(2_000))],
        &key
    ));
    assert!(!batch_complete_and_valid(
        &[
            obs(0, 10_001, 0, Some(1_000)),
            obs(1, 7_000, 1, Some(2_000))
        ],
        &key
    ));
    assert!(!batch_complete_and_valid(
        &[
            obs(0, 6_000, 0, Some(10_001)),
            obs(1, 7_000, 1, Some(2_000))
        ],
        &key
    ));
}

#[test]
fn choice_group_joins_one_sentinel_to_every_member_and_rejects_mismatches() {
    let mut multi_key = choice_key([0, 1]);
    multi_key.authorized_request_bodies = vec!["g0".into()];
    multi_key.choice_groups = vec![ChoiceGroup {
        id: 0,
        handles: vec![0, 1],
    }];
    let uniform = [obs(0, 8_000, 0, Some(5_000)), obs(1, 4_000, 0, Some(5_000))];
    let conflicting = [obs(0, 8_000, 0, Some(5_000)), obs(1, 4_000, 0, Some(4_500))];
    let missing_second = [obs(0, 8_000, 0, Some(5_000)), obs(1, 4_000, 0, None)];

    assert!(batch_complete_and_valid(&uniform, &multi_key));
    assert!(!batch_complete_and_valid(&conflicting, &multi_key));
    assert!(!batch_complete_and_valid(&missing_second, &multi_key));

    let resolved = resolve_observations("choice", &uniform);
    assert!(matches!(resolved, Ok(ScoredObservations::Choice(ref g))
        if g.len() == 1
        && g[0].none_bps == 5_000
        && g[0].passing_margin(8_000) == Some(3_000)
        && g[0].passing_margin(5_000).is_none()
        && g[0].passing_margin(4_000).is_none()));
    assert!(resolve_observations("choice", &conflicting).is_err());
    assert!(resolve_observations("choice", &missing_second).is_err());
}

#[test]
fn resolve_observations_and_noul_batch_enforce_exact_bps_and_mode_boundaries() {
    let noul_exact = [obs(0, 10_000, 0, None)];
    let noul_over = [obs(0, 10_001, 0, None)];
    let noul_with_sentinel = [obs(0, 5_000, 0, Some(1_000))];
    let choice_exact = [obs(0, 10_000, 0, Some(10_000))];
    let choice_score_over = [obs(0, 10_001, 0, Some(5_000))];
    let choice_sentinel_over = [obs(0, 5_000, 0, Some(10_001))];

    let mut noul_key = choice_key([0, 1]);
    noul_key.mode = "noul".to_string();
    noul_key.ordered_candidates.truncate(1);
    noul_key.authorized_request_bodies = vec!["n0".to_string()];
    noul_key.choice_groups.clear();
    let mut noul_with_groups = noul_key.clone();
    noul_with_groups.choice_groups = vec![ChoiceGroup {
        id: 0,
        handles: vec![0],
    }];

    assert!(matches!(
        resolve_observations("noul", &noul_exact),
        Ok(ScoredObservations::Noul(ref rows)) if rows.len() == 1 && rows[0].score_bps == 10_000
    ));
    assert!(resolve_observations("noul", &noul_over).is_err());
    assert!(resolve_observations("noul", &noul_with_sentinel).is_err());
    assert!(matches!(
        resolve_observations("choice", &choice_exact),
        Ok(ScoredObservations::Choice(ref groups))
            if groups.len() == 1
            && groups[0].none_bps == 10_000
            && groups[0].candidates[0].raw_bps == 10_000
    ));
    assert!(resolve_observations("choice", &choice_score_over).is_err());
    assert!(resolve_observations("choice", &choice_sentinel_over).is_err());
    assert!(batch_complete_and_valid(&noul_exact, &noul_key));
    assert!(!batch_complete_and_valid(&noul_exact, &noul_with_groups));
    assert!(!batch_complete_and_valid(&noul_with_sentinel, &noul_key));
}

#[test]
fn stable_ack_accepts_russian_thank_you_and_rejects_question() {
    assert!(is_stable_ack(
        "\u{0441}\u{043f}\u{0430}\u{0441}\u{0438}\u{0431}\u{043e}!"
    ));
    assert!(!is_stable_ack("SQL?"));
}
