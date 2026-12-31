mod protocol;

use skill_issue_domain::governance::{
    AliasOverlayEntry, AliasOverlayFile, EffectiveEvidenceStatus, EvidencePins, EvidenceStatus,
    LiveSkillDigest, NamespaceBinding, OVERLAY_SCHEMA_VERSION, OverlayContextDigests,
    QuarantineReason, canonical_entry_alias_payload, compile_overlay,
};

fn hex_digest(tag: char) -> String {
    format!(
        "sha256:{}",
        std::iter::repeat_n(tag, 64).collect::<String>()
    )
}

fn stub_sha256(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}{hash:016x}{hash:016x}{hash:016x}")
}

fn base_entry(namespace: &str, skill_id: &str, text_digest: String) -> AliasOverlayEntry {
    AliasOverlayEntry {
        namespace: namespace.into(),
        skill_id: skill_id.into(),
        expected_text_digest: text_digest,
        aliases: vec!["миграция".into(), "rollback".into()],
        roles: vec!["specialist".into()],
        domain: Some("backend".into()),
        evidence_status: EvidenceStatus::OperatorReviewedUntested,
        approved_at_ms: 1_735_500_000_000,
        pins: EvidencePins::default(),
    }
}

fn v1_file(entries: Vec<AliasOverlayEntry>) -> AliasOverlayFile {
    AliasOverlayFile {
        schema_version: OVERLAY_SCHEMA_VERSION,
        entries,
        malformed_entries: Vec::new(),
    }
}

fn verified_fixture() -> (
    AliasOverlayFile,
    Vec<NamespaceBinding>,
    Vec<LiveSkillDigest>,
    OverlayContextDigests,
) {
    let live_digest = hex_digest('a');
    let mut entry = base_entry("global", "db-migrate", live_digest.clone());
    let alias_digest = format!(
        "sha256:{}",
        stub_sha256(&canonical_entry_alias_payload(&entry.aliases))
    );
    entry.evidence_status = EvidenceStatus::LocalReplayVerified;
    entry.pins = EvidencePins {
        corpus_digest: Some(hex_digest('c')),
        rules_digest: Some(hex_digest('d')),
        alias_digest: Some(alias_digest),
        test_set_digest: Some(hex_digest('e')),
    };
    let bindings = vec![NamespaceBinding {
        namespace: "global".into(),
        scope_root_id: "global".into(),
    }];
    let live = vec![LiveSkillDigest {
        scope_root_id: "global".into(),
        skill_id: "db-migrate".into(),
        text_digest: live_digest,
    }];
    let ctx = OverlayContextDigests {
        corpus_digest: hex_digest('c'),
        rules_digest: hex_digest('d'),
        test_set_digest: Some(hex_digest('e')),
    };
    (v1_file(vec![entry]), bindings, live, ctx)
}

#[test]
fn matching_text_digest_and_unique_namespace_compiles_active_aliases() {
    // Arrange
    let live_digest = hex_digest('a');
    let file = v1_file(vec![base_entry(
        "global",
        "db-migrate",
        live_digest.clone(),
    )]);
    let bindings = vec![NamespaceBinding {
        namespace: "global".into(),
        scope_root_id: "global".into(),
    }];
    let live = vec![LiveSkillDigest {
        scope_root_id: "global".into(),
        skill_id: "db-migrate".into(),
        text_digest: live_digest,
    }];
    let ctx = OverlayContextDigests {
        corpus_digest: hex_digest('c'),
        rules_digest: hex_digest('d'),
        test_set_digest: None,
    };

    // Act
    let compiled = compile_overlay(&file, &bindings, &live, &ctx, stub_sha256);

    // Assert
    assert!(compiled.quarantined.is_empty());
    assert_eq!(compiled.active.len(), 1);
    let active = &compiled.active[&("global".into(), "db-migrate".into())];
    assert_eq!(active.aliases, vec!["миграция", "rollback"]);
    assert_eq!(
        active.evidence_status,
        EffectiveEvidenceStatus::OperatorReviewedUntested
    );
}

#[test]
fn stale_text_digest_quarantines_entry_and_excludes_from_active() {
    // Arrange
    let file = v1_file(vec![base_entry("global", "db-migrate", hex_digest('a'))]);
    let bindings = vec![NamespaceBinding {
        namespace: "global".into(),
        scope_root_id: "global".into(),
    }];
    let live = vec![LiveSkillDigest {
        scope_root_id: "global".into(),
        skill_id: "db-migrate".into(),
        text_digest: hex_digest('b'),
    }];
    let ctx = OverlayContextDigests::default();

    // Act
    let compiled = compile_overlay(&file, &bindings, &live, &ctx, stub_sha256);

    // Assert
    assert!(compiled.active.is_empty());
    assert_eq!(compiled.quarantined.len(), 1);
    assert_eq!(
        compiled.quarantined[0].reason,
        QuarantineReason::TextDigestMismatch
    );
}

#[test]
fn ambiguous_namespace_mapping_quarantines_all_entries_targeting_it() {
    // Arrange
    let live_digest = hex_digest('a');
    let file = v1_file(vec![base_entry(
        "shared-team",
        "db-migrate",
        live_digest.clone(),
    )]);
    let bindings = vec![
        NamespaceBinding {
            namespace: "shared-team".into(),
            scope_root_id: "extra:one".into(),
        },
        NamespaceBinding {
            namespace: "shared-team".into(),
            scope_root_id: "extra:two".into(),
        },
    ];
    let live = vec![LiveSkillDigest {
        scope_root_id: "extra:one".into(),
        skill_id: "db-migrate".into(),
        text_digest: live_digest,
    }];

    // Act
    let compiled = compile_overlay(
        &file,
        &bindings,
        &live,
        &OverlayContextDigests::default(),
        stub_sha256,
    );

    // Assert
    assert!(compiled.active.is_empty());
    assert!(compiled.ambiguous_namespaces.contains_key("shared-team"));
    assert_eq!(compiled.quarantined.len(), 1);
    assert_eq!(
        compiled.quarantined[0].reason,
        QuarantineReason::AmbiguousNamespace
    );
}

#[test]
fn duplicate_overlay_keys_quarantine_both_conflicting_entries() {
    // Arrange
    let live_digest = hex_digest('a');
    let file = v1_file(vec![
        base_entry("global", "db-migrate", live_digest.clone()),
        base_entry("global", "db-migrate", live_digest.clone()),
    ]);
    let bindings = vec![NamespaceBinding {
        namespace: "global".into(),
        scope_root_id: "global".into(),
    }];
    let live = vec![LiveSkillDigest {
        scope_root_id: "global".into(),
        skill_id: "db-migrate".into(),
        text_digest: live_digest,
    }];

    // Act
    let compiled = compile_overlay(
        &file,
        &bindings,
        &live,
        &OverlayContextDigests::default(),
        stub_sha256,
    );

    // Assert
    assert!(compiled.active.is_empty());
    assert_eq!(compiled.quarantined.len(), 2);
    assert_eq!(
        compiled.quarantined[0].reason,
        QuarantineReason::DuplicateEntryKey
    );
    assert_eq!(
        compiled.quarantined[1].reason,
        QuarantineReason::DuplicateEntryKey
    );
}

#[test]
fn local_replay_verified_succeeds_when_all_four_pins_match() {
    // Arrange
    let (file, bindings, live, ctx) = verified_fixture();

    // Act
    let compiled = compile_overlay(&file, &bindings, &live, &ctx, stub_sha256);

    // Assert
    let key = ("global".into(), "db-migrate".into());
    assert_eq!(
        compiled.active[&key].evidence_status,
        EffectiveEvidenceStatus::LocalReplayVerified
    );
}

#[test]
fn local_replay_verified_invalidates_on_corpus_digest_drift() {
    // Arrange
    let (file, bindings, live, mut ctx) = verified_fixture();
    ctx.corpus_digest = hex_digest('f');

    // Act
    let compiled = compile_overlay(&file, &bindings, &live, &ctx, stub_sha256);

    // Assert
    let key = ("global".into(), "db-migrate".into());
    assert_eq!(
        compiled.active[&key].evidence_status,
        EffectiveEvidenceStatus::StaleUnverified
    );
}

#[test]
fn local_replay_verified_invalidates_on_rules_digest_drift() {
    // Arrange
    let (file, bindings, live, mut ctx) = verified_fixture();
    ctx.rules_digest = hex_digest('f');

    // Act
    let compiled = compile_overlay(&file, &bindings, &live, &ctx, stub_sha256);

    // Assert
    let key = ("global".into(), "db-migrate".into());
    assert_eq!(
        compiled.active[&key].evidence_status,
        EffectiveEvidenceStatus::StaleUnverified
    );
}

#[test]
fn local_replay_verified_invalidates_on_alias_digest_drift() {
    // Arrange
    let (mut file, bindings, live, ctx) = verified_fixture();
    file.entries[0].aliases.push("extra-alias".into());

    // Act
    let compiled = compile_overlay(&file, &bindings, &live, &ctx, stub_sha256);

    // Assert
    let key = ("global".into(), "db-migrate".into());
    assert_eq!(
        compiled.active[&key].evidence_status,
        EffectiveEvidenceStatus::StaleUnverified
    );
}

#[test]
fn local_replay_verified_invalidates_on_test_set_digest_drift() {
    // Arrange
    let (file, bindings, live, mut ctx) = verified_fixture();
    ctx.test_set_digest = Some(hex_digest('f'));

    // Act
    let compiled = compile_overlay(&file, &bindings, &live, &ctx, stub_sha256);

    // Assert
    let key = ("global".into(), "db-migrate".into());
    assert_eq!(
        compiled.active[&key].evidence_status,
        EffectiveEvidenceStatus::StaleUnverified
    );
}

#[test]
fn local_replay_verified_invalidates_when_live_test_set_digest_is_absent() {
    // Arrange
    let (file, bindings, live, mut ctx) = verified_fixture();
    ctx.test_set_digest = None;

    // Act
    let compiled = compile_overlay(&file, &bindings, &live, &ctx, stub_sha256);

    // Assert
    let key = ("global".into(), "db-migrate".into());
    assert_eq!(
        compiled.active[&key].evidence_status,
        EffectiveEvidenceStatus::StaleUnverified
    );
}
