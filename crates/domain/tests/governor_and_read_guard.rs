//! Formal-correspondence tests for `governor`, `read_guard`, and `touch_set` (`THM-GOV-*`, `THM-RG-*`).

use std::num::NonZeroU32;

use skill_issue_domain::DomainError;
use skill_issue_domain::governor::{
    AbstractCacheKey, AdmissionInput, CacheBatch, CachedObservation, ChoiceGroup, DecisionInputs,
    GovernorDecision, InvocationConfig, InvocationProfile, MAX_SCAN_BYTES, MAX_TOKENS,
    NativeOrigin, NativePromotionInput, NativePromotionOutcome, OrderedCandidateKey, PostLimit,
    ReadClass, ReadFileFacts, SkipReason, TouchFocus, TouchSet, UsageSnapshot, Visibility,
    batch_complete_and_valid, cache_is_fresh, classify_read_file, classify_shell_command,
    consume_snapshot, debit_one, decide, domain_tags_for_mask, evaluate_native_promotion,
    fork_focus, invalidate_focus, is_stable_ack, map_workspace_path, observe_touch,
    worst_case_posts,
};

fn finite_limit(n: u32) -> PostLimit {
    match NonZeroU32::new(n) {
        Some(nz) => PostLimit::AtMost(nz),
        None => PostLimit::Unlimited,
    }
}

fn default_cfg() -> InvocationConfig {
    InvocationConfig {
        profile: InvocationProfile::Adaptive,
        max_posts_per_turn: finite_limit(6),
        max_posts_per_minute: finite_limit(12),
        max_posts_per_session: finite_limit(60),
        debounce_ms: 1_500,
        cache_ttl_ms: 300_000,
    }
}

fn base_admission() -> AdmissionInput {
    AdmissionInput {
        used: UsageSnapshot {
            turn: 1,
            session: 5,
            minute: 2,
        },
        now_ms: 10_000,
        retry_until_ms: 0,
        breaker_allowed: true,
        deadline_ms: 20_000,
        durable_available: true,
    }
}

fn base_key() -> AbstractCacheKey {
    AbstractCacheKey {
        schema_version: 1,
        endpoint_key: "ep-1".to_string(),
        model_pin: "model-a".to_string(),
        policy_revision: 1,
        scope_digest: "scope-1".to_string(),
        catalog_fingerprint: "fp-1".to_string(),
        mode: "noul".to_string(),
        template_revision: 1,
        rendered_state: "state".to_string(),
        ordered_candidates: vec![OrderedCandidateKey {
            handle: 0,
            scope_root_id: "global".to_string(),
            skill_id: "rust".to_string(),
            fingerprint: "fp-r".to_string(),
            approved_prompt: "prompt".to_string(),
        }],
        authorized_request_bodies: vec!["body-0".to_string()],
        choice_groups: Vec::new(),
    }
}

fn base_promo<'a>() -> NativePromotionInput<'a> {
    NativePromotionInput {
        syntax: ReadClass::FullReadCandidate("/root/skill/SKILL.md"),
        origin: NativeOrigin::Unsolicited,
        pending_origin_retained: false,
        pending_slot_matches: false,
        canonical_path: "/root/skill/SKILL.md",
        expected_path: "/root/skill/SKILL.md",
        file_handle: 42,
        expected_handle: 42,
        root_id: "global",
        expected_root_id: "global",
        catalog_version: "rev-1",
        expected_catalog_version: "rev-1",
        utf8_bytes: 120,
        expected_utf8_bytes: 120,
        digest: "sha256:ok",
        expected_digest: "sha256:ok",
        visible: Visibility::Complete,
        generation_matches: true,
        tool_id: "tool-9",
    }
}

#[test]
fn debit_one_adds_one_and_rejects_hard_gates() {
    let cfg = default_cfg();
    let ok = base_admission();
    let mut backoff = ok;
    backoff.retry_until_ms = 10_001;
    let mut expired = ok;
    expired.now_ms = 20_001;
    let mut no_db = ok;
    no_db.durable_available = false;
    let mut overage = ok;
    overage.used.turn = 6;

    assert_eq!(
        debit_one(&ok, &cfg),
        Ok(UsageSnapshot {
            turn: 2,
            session: 6,
            minute: 3
        })
    );
    assert_eq!(debit_one(&backoff, &cfg), Err(SkipReason::RetryAfter));
    assert_eq!(debit_one(&expired, &cfg), Err(SkipReason::DeadlineExpired));
    assert_eq!(debit_one(&no_db, &cfg), Err(SkipReason::DurableUnavailable));
    assert_eq!(debit_one(&overage, &cfg), Err(SkipReason::Budget));
    assert_eq!(worst_case_posts(64), 6);
    assert_eq!(worst_case_posts(128), 11);
}

#[test]
fn project_config_allows_tightening_and_rejects_loosening() {
    let global = default_cfg();
    let tighter = InvocationConfig {
        profile: InvocationProfile::PullOnly,
        max_posts_per_turn: finite_limit(2),
        debounce_ms: 2_000,
        cache_ttl_ms: 60_000,
        ..global
    };
    let looser_profile = InvocationConfig {
        profile: InvocationProfile::EveryTurn,
        ..global
    };
    let looser_cap = InvocationConfig {
        max_posts_per_minute: PostLimit::Unlimited,
        ..global
    };

    assert_eq!(global.tighten_for_project(&tighter), Ok(tighter));
    assert_eq!(
        global.tighten_for_project(&looser_profile),
        Err(DomainError::ConfigLoosening("profile"))
    );
    assert_eq!(
        global.tighten_for_project(&looser_cap),
        Err(DomainError::ConfigLoosening("max_posts_per_minute"))
    );
}

#[test]
fn cache_freshness_is_strict_and_choice_sentinel_checks_exact_coverage() {
    let mut choice_key = base_key();
    choice_key.mode = "choice".to_string();
    choice_key.choice_groups = vec![ChoiceGroup {
        id: 0,
        handles: vec![0],
    }];
    let valid_batch = CacheBatch {
        key: choice_key.clone(),
        created_ms: 1_000,
        ttl_ms: 5_000,
        observations: vec![CachedObservation {
            handle: 0,
            score_bps: 7_000,
            group_id: 0,
            none_bps: Some(1_000),
        }],
    };
    let extra_group_obs = vec![CachedObservation {
        handle: 0,
        score_bps: 7_000,
        group_id: 99,
        none_bps: Some(1_000),
    }];
    let dup_sentinel_obs = vec![
        CachedObservation {
            handle: 0,
            score_bps: 7_000,
            group_id: 0,
            none_bps: Some(1_000),
        },
        CachedObservation {
            handle: 0,
            score_bps: 6_000,
            group_id: 0,
            none_bps: Some(1_000),
        },
    ];

    assert!(cache_is_fresh(&valid_batch, 5_999));
    assert!(!cache_is_fresh(&valid_batch, 6_000));
    assert!(batch_complete_and_valid(
        &valid_batch.observations,
        &choice_key
    ));
    assert!(!batch_complete_and_valid(&extra_group_obs, &choice_key));
    assert!(!batch_complete_and_valid(&dup_sentinel_obs, &choice_key));
}

#[test]
fn cache_key_mismatch_misses_and_stable_ack_rejects_questions() {
    let cfg = default_cfg();
    let req_key = base_key();
    let mut wrong_key = base_key();
    wrong_key.scope_digest = "scope-2".to_string();
    let batch = CacheBatch {
        key: wrong_key,
        created_ms: 9_000,
        ttl_ms: 5_000,
        observations: vec![CachedObservation {
            handle: 0,
            score_bps: 5_000,
            group_id: 0,
            none_bps: None,
        }],
    };
    let decision = decide(&DecisionInputs {
        config: &cfg,
        is_push: true,
        is_duplicate: false,
        stable_ack: false,
        empty_candidates: false,
        debounced: false,
        preflight_authorized: true,
        request_key: &req_key,
        cached: Some(&batch),
        admission: &base_admission(),
    });

    assert_eq!(decision, GovernorDecision::CallScorer);
    assert!(is_stable_ack("ok."));
    assert!(is_stable_ack(
        "\u{0441}\u{043f}\u{0430}\u{0441}\u{0438}\u{0431}\u{043e}!"
    ));
    assert!(!is_stable_ack("SQL?"));
    assert!(!is_stable_ack("ok check src/lib.rs"));
}

#[test]
fn read_guard_classifies_shell_bounds_quotes_and_filters() {
    let oversized = "a".repeat(MAX_SCAN_BYTES + 1);
    let too_many_tokens = "x ".repeat(MAX_TOKENS + 1);

    assert_eq!(
        classify_shell_command("cat \"a|b.md\"", Some(true), Visibility::Complete),
        ReadClass::FullReadCandidate("a|b.md")
    );
    assert_eq!(
        classify_shell_command("cat -- -weird.md", Some(true), Visibility::Complete),
        ReadClass::FullReadCandidate("-weird.md")
    );
    assert_eq!(
        classify_shell_command("cat -n SKILL.md", Some(true), Visibility::Complete),
        ReadClass::PartialOrFilteredRead("cat")
    );
    assert_eq!(
        classify_shell_command("cat f | head", Some(true), Visibility::Complete),
        ReadClass::PartialOrFilteredRead("cat")
    );
    assert_eq!(
        classify_shell_command("rg foo SKILL.md", Some(true), Visibility::Complete),
        ReadClass::PartialOrFilteredRead("rg")
    );
    assert_eq!(
        classify_shell_command("cat \"unterminated", Some(true), Visibility::Complete),
        ReadClass::UnverifiableRead
    );
    assert_eq!(
        classify_shell_command(&oversized, Some(true), Visibility::Complete),
        ReadClass::UnverifiableRead
    );
    assert_eq!(
        classify_shell_command(&too_many_tokens, Some(true), Visibility::Complete),
        ReadClass::UnverifiableRead
    );
    assert_eq!(
        classify_read_file(ReadFileFacts {
            path: "/a/SKILL.md",
            success: Some(true),
            visible: Visibility::Complete,
            has_range: true,
            has_filter: false,
        }),
        ReadClass::PartialOrFilteredRead("/a/SKILL.md")
    );
}

#[test]
fn native_promotion_rejects_alias_and_late_pending_receipt() {
    let ok = base_promo();
    let mut alias = base_promo();
    alias.canonical_path = "/root/skill/README.md";
    let mut late_pending = base_promo();
    late_pending.origin = NativeOrigin::Unsolicited;
    late_pending.pending_origin_retained = true;

    assert_eq!(
        evaluate_native_promotion(&ok),
        NativePromotionOutcome::PromoteUnsolicited
    );
    assert_eq!(
        evaluate_native_promotion(&alias),
        NativePromotionOutcome::Reject
    );
    assert_eq!(
        evaluate_native_promotion(&late_pending),
        NativePromotionOutcome::Reject
    );
}

#[test]
fn touch_set_partial_clear_preserves_concurrent_bit_and_fences_revision() {
    let rust = map_workspace_path("src/main.rs");
    let sql = map_workspace_path("migrations/001.sql");
    let ignored_md = map_workspace_path("README.md");
    let ignored_skill = map_workspace_path(".agents/skills/rust/SKILL.md");

    let f1 = observe_touch(TouchFocus::empty(0), rust, 1_000);
    let snapshot_p = f1.pending.strong;
    let f2 = observe_touch(f1, sql, 2_000);
    let consumed = consume_snapshot(f2, snapshot_p, 0, f1.expires_ms, false);
    let stale_rev = consume_snapshot(f2, snapshot_p, 99, f1.expires_ms, false);
    let invalid = invalidate_focus(consumed);
    let child = fork_focus(consumed);

    assert_eq!(ignored_md, TouchSet::EMPTY);
    assert_eq!(ignored_skill, TouchSet::EMPTY);
    assert_eq!(consumed.pending.strong, sql.strong);
    assert_eq!(consumed.covered, rust.strong);
    assert_eq!(stale_rev.pending.strong, f2.pending.strong);
    assert_eq!(invalid.revision, 1);
    assert_eq!(invalid.pending, TouchSet::EMPTY);
    assert_eq!(child, TouchFocus::empty(0));
    assert_eq!(domain_tags_for_mask(rust.strong), vec!["rust"]);
}
