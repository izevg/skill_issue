mod anchors;
mod conflicts;

use skill_issue_application::admin::replay::{repeated_inside_cooldown, valid_replay_skill_name};

macro_rules! cooldown_case {
    ($name:ident, $inputs:expr, $expected:expr) => {
        #[test]
        fn $name() {
            // Arrange
            let (previous, current, reask) = $inputs;

            // Act
            let held = repeated_inside_cooldown(previous, current, reask);

            // Assert
            assert_eq!(held, $expected);
        }
    };
}

cooldown_case!(
    a_small_score_gain_stays_in_cooldown,
    (0.60, 0.78, false),
    true
);
cooldown_case!(
    a_gain_at_the_limit_exits_cooldown,
    (0.0, 0.20, false),
    false
);
cooldown_case!(
    an_explicit_reask_bypasses_cooldown,
    (0.60, 0.78, true),
    false
);

macro_rules! slug_case {
    ($name:ident, $input:literal, $expected:expr) => {
        #[test]
        fn $name() {
            // Arrange
            let skill_id = $input;

            // Act
            let valid = valid_replay_skill_name(skill_id);

            // Assert
            assert_eq!(valid, $expected);
        }
    };
}

slug_case!(
    lowercase_alphanumeric_segments_are_allowed,
    "rust-2024",
    true
);
slug_case!(empty_segment_is_invalid, "rust--2024", false);
slug_case!(uppercase_is_invalid, "Rust-2024", false);
slug_case!(punctuation_is_invalid, "rust_2024", false);
