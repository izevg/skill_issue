use std::collections::BTreeMap;

use skill_issue_application::{
    ApplicationError,
    admin::parity::{Decision, Probability, Score, Thresholds, classify},
};

use super::close;

#[test]
fn scientific_notation_reduces_extra_trailing_zeroes_exactly() {
    // Arrange
    let expected = Probability::from_bps(6500);

    // Act
    let parsed = Probability::parse("650000000000000000000e-21");

    // Assert
    assert_eq!(parsed, Ok(expected));
}

#[test]
fn probability_includes_one() {
    // Arrange
    let expected = Probability::from_bps(10_000);

    // Act
    let parsed = Probability::parse("1.0");

    // Assert
    assert_eq!(parsed, Ok(expected));
}

#[test]
fn probability_above_one_is_invalid() {
    // Arrange
    let text = "1.000000000000000001";

    // Act
    let result = Probability::parse(text);

    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
}

#[test]
fn simplex_accepts_sum_at_inclusive_tolerance() {
    // Arrange
    let values = [1, 100, 9909].map(Probability::from_bps);

    // Act
    let valid = Probability::simplex(values);

    // Assert
    assert!(valid);
}

#[test]
fn simplex_rejects_a_sum_outside_tolerance() {
    // Arrange
    let values = [1000, 9011].map(Probability::from_bps);

    // Act
    let valid = Probability::simplex(values);

    // Assert
    assert!(!valid);
}

#[test]
fn choice_normalizes_against_none_before_rounding_for_activation() {
    // Arrange
    let score = Score::choice(
        Probability::from_bps(1800),
        Probability::from_bps(500),
        Thresholds::default(),
    );

    // Act
    let probability = score.probability();
    let bps = score.activation_bps();

    // Assert
    close(Some(probability), 18.0 / 23.0);
    assert_eq!(bps, Ok(7826));
}

#[test]
fn choice_zero_zero_has_zero_probability() {
    // Arrange
    let zero = Probability::from_bps(0);
    let score = Score::choice(zero, zero, Thresholds::default());

    // Act
    let probability = score.probability();

    // Assert
    close(Some(probability), 0.0);
}

#[test]
fn choice_vetoes_at_the_none_limit() -> Result<(), ApplicationError> {
    // Arrange
    let thresholds = Thresholds::new(
        Probability::from_bps(6000),
        Probability::from_bps(3000),
        Probability::from_bps(1000),
        [3, 3],
    )?;
    let score = Score::choice(
        Probability::from_bps(8500),
        Probability::from_bps(1000),
        thresholds,
    );
    let scores = BTreeMap::from([("vetoed".into(), score)]);

    // Act
    let partition = classify(&scores, thresholds);
    let signal = score.activation_bps();

    // Assert
    assert_eq!(partition.decision, Decision::Abstain);
    assert_eq!(partition.classes, BTreeMap::from([("vetoed".into(), 0)]));
    assert_eq!(signal, Ok(0));
    Ok(())
}

#[test]
fn choices_sort_by_exact_normalized_score_with_skill_id_as_tiebreaker() {
    // Arrange
    let thresholds = Thresholds::default();
    let choice = |value, none| {
        Score::choice(
            Probability::from_bps(value),
            Probability::from_bps(none),
            thresholds,
        )
    };
    let scores = BTreeMap::from([
        ("a".into(), choice(5500, 4500)),
        ("b".into(), choice(2400, 600)),
        ("c".into(), choice(4800, 1200)),
    ]);

    // Act
    let partition = classify(&scores, thresholds);

    // Assert
    assert_eq!(partition.required, ["b", "c"]);
    assert_eq!(partition.optional, ["a"]);
    assert_eq!(partition.top3, ["b", "c", "a"]);
}

#[test]
fn partition_honors_inclusive_score_floors_and_independent_caps() -> Result<(), ApplicationError> {
    // Arrange
    let thresholds = Thresholds::new(
        Probability::from_bps(6500),
        Probability::from_bps(3500),
        Probability::from_bps(7000),
        [1, 3],
    )?;
    let scores = [
        ("leader", 6500),
        ("overflow", 6500),
        ("optional", 5000),
        ("optional-floor", 3500),
        ("overflow-optional", 3500),
        ("too-low", 3499),
    ]
    .into_iter()
    .map(|(id, bps)| (id.into(), Score::noul(Probability::from_bps(bps))))
    .collect();

    // Act
    let partition = classify(&scores, thresholds);

    // Assert
    assert_eq!(partition.decision, Decision::Recommend);
    assert_eq!(partition.required, ["leader"]);
    assert_eq!(
        partition.optional,
        ["overflow", "optional", "optional-floor"]
    );
    assert_eq!(partition.top3, ["leader", "overflow", "optional"]);
    assert_eq!(
        partition.classes,
        BTreeMap::from([
            ("leader".into(), 2),
            ("optional".into(), 1),
            ("optional-floor".into(), 1),
            ("overflow".into(), 1),
            ("overflow-optional".into(), 0),
            ("too-low".into(), 0),
        ])
    );
    Ok(())
}

#[test]
fn empty_partition_is_an_error_on_the_wire() {
    // Arrange
    let scores = BTreeMap::new();

    // Act
    let partition = classify(&scores, Thresholds::default());
    let label = partition.decision.as_str();

    // Assert
    assert_eq!(partition.decision, Decision::Error);
    assert_eq!(label, "ERROR");
    assert!(partition.top3.is_empty());
}
