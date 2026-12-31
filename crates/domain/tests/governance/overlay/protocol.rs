use std::collections::BTreeMap;

use skill_issue_domain::governance::{
    CompiledAliasEntry, EffectiveEvidenceStatus, LiveSkillDigest, MAX_ALIAS_CHARS,
    MAX_ALIASES_PER_ENTRY, QuarantineReason, canonical_alias_set_payload, canonical_corpus_payload,
    is_valid_namespace, is_valid_sha256_digest, normalize_aliases,
};

#[test]
fn namespace_rejects_characters_outside_the_portable_slug_alphabet() {
    // Arrange
    let names = ["repo.v2-team_a", "../repo", "Repo"];

    // Act
    let valid = names.map(is_valid_namespace);

    // Assert
    assert_eq!(valid, [true, false, false]);
}

#[test]
fn digest_requires_both_exact_length_and_lowercase_hex() {
    // Arrange
    let digests = [
        format!("sha256:{}", "a".repeat(64)),
        format!("sha256:{}", "a".repeat(63)),
        format!("sha256:{}", "A".repeat(64)),
    ];

    // Act
    let valid = digests.each_ref().map(|s| is_valid_sha256_digest(s));

    // Assert
    assert_eq!(valid, [true, false, false]);
}

#[test]
fn aliases_must_be_nonempty_control_free_and_within_the_character_limit() {
    // Arrange
    let max = "é".repeat(MAX_ALIAS_CHARS);
    let cases = [
        max.clone(),
        format!("{max}x"),
        "   ".into(),
        "data\u{7}model".into(),
    ];

    // Act
    let aliases = cases.map(|s| normalize_aliases(&[s]));

    // Assert
    assert_eq!(aliases, [Some(vec![max]), None, None, None]);
}

#[test]
fn alias_limit_applies_to_distinct_trimmed_case_insensitive_phrases() {
    // Arrange
    let exact = (0..MAX_ALIASES_PER_ENTRY)
        .map(|i| format!("Alias {i}"))
        .collect::<Vec<_>>();
    let mut duplicate = exact.clone();
    duplicate.push(" alias 0 ".into());
    let mut overflow = exact.clone();
    overflow.push("extra alias".into());

    // Act
    let normalized = [duplicate, overflow].map(|raw| normalize_aliases(&raw));

    // Assert
    assert_eq!(normalized, [Some(exact), None]);
}

#[test]
fn quarantine_reason_has_a_stable_machine_readable_code() {
    // Arrange
    let reason = QuarantineReason::InvalidNamespace;

    // Act
    let code = reason.wire_code();

    // Assert
    assert_eq!(code, "INVALID_NAMESPACE");
}

#[test]
fn corpus_preimage_frames_and_sorts_skill_tuples() {
    // Arrange
    let skill = |scope: &str| LiveSkillDigest {
        scope_root_id: scope.into(),
        skill_id: "id".into(),
        text_digest: "text".into(),
    };
    let skills = [skill("b"), skill("a")];
    let expected = concat!(
        "\0\0\0\0\0\0\0\x0ecorpus-text-v1",
        "\0\0\0\0\0\0\0\x02",
        "\0\0\0\0\0\0\0\x01a",
        "\0\0\0\0\0\0\0\x02id",
        "\0\0\0\0\0\0\0\x04text",
        "\0\0\0\0\0\0\0\x01b",
        "\0\0\0\0\0\0\0\x02id",
        "\0\0\0\0\0\0\0\x04text",
    );

    // Act
    let payload = canonical_corpus_payload(&skills);

    // Assert
    assert_eq!(payload, expected.as_bytes());
}

#[test]
fn active_alias_set_preimage_frames_each_entry_identity_and_both_digests() {
    // Arrange
    let active = BTreeMap::from([(
        ("r".into(), "id".into()),
        CompiledAliasEntry {
            namespace: "global".into(),
            scope_root_id: "r".into(),
            skill_id: "id".into(),
            expected_text_digest: "text".into(),
            aliases: vec!["migration".into()],
            roles: vec![],
            domain: None,
            evidence_status: EffectiveEvidenceStatus::OperatorReviewedUntested,
            approved_at_ms: 1,
            alias_digest: "alias".into(),
        },
    )]);
    let expected = concat!(
        "\0\0\0\0\0\0\0\x0calias-set-v1",
        "\0\0\0\0\0\0\0\x01",
        "\0\0\0\0\0\0\0\x01r",
        "\0\0\0\0\0\0\0\x02id",
        "\0\0\0\0\0\0\0\x04text",
        "\0\0\0\0\0\0\0\x05alias",
    );

    // Act
    let payload = canonical_alias_set_payload(&active);

    // Assert
    assert_eq!(payload, expected.as_bytes());
}
