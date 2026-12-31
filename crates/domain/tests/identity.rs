use skill_issue_domain::DomainError;
use skill_issue_domain::identity::{
    HarnessNamespace, ScopeKey, SessionRef, SkillKey, base64url_no_pad, encode_length_framed,
    encode_skill_content_v1, host_turn_key,
};
use skill_issue_domain::safety::skill_doc::is_valid_skill_id;

macro_rules! identity_case {
    ($name:ident, $input:expr, $operation:path, $expected:expr) => {
        #[test]
        fn $name() {
            // Arrange
            let input = $input;

            // Act
            let actual = $operation(input);

            // Assert
            assert_eq!(actual, $expected);
        }
    };
}

identity_case!(
    custom_harness_keeps_its_name,
    &HarnessNamespace::Custom("noul".into()),
    HarnessNamespace::canonical_id,
    "noul"
);
identity_case!(
    established_harness_keeps_its_name,
    &HarnessNamespace::Claude,
    HarnessNamespace::canonical_id,
    "claude"
);
identity_case!(
    custom_harness_accepts_distinct_name,
    &HarnessNamespace::Custom("noul".into()),
    HarnessNamespace::is_valid,
    true
);
identity_case!(
    custom_harness_rejects_empty_name,
    &HarnessNamespace::Custom(String::new()),
    HarnessNamespace::is_valid,
    false
);
identity_case!(
    custom_harness_rejects_nul,
    &HarnessNamespace::Custom("part\0two".into()),
    HarnessNamespace::is_valid,
    false
);
identity_case!(
    custom_harness_rejects_builtin_alias,
    &HarnessNamespace::Custom("codex".into()),
    HarnessNamespace::is_valid,
    false
);
identity_case!(
    scope_requires_a_project,
    &ScopeKey::new("", "tree"),
    ScopeKey::is_valid,
    false
);
identity_case!(
    scope_requires_a_worktree,
    &ScopeKey::new("project", ""),
    ScopeKey::is_valid,
    false
);
identity_case!(
    skill_key_requires_a_version,
    &SkillKey::new("global", "rust", ""),
    SkillKey::is_valid,
    false
);
identity_case!(
    skill_id_accepts_its_maximum_length,
    &"x".repeat(128),
    is_valid_skill_id,
    true
);

#[test]
fn skill_id_rejects_a_slug_above_the_maximum_length() {
    // Arrange
    let slug = "x".repeat(129);

    // Act
    let valid = is_valid_skill_id(&slug);

    // Assert
    assert!(!valid);
}

fn child_session() -> Result<SessionRef, DomainError> {
    SessionRef::try_child(
        HarnessNamespace::Custom("é".into()),
        ScopeKey::new("/a|b", "w:1"),
        "α:1",
    )
}

macro_rules! session_encoding {
    ($name:ident, $encode:expr, $expected:expr) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let session = child_session()?;

            // Act
            let actual = ($encode)(session);

            // Assert
            assert_eq!(actual, $expected);
            Ok(())
        }
    };
}

session_encoding!(
    session_lookup_bytes_keep_namespace_separator,
    |session: SessionRef| session.key.canonical_session_key_bytes(),
    "é\0v1:child:4:α:1".as_bytes()
);
session_encoding!(
    session_operation_id_frames_utf8_byte_lengths,
    |session: SessionRef| session.key.canonical_session_id(),
    "v1:2:é|15:v1:child:4:α:1"
);
session_encoding!(
    bound_scope_frames_components_and_generation,
    |session: SessionRef| session.with_generation(3).canonical_bound_scope_key(),
    "bound-v2:4:/a|b|3:w:1|2:é|15:v1:child:4:α:1|3"
);

#[test]
fn length_framing_appends_big_endian_byte_count_and_payload() {
    // Arrange
    let mut bytes = vec![0xa5];

    // Act
    encode_length_framed(&mut bytes, b"abc");

    // Assert
    assert_eq!(bytes, b"\xa5\0\0\0\0\0\0\0\x03abc");
}

#[test]
fn skill_content_encoding_frames_manifest_in_canonical_order() {
    // Arrange
    let manifest = [("a", [0xa5; 32]), ("b", [0x5a; 32])];
    let expected = [
        b"\0\0\0\0\0\0\0\x10skill-content-v1\0\0\0\0\0\0\0\x03doc".as_slice(),
        b"\0\0\0\0\0\0\0\x02\0\0\0\0\0\0\0\x01a",
        &[0xa5; 32],
        b"\0\0\0\0\0\0\0\x01b",
        &[0x5a; 32],
    ]
    .concat();

    // Act
    let actual = encode_skill_content_v1(b"doc", &manifest);

    // Assert
    assert_eq!(actual, Ok(expected));
}

identity_case!(
    base64url_encodes_all_three_bytes,
    &[0xfb, 0xef, 0xff],
    base64url_no_pad,
    "--__"
);
identity_case!(
    base64url_omits_padding_for_one_byte,
    &[0xff],
    base64url_no_pad,
    "_w"
);
identity_case!(
    base64url_omits_padding_for_two_bytes,
    &[0xfb, 0xef],
    base64url_no_pad,
    "--8"
);
identity_case!(
    host_turn_key_frames_a_nonempty_host_turn,
    "é",
    host_turn_key,
    Some("host:w6k".into())
);
identity_case!(
    host_turn_key_rejects_empty_identifier,
    "",
    host_turn_key,
    None
);
