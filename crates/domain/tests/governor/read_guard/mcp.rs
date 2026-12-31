use skill_issue_domain::governor::{
    McpDegradedDisposition, McpDegradedFacts, McpLoadFacts, ReadClass, classify_mcp_degraded,
    classify_mcp_load,
};
use skill_issue_domain::session::{HostIdentity, SkillKey};

use super::{mcp_session, valid_mcp_facts};

#[test]
fn full_mcp_read_requires_each_identity_and_schema_fact() {
    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let facts = valid_mcp_facts(&session, &key);
    let invalid_key = SkillKey::new("global", "", "sha256:fp1");
    let mut invalid_session = session.clone();
    invalid_session.key.host = HostIdentity::Root("".into());
    let cases = [
        McpLoadFacts {
            success: Some(false),
            ..facts.clone()
        },
        McpLoadFacts {
            input_conflict: true,
            ..facts.clone()
        },
        McpLoadFacts {
            schema_version: "2",
            ..facts.clone()
        },
        McpLoadFacts {
            tool_id: " ",
            ..facts.clone()
        },
        McpLoadFacts {
            session: &invalid_session,
            ..facts.clone()
        },
        McpLoadFacts {
            expected_key: &invalid_key,
            reported_skill_id: "",
            ..facts.clone()
        },
        McpLoadFacts {
            expected_bytes: 0,
            content_bytes: 0,
            total_bytes: 0,
            returned_bytes: 0,
            ..facts
        },
    ];

    // Act
    let classes = cases.each_ref().map(classify_mcp_load);

    // Assert
    assert_eq!(
        classes,
        std::array::from_fn(|_| ReadClass::UnverifiableRead)
    );
}

#[test]
fn each_range_marker_is_sufficient_to_classify_a_read_as_partial() {
    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "pdf-extract", "sha256:fp1");
    let facts = valid_mcp_facts(&session, &key);
    let cases = [
        McpLoadFacts {
            has_range: true,
            ..facts.clone()
        },
        McpLoadFacts {
            ranged_or_partial: true,
            ..facts.clone()
        },
        McpLoadFacts {
            offset_bytes: 1,
            ..facts
        },
    ];

    // Act
    let classes = cases.each_ref().map(classify_mcp_load);

    // Assert
    assert_eq!(
        classes,
        std::array::from_fn(|_| ReadClass::PartialOrFilteredRead("pdf-extract"))
    );
}

#[test]
fn every_partial_signal_independently_prevents_pending_degraded_outcome() {
    // Arrange
    let facts = McpDegradedFacts {
        input_conflict: false,
        is_error: false,
        has_range: false,
        truncated: false,
        ranged_or_partial: false,
        has_raw_response: false,
        tool_id: "call-1",
    };
    let cases = [
        McpDegradedFacts {
            has_range: true,
            ..facts
        },
        McpDegradedFacts {
            truncated: true,
            ..facts
        },
        McpDegradedFacts {
            ranged_or_partial: true,
            ..facts
        },
        McpDegradedFacts {
            has_raw_response: true,
            ..facts
        },
    ];

    // Act
    let outcomes = cases.map(classify_mcp_degraded);

    // Assert
    assert_eq!(outcomes, [McpDegradedDisposition::Partial; 4]);
}
