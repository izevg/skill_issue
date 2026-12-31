use std::collections::BTreeMap;

use skill_issue_application::ApplicationError;
use skill_issue_application::library::{
    AuditDeps, EvidenceBreakdown, audit_library, compile_library_overlay,
};
use skill_issue_application::ports::{
    GovernanceAuditSnapshot, RootKind, ScopedSkillRoot, SkillIssueRecord,
};
use skill_issue_domain::governance::{
    EffectiveEvidenceStatus, QuarantineReason, QuarantinedAliasEntry, ScopeTier,
    canonical_alias_set_payload,
};
use skill_issue_domain::safety::{SkillIssueCode, SkillIssueSeverity};

use super::fixture::*;
use crate::fixtures::{PROJECT_ROOT, global_root, make_skill_record, memory_store::MemoryStore};

fn roots() -> Vec<ScopedSkillRoot> {
    let global = global_root();
    let project = ScopedSkillRoot {
        scope_kind: RootKind::Project,
        scope_root_id: "local".into(),
        project_key: Some(PROJECT_ROOT.into()),
        portable_namespace: None,
        ..global.clone()
    };
    let extra = ScopedSkillRoot {
        scope_kind: RootKind::Extra,
        scope_root_id: "workspace".into(),
        ..project.clone()
    };
    let hidden_project = ScopedSkillRoot {
        project_key: Some("/other".into()),
        scope_root_id: "hidden-local".into(),
        ..project.clone()
    };
    let hidden_extra = ScopedSkillRoot {
        scope_root_id: "hidden-extra".into(),
        ..hidden_project.clone()
    };
    let hidden_extra = ScopedSkillRoot {
        scope_kind: RootKind::Extra,
        ..hidden_extra
    };
    vec![global, project, extra, hidden_project, hidden_extra]
}

fn snapshot() -> GovernanceAuditSnapshot {
    GovernanceAuditSnapshot {
        catalog_revision: 2,
        alias_set_digest: String::new(),
        overlay: None,
        visible_winners: vec![],
        all_active_skills: vec![live_skill()],
        all_roots: roots(),
        issues: vec![],
        observations: vec![],
        replay_attestation: None,
    }
}

fn invalid(root: &str) -> SkillIssueRecord {
    SkillIssueRecord {
        scope_root_id: root.into(),
        path: "broken/SKILL.md".into(),
        skill_id: Some("broken".into()),
        severity: SkillIssueSeverity::Error,
        code: SkillIssueCode::InvalidFrontmatter,
        message: "invalid frontmatter".into(),
        pre_image_sha256: tagged(b"invalid"),
    }
}

#[test]
fn audit_filters_invalid_files_to_the_requested_project_and_counts_facets() -> Result<(), String> {
    // Arrange
    let fs = fixture_fs();
    let store = MemoryStore::publisher();
    let mut winner = make_skill_record(SKILL, "Guide");
    winner.governance.scope_tier = ScopeTier::Project;
    winner.governance.roles = vec!["reference".into()];
    winner.governance.domain = Some("data".into());
    let mut snap = snapshot();
    snap.visible_winners = vec![winner];
    snap.issues = snap
        .all_roots
        .iter()
        .map(|root| invalid(&root.scope_root_id))
        .collect();
    store.governance_audits.set(PROJECT_ROOT.into(), snap);

    // Act
    let report = audit_library(
        &AuditDeps {
            store: &store,
            fs: &fs,
            overlay: None,
        },
        &[],
        PROJECT_ROOT,
        false,
    )
    .map_err(|error| error.to_string())?;
    let roots: Vec<_> = report
        .blockers
        .iter()
        .map(|row| row.scope_root_id.as_deref())
        .collect();

    // Assert
    assert_eq!(roots, [Some("global"), Some("local"), Some("workspace")]);
    assert_eq!(
        report.facets.by_scope_tier,
        BTreeMap::from([("project".into(), 1)])
    );
    assert_eq!(
        report.facets.by_role,
        BTreeMap::from([("reference".into(), 1)])
    );
    assert_eq!(
        report.facets.by_domain,
        BTreeMap::from([("data".into(), 1)])
    );
    Ok(())
}

macro_rules! prepublication {
    ($test:ident, $digest:expr, $expected:expr) => {
        #[test]
        fn $test() {
            // Arrange
            let fs = fixture_fs();
            let store = MemoryStore::publisher();
            let port = OverlayPort::new(overlay_file(vec![]));
            let mut snap = snapshot();
            snap.alias_set_digest = $digest;
            store.governance_audits.set(PROJECT_ROOT.into(), snap);

            // Act
            let report = audit_library(
                &AuditDeps {
                    store: &store,
                    fs: &fs,
                    overlay: Some(&port),
                },
                &[],
                PROJECT_ROOT,
                true,
            )
            .map(|report| (report.overlay.enabled, report.overlay.refresh_required));

            // Assert
            assert_eq!(report, $expected);
        }
    };
}

prepublication!(
    missing_digest_reports_refresh_required,
    String::new(),
    Ok((true, true))
);
prepublication!(
    empty_alias_digest_reports_refresh_required,
    tagged(&canonical_alias_set_payload(&BTreeMap::new())),
    Ok((true, true))
);
prepublication!(
    unpublished_nonempty_alias_digest_fails_closed,
    tagged(b"old aliases"),
    Err(ApplicationError::StoreUnavailable(
        "Refresh required for pre-publication overlay".into()
    ))
);

fn quarantined(namespace: &str, reason: QuarantineReason) -> QuarantinedAliasEntry {
    QuarantinedAliasEntry {
        namespace: namespace.into(),
        scope_root_id: None,
        skill_id: "broken".into(),
        reason,
        message: "quarantined".into(),
    }
}

fn published_snapshot(
    file: &skill_issue_domain::governance::AliasOverlayFile,
) -> Result<GovernanceAuditSnapshot, String> {
    let mut winner = make_skill_record(SKILL, "Guide");
    winner.digest = live_skill().text_digest;
    let mut snap = snapshot();
    let mut published =
        compile_library_overlay(file, &snap.all_roots, &[winner.clone()], None, digest);
    let a = published
        .active
        .values()
        .next()
        .ok_or("expected active alias")?
        .clone();
    let second = make_skill_record("verified", "Other guide");
    let third = make_skill_record("stale", "Old guide");
    published.active.insert(
        second.key.slot_id(),
        skill_issue_domain::governance::CompiledAliasEntry {
            skill_id: second.key.skill_id.clone(),
            evidence_status: EffectiveEvidenceStatus::LocalReplayVerified,
            ..a.clone()
        },
    );
    published.active.insert(
        third.key.slot_id(),
        skill_issue_domain::governance::CompiledAliasEntry {
            skill_id: third.key.skill_id.clone(),
            evidence_status: EffectiveEvidenceStatus::StaleUnverified,
            ..a
        },
    );
    published.ambiguous_namespaces = BTreeMap::from([
        (
            "visible".into(),
            vec!["local".into(), "hidden-local".into()],
        ),
        (
            "hidden".into(),
            vec!["hidden-extra".into(), "hidden-local".into()],
        ),
    ]);
    published.quarantined = vec![
        quarantined("visible", QuarantineReason::AmbiguousNamespace),
        quarantined("hidden", QuarantineReason::AmbiguousNamespace),
        quarantined("unmapped", QuarantineReason::UnmappedNamespace),
    ];
    snap.visible_winners = vec![winner, second, third];
    snap.alias_set_digest = published.alias_set_digest.clone();
    snap.overlay = Some(published);
    Ok(snap)
}

#[test]
fn audit_exposes_published_evidence_and_only_visible_namespace_ambiguities() -> Result<(), String> {
    // Arrange
    let fs = fixture_fs();
    let store = MemoryStore::publisher();
    let file = overlay_file(vec![entry("global", SKILL)]);
    let snap = published_snapshot(&file)?;
    let port = OverlayPort::new(file);
    store.governance_audits.set(PROJECT_ROOT.into(), snap);

    // Act
    let report = audit_library(
        &AuditDeps {
            store: &store,
            fs: &fs,
            overlay: Some(&port),
        },
        &[],
        PROJECT_ROOT,
        true,
    )
    .map_err(|error| error.to_string())?;
    let blockers: Vec<_> = report
        .blockers
        .iter()
        .map(|item| (item.kind.as_str(), item.namespace.as_deref()))
        .collect();

    // Assert
    assert!(report.overlay.refresh_required);
    assert_eq!(report.overlay.active_count, 3);
    assert_eq!(
        report.overlay.evidence_breakdown,
        EvidenceBreakdown {
            operator_reviewed_untested: 1,
            local_replay_verified: 1,
            stale_unverified: 1,
        }
    );
    assert_eq!(
        blockers,
        [
            ("ambiguous_namespace", Some("visible")),
            ("quarantined_overlay", Some("visible")),
            ("quarantined_overlay", Some("unmapped"))
        ]
    );
    Ok(())
}
