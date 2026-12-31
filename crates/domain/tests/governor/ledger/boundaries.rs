use skill_issue_domain::governor::{CommittedPermit, GrantRequest, UsageSnapshot};

use super::{
    DebitLedger, DomainError, InvocationConfig, InvocationProfile, OperationScope,
    ProjectInvocationOverride, SkipReason, base_req, default_cfg, limit,
};

#[test]
fn project_profile_override_can_equal_or_tighten_the_global_profile() {
    // Arrange
    let global = default_cfg();
    let profiles = [
        InvocationProfile::PullOnly,
        InvocationProfile::Adaptive,
        InvocationProfile::EveryTurn,
    ];

    // Act
    let overrides = profiles.map(|profile| {
        global.tighten_for_project(&ProjectInvocationOverride {
            profile: Some(profile),
            ..ProjectInvocationOverride::default()
        })
    });

    // Assert
    assert_eq!(
        overrides,
        [
            Ok(InvocationConfig {
                profile: InvocationProfile::PullOnly,
                ..global
            }),
            Ok(global),
            Err(DomainError::ConfigLoosening("profile")),
        ]
    );
}

#[test]
fn project_turn_budget_can_equal_or_lower_the_finite_global_cap() {
    // Arrange
    let global = default_cfg();
    let caps = [limit(5), limit(6), limit(7)];

    // Act
    let overrides = caps.map(|cap| {
        global.tighten_for_project(&ProjectInvocationOverride {
            max_posts_per_turn: Some(cap),
            ..ProjectInvocationOverride::default()
        })
    });

    // Assert
    assert_eq!(
        overrides,
        [
            Ok(InvocationConfig {
                max_posts_per_turn: limit(5),
                ..global
            }),
            Ok(global),
            Err(DomainError::ConfigLoosening("max_posts_per_turn")),
        ]
    );
}

#[test]
fn project_debounce_cannot_shorten_the_global_duration() {
    // Arrange
    let global = default_cfg();
    let bounds = [1_499, 1_500, 1_501];

    // Act
    let overrides = bounds.map(|debounce_ms| {
        global.tighten_for_project(&ProjectInvocationOverride {
            debounce_ms: Some(debounce_ms),
            ..ProjectInvocationOverride::default()
        })
    });

    // Assert
    assert_eq!(
        overrides,
        [
            Err(DomainError::ConfigLoosening("debounce_ms")),
            Ok(global),
            Ok(InvocationConfig {
                debounce_ms: 1_501,
                ..global
            }),
        ]
    );
}

#[test]
fn project_cache_ttl_cannot_exceed_the_global_duration() {
    // Arrange
    let global = default_cfg();
    let bounds = [299_999, 300_000, 300_001];

    // Act
    let overrides = bounds.map(|cache_ttl_ms| {
        global.tighten_for_project(&ProjectInvocationOverride {
            cache_ttl_ms: Some(cache_ttl_ms),
            ..ProjectInvocationOverride::default()
        })
    });

    // Assert
    assert_eq!(
        overrides,
        [
            Ok(InvocationConfig {
                cache_ttl_ms: 299_999,
                ..global
            }),
            Ok(global),
            Err(DomainError::ConfigLoosening("cache_ttl_ms")),
        ]
    );
}

fn prompt(session: &str, turn_seq: u64) -> OperationScope {
    OperationScope::PromptTurn {
        session_id: session.into(),
        turn_seq,
    }
}

fn bound(session: &str, turn_seq: Option<u64>) -> OperationScope {
    OperationScope::BoundSearch {
        session_id: session.into(),
        operation_id: "load".into(),
        turn_seq,
    }
}

fn ledger_with(scope: OperationScope, charged_ms: u64) -> DebitLedger {
    DebitLedger {
        permits: vec![CommittedPermit {
            id: 1,
            scope,
            charged_ms,
            consumed: true,
        }],
        next_permit_id: 2,
        last_clock_ms: charged_ms,
    }
}

#[test]
fn bound_search_and_prompt_share_debit_only_for_the_same_verified_session_and_turn() {
    // Arrange
    let stored = ledger_with(prompt("s1", 2), 10);
    let cases = [
        prompt("s1", 2),
        prompt("s1", 3),
        prompt("s2", 2),
        bound("s1", Some(2)),
        bound("s1", Some(3)),
        bound("s2", Some(2)),
        bound("s1", None),
    ];

    // Act
    let charged = cases.map(|scope| stored.usage_at(&scope, 10).turn_or_op);

    // Assert
    assert_eq!(charged, [1, 0, 0, 1, 0, 0, 0]);
}

#[test]
fn a_bound_search_debit_counts_against_its_originating_prompt_turn() {
    // Arrange
    let ledger = ledger_with(bound("s1", Some(2)), 10);
    let scope = prompt("s1", 2);

    // Act
    let usage = ledger.usage_at(&scope, 10);

    // Assert
    assert_eq!(
        usage,
        UsageSnapshot {
            turn_or_op: 1,
            session: 1,
            minute: 1
        }
    );
}

#[test]
fn rolling_budget_counts_charges_between_inclusive_start_and_exclusive_expiry() {
    // Arrange
    let scope = prompt("s1", 2);
    let ledger = ledger_with(scope.clone(), 100);

    // Act
    let usage = [99, 100, 60_099, 60_100].map(|now| ledger.usage_at(&scope, now).minute);

    // Assert
    assert_eq!(usage, [0, 1, 1, 0]);
}

#[test]
fn doctor_probe_owns_exactly_one_permit_even_when_turn_limit_allows_more() -> Result<(), SkipReason>
{
    // Arrange
    let req = GrantRequest {
        scope: OperationScope::DoctorProbe {
            operation_id: "probe-1".into(),
        },
        ..base_req(10_000, 0, 20_000)
    };
    let (ledger, _) = DebitLedger::empty().grant_permit(&req)?;

    // Act
    let result = ledger.grant_permit(&req);

    // Assert
    assert_eq!(result, Err(SkipReason::Budget));
    Ok(())
}
