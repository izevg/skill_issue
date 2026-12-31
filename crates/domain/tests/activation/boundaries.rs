use skill_issue_domain::DomainError;
use skill_issue_domain::activation::{
    ActivationStatus, Candidate, PackReason, PolicyParams, ScoreProvenance, Tier,
    classify_with_hysteresis, evaluate_push, partition_and_pack, render_full_frame,
    resolve_shadowing_winners,
};

use super::policy::cand;

macro_rules! threshold_case {
    ($name:ident, $params:expr, $valid:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let params = $params;

            // Act
            let actual = params.validate();

            // Assert
            assert_eq!(actual.is_ok(), $valid, "{actual:?}");
        }
    };
}

threshold_case!(
    thresholds_allow_equal_entry_and_exit_at_maximum,
    PolicyParams {
        req_exit_bps: 10_000,
        req_enter_bps: 10_000,
        opt_exit_bps: 10_000,
        opt_enter_bps: 10_000,
        ..PolicyParams::default()
    },
    true
);
threshold_case!(
    required_exit_must_not_exceed_entry,
    PolicyParams {
        req_exit_bps: 6_501,
        ..PolicyParams::default()
    },
    false
);
threshold_case!(
    optional_exit_must_not_exceed_entry,
    PolicyParams {
        opt_exit_bps: 3_501,
        ..PolicyParams::default()
    },
    false
);
threshold_case!(
    optional_entry_must_not_exceed_required_entry,
    PolicyParams {
        opt_enter_bps: 6_501,
        ..PolicyParams::default()
    },
    false
);
threshold_case!(
    optional_exit_must_not_exceed_required_exit,
    PolicyParams {
        opt_exit_bps: 5_001,
        opt_enter_bps: 5_002,
        ..PolicyParams::default()
    },
    false
);

#[test]
fn default_thresholds_are_valid() {
    // Arrange
    let params = PolicyParams::default();

    // Act
    let actual = params.validate();

    // Assert
    assert_eq!(actual, Ok::<_, DomainError>(()));
}

macro_rules! hysteresis_case {
    ($name:ident, $prior:ident, $score:literal, $reset:literal, $expected:ident) => {
        #[test]
        fn $name() {
            // Arrange
            let params = PolicyParams::default();

            // Act
            let actual = classify_with_hysteresis(params, Tier::$prior, $score, $reset, false);

            // Assert
            assert_eq!(actual, Tier::$expected);
        }
    };
}

hysteresis_case!(
    reset_requires_required_entry_again,
    Required,
    5_000,
    true,
    Optional
);
hysteresis_case!(
    reset_requires_optional_entry_again,
    Optional,
    2_500,
    true,
    None
);
hysteresis_case!(
    optional_holds_at_exit_without_reset,
    Optional,
    2_500,
    false,
    Optional
);
hysteresis_case!(
    new_candidate_must_meet_optional_entry,
    None,
    2_500,
    false,
    None
);

macro_rules! choice_gate {
    ($name:ident, $raw:literal, $expected:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let candidate = Candidate {
                raw_bps: $raw,
                score_prov: Some(ScoreProvenance::Choice { none_bps: 6_000 }),
                ..cand("global", "rust", 8_000, 10)
            };

            // Act
            let result = evaluate_push(
                PolicyParams::default(),
                false,
                std::slice::from_ref(&candidate),
            );
            let actual = result.required.first();

            // Assert
            assert_eq!(actual, $expected.then_some(&candidate));
        }
    };
}

choice_gate!(choice_tied_with_sentinel_abstains, 6_000, false);
choice_gate!(choice_above_sentinel_is_eligible, 6_001, true);

macro_rules! hard_gate {
    ($name:ident, $field:ident, $value:expr) => {
        #[test]
        fn $name() {
            // Arrange
            let blocked = Candidate {
                pinned: true,
                $field: $value,
                ..cand("global", "rust", 8_000, 10)
            };

            // Act
            let result = evaluate_push(PolicyParams::default(), false, &[blocked]);

            // Assert
            assert_eq!(result.status, ActivationStatus::NoSkillNeeded);
        }
    };
}

hard_gate!(pin_cannot_restore_muted_candidate, muted, true);
hard_gate!(
    pin_cannot_restore_workflow_only_candidate,
    workflow_only,
    true
);
hard_gate!(
    pin_cannot_restore_ineligible_candidate,
    eligible_base,
    false
);
hard_gate!(pin_cannot_restore_unscored_candidate, score_prov, None);

#[test]
fn optional_only_activation_is_scored() {
    // Arrange
    let input = [cand("global", "rust", 4_000, 10)];

    // Act
    let result = evaluate_push(PolicyParams::default(), false, &input);

    // Assert
    assert_eq!(result.status, ActivationStatus::Scored);
}

#[test]
fn frame_escapes_nonprinting_control_in_skill_name() {
    // Arrange
    let input = [Candidate {
        name: "Rust\u{1b}Guide".into(),
        ..cand("global", "rust", 8_000, 10)
    }];

    // Act
    let frame = render_full_frame(&input, &[]);

    // Assert
    assert_eq!(
        frame,
        "Relevant skills:\n- Required: rust — Rust\\u{1b}Guide\nLoad with load_skill(skill_id).\n"
    );
}

#[test]
fn lower_priority_duplicate_cannot_displace_existing_winner() {
    // Arrange
    let entries = [
        cand("project:1", "rust", 5_000, 100),
        cand("global", "rust", 8_000, 10),
    ];

    // Act
    let winners = resolve_shadowing_winners(&entries);

    // Assert
    assert_eq!(winners, [&entries[0]]);
}

fn scoped(id: &str) -> (String, String) {
    ("global".into(), id.into())
}

#[test]
fn optional_prerequisite_promotion_skips_conflicts_and_duplicates() {
    // Arrange
    let inputs = [
        Candidate {
            requires: vec![scoped("blocked"), scoped("dependency")],
            conflicts_with: vec![scoped("blocked")],
            ..cand("global", "first", 9_000, 10)
        },
        Candidate {
            requires: vec![scoped("dependency")],
            ..cand("global", "second", 8_000, 10)
        },
        cand("global", "ranked", 5_200, 10),
        cand("global", "blocked", 5_100, 10),
        cand("global", "dependency", 4_000, 10),
    ];
    let params = PolicyParams {
        max_optional: 2,
        ..PolicyParams::default()
    };

    // Act
    let packed = partition_and_pack(params, false, &inputs);
    let optional: Vec<_> = packed
        .optional
        .iter()
        .map(|c| c.skill_id.as_str())
        .collect();

    // Assert
    assert_eq!(optional, ["dependency", "ranked"]);
}

#[test]
fn packing_drops_lower_ranked_required_before_trying_compact() {
    // Arrange
    let entries = [
        cand("global", "a", 8_000, 10),
        cand("global", "b", 7_000, 10),
    ];
    let params = PolicyParams {
        max_recommendation_tokens: 18,
        ..PolicyParams::default()
    };

    // Act
    let packed = partition_and_pack(params, false, &entries);

    // Assert
    assert_eq!(
        (packed.reason, packed.required.as_slice()),
        (PackReason::PackedFull, &entries[..1])
    );
}
