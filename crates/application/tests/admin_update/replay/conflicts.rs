use std::collections::BTreeMap;

use skill_issue_application::admin::replay::resolve_conflicts;

#[test]
fn a_reverse_link_is_sufficient_to_suppress_a_lower_ranked_candidate() {
    // Arrange
    let ranked = ["a", "b", "c", "d"];
    let links = BTreeMap::from([("b", vec!["a", "c"]), ("a", vec!["d"])]);
    let scores = BTreeMap::from([("a", 0.75), ("b", 0.55), ("c", 0.42), ("d", 0.70)]);

    // Act
    let suppressed = resolve_conflicts(&ranked, &links, &scores);

    // Assert
    assert_eq!(suppressed, ["b"]);
}

#[test]
fn the_minimum_gap_is_enough_to_resolve_a_conflict() {
    // Arrange
    let ranked = ["a", "b"];
    let links = BTreeMap::from([("a", vec!["b"])]);
    let scores = BTreeMap::from([("a", 0.08), ("b", 0.0)]);

    // Act
    let suppressed = resolve_conflicts(&ranked, &links, &scores);

    // Assert
    assert_eq!(suppressed, ["b"]);
}
