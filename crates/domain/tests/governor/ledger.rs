use std::num::NonZeroU32;

use skill_issue_domain::DomainError;
use skill_issue_domain::governor::{
    DebitLedger, GrantRequest, InvocationConfig, InvocationProfile, OperationScope, PostLimit,
    ProjectInvocationOverride, SkipReason, worst_case_posts,
};

fn finite(n: u32) -> PostLimit {
    match NonZeroU32::new(n) {
        Some(nz) => PostLimit::AtMost(nz),
        None => PostLimit::Unlimited,
    }
}

fn default_cfg() -> InvocationConfig {
    InvocationConfig {
        profile: InvocationProfile::Adaptive,
        max_posts_per_turn: finite(6),
        max_posts_per_minute: finite(12),
        max_posts_per_session: finite(60),
        debounce_ms: 1_500,
        cache_ttl_ms: 300_000,
    }
}

fn base_req(now_ms: u64, retry_until_ms: u64, deadline_ms: u64) -> GrantRequest {
    GrantRequest {
        scope: OperationScope::PromptTurn {
            session_id: "s1".to_string(),
            turn_seq: 1,
        },
        now_ms,
        retry_until_ms,
        breaker_allowed: true,
        deadline_ms,
        durable_available: true,
        config: default_cfg(),
    }
}

#[test]
fn embargo_denies_one_ms_before_retry_until() {
    // Arrange
    let ledger = DebitLedger::empty();
    let req = base_req(9_999, 10_000, 20_000);

    // Act
    let result = ledger.grant_permit(&req);

    // Assert
    assert_eq!(result, Err(SkipReason::RetryAfter));
}

#[test]
fn embargo_admits_at_exact_retry_until_boundary() {
    // Arrange
    let ledger = DebitLedger::empty();
    let req = base_req(10_000, 10_000, 20_000);

    // Act
    let result = ledger.grant_permit(&req);

    // Assert
    assert!(result.is_ok());
}

#[test]
fn deadline_admits_at_exact_deadline_boundary() {
    // Arrange
    let ledger = DebitLedger::empty();
    let req = base_req(20_000, 0, 20_000);

    // Act
    let result = ledger.grant_permit(&req);

    // Assert
    assert!(result.is_ok());
}

#[test]
fn deadline_denies_one_ms_after_deadline() {
    // Arrange
    let ledger = DebitLedger::empty();
    let req = base_req(20_001, 0, 20_000);

    // Act
    let result = ledger.grant_permit(&req);

    // Assert
    assert_eq!(result, Err(SkipReason::DeadlineExpired));
}

#[test]
fn consume_permit_rejects_double_spend() -> Result<(), &'static str> {
    // Arrange
    let ledger = DebitLedger::empty();
    let req = base_req(10_000, 0, 20_000);
    let (granted, permit) = ledger
        .grant_permit(&req)
        .map_err(|_| "initial grant failed")?;
    let (after_first, first) = granted
        .consume_permit(permit.id)
        .ok_or("first consume failed")?;

    // Act
    let second = after_first.consume_permit(permit.id);

    // Assert
    assert_eq!(first.id, permit.id);
    assert!(first.consumed);
    assert_eq!(second, None);
    Ok(())
}

#[test]
fn online_eval_run_cap_is_shared_across_cases() -> Result<(), SkipReason> {
    // Arrange
    let mut req = base_req(10_000, 0, 20_000);
    req.config.max_posts_per_session = finite(1);
    req.scope = OperationScope::OnlineEval {
        run_id: "run".into(),
        case_id: "first".into(),
    };
    let (ledger, _) = DebitLedger::empty().grant_permit(&req)?;
    req.scope = OperationScope::OnlineEval {
        run_id: "run".into(),
        case_id: "second".into(),
    };

    // Act
    let result = ledger.grant_permit(&req);

    // Assert
    assert_eq!(result, Err(SkipReason::Budget));
    Ok(())
}

#[test]
fn project_override_rejects_unlimited_even_when_global_is_unlimited() {
    // Arrange
    let global = InvocationConfig {
        max_posts_per_minute: PostLimit::Unlimited,
        ..default_cfg()
    };
    let proj = ProjectInvocationOverride {
        max_posts_per_minute: Some(PostLimit::Unlimited),
        ..ProjectInvocationOverride::default()
    };

    // Act
    let result = global.tighten_for_project(&proj);

    // Assert
    assert_eq!(
        result,
        Err(DomainError::ConfigLoosening("max_posts_per_minute"))
    );
}

#[test]
fn project_override_inherits_omitted_fields() {
    // Arrange
    let global = default_cfg();
    let proj = ProjectInvocationOverride {
        debounce_ms: Some(2_000),
        ..ProjectInvocationOverride::default()
    };

    // Act
    let merged = global.tighten_for_project(&proj);

    // Assert
    assert_eq!(
        merged,
        Ok(InvocationConfig {
            debounce_ms: 2_000,
            ..global
        })
    );
}

#[test]
fn worst_case_posts_matches_chunk_formula() {
    // Arrange / Act
    let for_64 = worst_case_posts(64);
    let for_128 = worst_case_posts(128);

    // Assert
    assert_eq!(for_64, 6);
    assert_eq!(for_128, 11);
}
