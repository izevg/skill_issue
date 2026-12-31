use std::collections::BTreeMap;

use skill_issue_application::library::{
    IndexDeps, compile_library_overlay, index_library_with_overlay, namespace_bindings_for_roots,
};
use skill_issue_application::ports::{LocalReplayAttestation, RootKind, ScopedSkillRoot};
use skill_issue_domain::governance::{
    EffectiveEvidenceStatus, EvidencePins, EvidenceStatus, NamespaceBinding, OverlayStatus,
    STAGE1_RULES_PREIMAGE, canonical_alias_set_payload, canonical_corpus_payload,
    canonical_entry_alias_payload,
};
use skill_issue_domain::safety::SkillIssueCode;

use super::fixture::*;
use crate::fixtures::{global_root, make_skill_record, memory_store::MemoryStore};

#[test]
fn only_global_root_gets_an_implicit_namespace() {
    // Arrange
    let global = ScopedSkillRoot {
        portable_namespace: None,
        ..global_root()
    };
    let extra = ScopedSkillRoot {
        scope_kind: RootKind::Extra,
        scope_root_id: "extra".into(),
        ..global.clone()
    };
    let project = ScopedSkillRoot {
        scope_kind: RootKind::Project,
        scope_root_id: "project".into(),
        portable_namespace: Some("workspace".into()),
        ..global.clone()
    };

    // Act
    let bindings = namespace_bindings_for_roots(&[extra, project, global]);

    // Assert
    assert_eq!(
        bindings,
        [
            NamespaceBinding {
                namespace: "workspace".into(),
                scope_root_id: "project".into()
            },
            NamespaceBinding {
                namespace: "global".into(),
                scope_root_id: "global".into()
            },
        ]
    );
}

fn matching_replay() -> (
    skill_issue_domain::governance::AliasOverlayFile,
    LocalReplayAttestation,
) {
    let alias = tagged(&canonical_entry_alias_payload(&[ALIAS.into()]));
    let corpus = tagged(&canonical_corpus_payload(&[live_skill()]));
    let rules = tagged(STAGE1_RULES_PREIMAGE);
    let cases = tagged(b"replay test set");
    let mut entry = entry("global", SKILL);
    entry.evidence_status = EvidenceStatus::LocalReplayVerified;
    entry.pins = EvidencePins {
        corpus_digest: Some(corpus.clone()),
        rules_digest: Some(rules.clone()),
        alias_digest: Some(alias),
        test_set_digest: Some(cases.clone()),
    };
    let file = overlay_file(vec![entry]);
    let mut row = make_skill_record(SKILL, "Guide");
    row.digest = live_skill().text_digest;
    let compiled = compile_library_overlay(&file, &[global_root()], &[row], None, digest);
    let attestation = LocalReplayAttestation {
        corpus_digest: corpus,
        rules_digest: rules,
        alias_digest: compiled.alias_set_digest,
        test_set_digest: cases,
        attested_at_ms: 1,
    };
    (file, attestation)
}

macro_rules! replay_evidence {
    ($test:ident, $edit:expr, $expected:ident) => {
        #[test]
        fn $test() {
            // Arrange
            let (file, mut attestation) = matching_replay();
            $edit(&mut attestation);
            let mut row = make_skill_record(SKILL, "Guide");
            row.digest = live_skill().text_digest;

            // Act
            let compiled = compile_library_overlay(
                &file,
                &[global_root()],
                &[row],
                Some(&attestation),
                digest,
            );
            let state = compiled
                .active
                .values()
                .next()
                .map(|entry| entry.evidence_status);

            // Assert
            assert_eq!(state, Some(EffectiveEvidenceStatus::$expected));
        }
    };
}

replay_evidence!(
    matching_replay_keeps_verified_evidence,
    |_: &mut LocalReplayAttestation| {},
    LocalReplayVerified
);
replay_evidence!(
    stale_rules_revoke_replay_evidence,
    |att: &mut LocalReplayAttestation| att.rules_digest = tagged(b"old rules"),
    StaleUnverified
);
replay_evidence!(
    stale_corpus_revokes_replay_evidence,
    |att: &mut LocalReplayAttestation| att.corpus_digest = tagged(b"old corpus"),
    StaleUnverified
);
replay_evidence!(
    stale_alias_set_revokes_replay_evidence,
    |att: &mut LocalReplayAttestation| att.alias_digest = tagged(b"old alias set"),
    StaleUnverified
);

#[test]
fn publish_projects_overlay_roles_and_resolves_only_keyword_diagnostic() -> Result<(), String> {
    // Arrange
    let fs = fixture_fs();
    let store = MemoryStore::publisher();
    let file = overlay_file(vec![entry("global", SKILL)]);
    let mut record = make_skill_record(SKILL, "Guide");
    record.digest = live_skill().text_digest;
    let roots = [global_root()];
    let compiled = compile_library_overlay(&file, &roots, &[record], None, digest);
    let payload = canonical_alias_set_payload(&compiled.active);
    fs.set_digest(payload.clone(), digest(&payload));

    // Act
    let summary = index_library_with_overlay(
        &IndexDeps {
            store: &store,
            fs: &fs,
        },
        &roots,
        Some(&file),
        None,
    )
    .map_err(|error| error.to_string())?;
    let publishes = store.publish_calls.borrow();
    let published = &publishes[0].records[0];
    let issues: Vec<_> = publishes[0].issues_by_root[0]
        .1
        .iter()
        .map(|issue| issue.code)
        .collect();

    // Assert
    assert_eq!(summary.active_aliases, 1);
    assert_eq!(published.key.version_hash, "sha256:fp-guide");
    assert!(!published.workflow_only);
    assert_eq!(published.governance.overlay_status, OverlayStatus::Active);
    assert_eq!(published.governance.effective_aliases, [ALIAS]);
    assert_eq!(published.governance.roles, ["reference", "workflow"]);
    assert_eq!(published.governance.domain.as_deref(), Some("data"));
    assert_eq!(issues, [SkillIssueCode::ResourceMissingRef]);
    Ok(())
}

#[test]
fn disabled_index_uses_the_canonical_empty_alias_digest() -> Result<(), String> {
    // Arrange
    let fs = fixture_fs();
    let store = MemoryStore::publisher();
    let roots = [global_root()];

    // Act
    let summary = index_library_with_overlay(
        &IndexDeps {
            store: &store,
            fs: &fs,
        },
        &roots,
        None,
        None,
    )
    .map_err(|error| error.to_string())?;

    // Assert
    assert_eq!(
        summary.alias_set_digest,
        tagged(&canonical_alias_set_payload(&BTreeMap::new()))
    );
    Ok(())
}
