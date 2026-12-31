use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    BindingRecord, BindingStatus, DeliveryChannel, HarnessNamespace, PendingSlot, ScopeKey,
    SessionRef, SessionState, SkillKey, SuppressionDecision, SuppressionReason,
    should_suppress_reentry,
};

fn checkpoint(key: &SkillKey, binding: BindingRecord) -> Result<SessionState, DomainError> {
    let target = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/repo", "main"),
        "reentry",
    )?;
    let mut state = SessionState::new(target.with_generation(2))?;
    state.bindings.insert(key.slot_id(), binding);
    Ok(state)
}

macro_rules! delivered_case {
    ($name:ident, $version:literal, $generation:literal, $expected:expr) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let key = SkillKey::new("global", "rust", "v2");
            let state = checkpoint(
                &key,
                BindingRecord {
                    status: BindingStatus::Delivered,
                    delivered_via: Some(DeliveryChannel::Native),
                    delivered_at_ms: Some(1_000),
                    ..BindingRecord::fresh(SkillKey::new("global", "rust", $version), $generation)
                },
            )?;

            // Act
            let actual = should_suppress_reentry(&state, &key, 3, true);

            // Assert
            assert_eq!(actual, $expected);
            Ok(())
        }
    };
}

delivered_case!(
    delivery_for_exact_live_binding_suppresses_even_a_reask,
    "v2",
    2,
    SuppressionDecision::Suppress(SuppressionReason::AlreadyDelivered)
);
delivered_case!(
    delivery_from_old_generation_does_not_suppress,
    "v2",
    1,
    SuppressionDecision::Allow
);
delivered_case!(
    delivery_for_old_fingerprint_does_not_suppress,
    "v1",
    2,
    SuppressionDecision::Allow
);

#[test]
fn pending_delivery_suppresses_an_explicit_reask() -> Result<(), DomainError> {
    // Arrange
    let key = SkillKey::new("global", "rust", "v2");
    let slot = PendingSlot {
        invocation_id: 9,
        channel: DeliveryChannel::Mcp,
        version_hash: "v2".into(),
        generation: 2,
        expected_bytes: 120,
        expected_digest: "sha256:ok".into(),
        deadline_ms: 5_000,
        whole_file: true,
        tool_id: None,
    };
    let state = checkpoint(
        &key,
        BindingRecord {
            status: BindingStatus::LoadPending(slot),
            ..BindingRecord::fresh(key.clone(), 2)
        },
    )?;

    // Act
    let actual = should_suppress_reentry(&state, &key, 3, true);

    // Assert
    assert_eq!(
        actual,
        SuppressionDecision::Suppress(SuppressionReason::LoadPending)
    );
    Ok(())
}

#[test]
fn stale_recommendation_does_not_suppress_the_active_fingerprint() -> Result<(), DomainError> {
    // Arrange
    let key = SkillKey::new("global", "rust", "v2");
    let state = checkpoint(
        &key,
        BindingRecord {
            status: BindingStatus::Recommended,
            last_recommended_turn: Some(1),
            ..BindingRecord::fresh(SkillKey::new("global", "rust", "v1"), 2)
        },
    )?;

    // Act
    let actual = should_suppress_reentry(&state, &key, 2, false);

    // Assert
    assert_eq!(actual, SuppressionDecision::Allow);
    Ok(())
}

macro_rules! recommendation_case {
    ($name:ident, $armed:literal, $seq:literal, $reask:literal, $expected:expr) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let key = SkillKey::new("global", "rust", "v2");
            let state = checkpoint(
                &key,
                BindingRecord {
                    status: BindingStatus::Recommended,
                    reentry_armed: $armed,
                    last_recommended_turn: Some(1),
                    ..BindingRecord::fresh(key.clone(), 2)
                },
            )?;

            // Act
            let actual = should_suppress_reentry(&state, &key, $seq, $reask);

            // Assert
            assert_eq!(actual, $expected);
            Ok(())
        }
    };
}

const RECOMMENDED: SuppressionDecision =
    SuppressionDecision::Suppress(SuppressionReason::AlreadyRecommended);
recommendation_case!(
    explicit_reask_recommends_before_cooldown,
    false,
    2,
    true,
    SuppressionDecision::Allow
);
recommendation_case!(
    armed_reentry_is_allowed_on_cooldown_boundary,
    true,
    3,
    false,
    SuppressionDecision::Allow
);
recommendation_case!(
    armed_reentry_waits_until_cooldown_boundary,
    true,
    2,
    false,
    RECOMMENDED
);
recommendation_case!(
    expired_cooldown_does_not_bypass_reentry_arming,
    false,
    3,
    false,
    RECOMMENDED
);
