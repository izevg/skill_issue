use skill_issue_domain::governor::{
    MAX_SCAN_BYTES, NativeOrigin, NativePromotionInput, NativePromotionOutcome, ReadClass,
    ReadFileFacts, Visibility, classify_read_file, evaluate_native_promotion,
    verify_native_promotion,
};
use skill_issue_domain::session::{HostIdentity, SessionRef, SkillKey};

use super::mcp_session;

#[test]
fn native_read_accepts_the_exact_maximum_path_and_rejects_invalid_read_facts() {
    // Arrange
    let limit = "x".repeat(MAX_SCAN_BYTES);
    let too_long = format!("{limit}x");
    let exact = ReadFileFacts {
        path: &limit,
        success: Some(true),
        visible: Visibility::Complete,
        has_range: false,
        has_filter: false,
    };
    let cases = [
        exact.clone(),
        ReadFileFacts {
            path: &too_long,
            ..exact.clone()
        },
        ReadFileFacts {
            path: "",
            ..exact.clone()
        },
        ReadFileFacts {
            success: None,
            ..exact
        },
    ];

    // Act
    let classes = cases.map(classify_read_file);

    // Assert
    assert_eq!(
        classes,
        [
            ReadClass::FullReadCandidate(limit.as_str()),
            ReadClass::UnverifiableRead,
            ReadClass::UnverifiableRead,
            ReadClass::UnverifiableRead
        ]
    );
}

#[test]
fn structured_read_requires_complete_visibility_for_a_full_read() {
    // Arrange
    let visible = [
        Visibility::Unknown,
        Visibility::Truncated,
        Visibility::Transformed,
        Visibility::Complete,
    ];

    // Act
    let classes = visible.map(|visible| {
        classify_read_file(ReadFileFacts {
            path: "SKILL.md",
            success: Some(true),
            visible,
            has_range: false,
            has_filter: false,
        })
    });

    // Assert
    assert_eq!(
        classes,
        [
            ReadClass::UnverifiableRead,
            ReadClass::PartialOrFilteredRead("SKILL.md"),
            ReadClass::PartialOrFilteredRead("SKILL.md"),
            ReadClass::FullReadCandidate("SKILL.md"),
        ]
    );
}

#[test]
fn either_range_or_filter_independently_marks_a_structured_read_partial() {
    // Arrange
    let options = [(true, false), (false, true)];

    // Act
    let classes = options.map(|(has_range, has_filter)| {
        classify_read_file(ReadFileFacts {
            path: "SKILL.md",
            success: Some(true),
            visible: Visibility::Complete,
            has_range,
            has_filter,
        })
    });

    // Assert
    assert_eq!(
        classes,
        std::array::from_fn(|_| ReadClass::PartialOrFilteredRead("SKILL.md"))
    );
}

fn native_input<'a>(session: &'a SessionRef, key: &'a SkillKey) -> NativePromotionInput<'a> {
    NativePromotionInput {
        syntax: ReadClass::FullReadCandidate("/repo/SKILL.md"),
        origin: NativeOrigin::Unsolicited,
        pending_origin_retained: false,
        pending_slot_matches: false,
        canonical_path: "/repo/SKILL.md",
        expected_path: "/repo/SKILL.md",
        file_handle: 47,
        expected_handle: 47,
        root_id: "global",
        expected_root_id: "global",
        catalog_version: "v1",
        expected_catalog_version: "v1",
        utf8_bytes: 128,
        expected_utf8_bytes: 128,
        digest: "sha256:fixture",
        expected_digest: "sha256:fixture",
        visible: Visibility::Complete,
        session,
        scoped_skill_key: key,
        receipt_ts_ms: 10,
        tool_id: "read-1",
    }
}

#[test]
fn native_promotion_preserves_the_attested_file_handle() {
    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "demo", "v1");
    let valid = native_input(&session, &key);

    // Act
    let handle = verify_native_promotion(&valid).map(|w| w.file_handle());

    // Assert
    assert_eq!(handle, Some(47));
}

#[test]
fn native_promotion_rejects_each_missing_or_mismatched_read_identity() {
    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "demo", "v1");
    let valid = native_input(&session, &key);
    let cases = [
        NativePromotionInput {
            syntax: ReadClass::UnverifiableRead,
            ..valid.clone()
        },
        NativePromotionInput {
            tool_id: "",
            ..valid.clone()
        },
        NativePromotionInput {
            canonical_path: "/other/SKILL.md",
            ..valid.clone()
        },
        NativePromotionInput {
            file_handle: 48,
            ..valid.clone()
        },
        NativePromotionInput {
            expected_root_id: "other",
            ..valid
        },
    ];

    // Act
    let results = cases.each_ref().map(evaluate_native_promotion);

    // Assert
    assert_eq!(results, [NativePromotionOutcome::Reject; 5]);
}

#[test]
fn native_promotion_requires_complete_nonempty_matching_content() {
    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "demo", "v1");
    let valid = native_input(&session, &key);
    let cases = [
        NativePromotionInput {
            visible: Visibility::Truncated,
            ..valid.clone()
        },
        NativePromotionInput {
            expected_catalog_version: "another",
            ..valid.clone()
        },
        NativePromotionInput {
            expected_utf8_bytes: 127,
            ..valid.clone()
        },
        NativePromotionInput {
            utf8_bytes: 0,
            expected_utf8_bytes: 0,
            ..valid.clone()
        },
        NativePromotionInput {
            digest: "other",
            ..valid.clone()
        },
        NativePromotionInput {
            digest: "",
            expected_digest: "",
            ..valid
        },
    ];

    // Act
    let results = cases.each_ref().map(evaluate_native_promotion);

    // Assert
    assert_eq!(results, [NativePromotionOutcome::Reject; 6]);
}

#[test]
fn native_receipt_must_bind_to_the_matching_scoped_skill_and_authenticated_session() {
    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "demo", "v1");
    let invalid_key = SkillKey::new("global", "", "v1");
    let wrong_version = SkillKey::new("global", "demo", "v2");
    let wrong_root = SkillKey::new("other", "demo", "v1");
    let mut invalid_session = session.clone();
    invalid_session.key.host = HostIdentity::Root("".into());
    let valid = native_input(&session, &key);
    let cases = [
        NativePromotionInput {
            session: &invalid_session,
            ..valid.clone()
        },
        NativePromotionInput {
            scoped_skill_key: &invalid_key,
            ..valid.clone()
        },
        NativePromotionInput {
            scoped_skill_key: &wrong_version,
            ..valid.clone()
        },
        NativePromotionInput {
            scoped_skill_key: &wrong_root,
            ..valid.clone()
        },
        NativePromotionInput {
            receipt_ts_ms: -1,
            ..valid
        },
    ];

    // Act
    let results = cases.each_ref().map(evaluate_native_promotion);

    // Assert
    assert_eq!(results, [NativePromotionOutcome::Reject; 5]);
}

#[test]
fn unsolicited_promotion_requires_no_retained_origin_or_matching_pending_slot() {
    // Arrange
    let session = mcp_session(1);
    let key = SkillKey::new("global", "demo", "v1");
    let valid = native_input(&session, &key);
    let flags = [(false, false), (true, false), (false, true), (true, true)];

    // Act
    let results = flags.map(|(pending_origin_retained, pending_slot_matches)| {
        evaluate_native_promotion(&NativePromotionInput {
            pending_origin_retained,
            pending_slot_matches,
            ..valid.clone()
        })
    });

    // Assert
    assert_eq!(
        results,
        [
            NativePromotionOutcome::PromoteUnsolicited,
            NativePromotionOutcome::Reject,
            NativePromotionOutcome::Reject,
            NativePromotionOutcome::Reject
        ]
    );
}
