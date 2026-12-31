use std::collections::BTreeMap;

use skill_issue_application::admin::replay::{ReplayAnchor, anchor_shortlist};

#[test]
fn anchors_reserve_current_versions_in_recency_order_and_fill_remaining_slots() {
    // Arrange
    let anchor = |skill_id, version, last_active_turn, score| ReplayAnchor {
        skill_id,
        version,
        last_active_turn,
        score,
    };
    let anchors = vec![
        anchor("alpha", "v1", 2, 0.95),
        anchor("beta", "v1", 3, 0.60),
        anchor("gamma", "v1", 3, 0.75),
        anchor("delta", "v1", 4, 0.99),
        anchor("uncatalogued", "v1", 1, 0.80),
    ];
    let versions = BTreeMap::from([
        ("alpha", "v1"),
        ("beta", "v1"),
        ("gamma", "v1"),
        ("delta", "v2"),
        ("extra", "v1"),
    ]);
    let ranked = ["gamma", "extra", "extra", "uncatalogued", "alpha"];

    // Act
    let shortlist = anchor_shortlist(anchors, &versions, &ranked, 4, 2);

    // Assert
    assert_eq!(shortlist.reserved, ["gamma", "beta"]);
    assert_eq!(shortlist.overflow, ["alpha"]);
    assert_eq!(shortlist.stale, ["delta", "uncatalogued"]);
    assert_eq!(shortlist.fill, ["extra", "alpha"]);
}
