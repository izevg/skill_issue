use super::*;

#[test]
fn lookup_uses_stable_tier_labels() {
    // Arrange
    let tiers = [Tier::None, Tier::Optional, Tier::Required];

    // Act
    let labels = tiers.map(tier_label);

    // Assert
    assert_eq!(labels, ["none", "optional", "required"]);
}
