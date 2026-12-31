use skill_issue_application::ApplicationError;
use skill_issue_application::library::{
    AliasApplyGuard, AliasUpsertInput, apply_alias_upsert, export_alias_overlay, overlay_status,
    plan_alias_import, plan_alias_upsert, rollback_alias_overlay,
};
use skill_issue_application::ports::{ImageDigests, OverlayRollbackResult};
use skill_issue_domain::governance::{AliasOverlayFile, QuarantineReason, QuarantinedAliasEntry};
use skill_issue_domain::safety::PatchOutcome;

use super::fixture::*;
use crate::fixtures::{global_root, memory_store::MemoryStore, system_fakes::FixedClock};

fn upsert() -> AliasUpsertInput {
    let entry = entry("global", SKILL);
    AliasUpsertInput {
        namespace: entry.namespace,
        skill_id: entry.skill_id,
        aliases: entry.aliases,
        roles: entry.roles,
        domain: entry.domain,
        expected_text_digest: Some(entry.expected_text_digest),
        evidence_status: entry.evidence_status,
        pins: entry.pins,
    }
}

fn aliases_with_neighbors() -> AliasOverlayFile {
    overlay_file(vec![
        entry("global", SKILL),
        entry("global", "another"),
        entry("extra", SKILL),
    ])
}

#[test]
fn upsert_binds_normalized_target_and_preserves_neighbor_approvals() -> Result<(), String> {
    // Arrange
    let fs = fixture_fs();
    let store = MemoryStore::publisher();
    let port = OverlayPort::new(aliases_with_neighbors());
    let clock = FixedClock::at(100);
    let deps = deps(&port, &fs, &store, &clock, true);
    let mut other_root = global_root();
    other_root.scope_root_id = "another-root".into();
    other_root.portable_namespace = Some("extra".into());
    let roots = [other_root, global_root()];
    let input = upsert();

    // Act
    let result = plan_alias_upsert(&deps, &roots, &input).map_err(|error| error.to_string())?;

    // Assert
    let mut expect = entry("global", SKILL);
    expect.approved_at_ms = 100;
    let proposed = overlay_file(vec![
        entry("extra", SKILL),
        entry("global", "another"),
        expect.clone(),
    ]);
    assert_eq!(result.proposed_content, render(&proposed));
    assert_eq!(result.active_count, 1);
    assert_eq!(result.quarantined.len(), 2);
    let alias_digest =
        tagged(&skill_issue_domain::governance::canonical_entry_alias_payload(&input.aliases));
    let decision = digest(format!("decision-v2:{}:1:2:A:global:guide:{alias_digest}:operator_reviewed_untested;Q:extra:guide:MISSING_SKILL;Q:global:another:MISSING_SKILL;", result.alias_set_digest).as_bytes());
    expect.approved_at_ms = 1;
    let normalized = render(&overlay_file(vec![
        entry("extra", SKILL),
        entry("global", "another"),
        expect,
    ]));
    let image = digest(normalized.as_bytes());
    let expected = digest(
        format!(
            "alias-overlay-v3:true:{PATH}:true:{}:{image}:{decision}",
            port.image.sha256
        )
        .as_bytes(),
    );
    assert_eq!(result.plan_id.as_str(), expected);
    Ok(())
}

macro_rules! refused_upsert {
    ($test:ident, $roots:expr, $file:expr, $input:expr, $error:expr) => {
        #[test]
        fn $test() {
            // Arrange
            let fs = fixture_fs();
            let store = MemoryStore::publisher();
            let port = OverlayPort::new($file);
            let clock = FixedClock::at(100);
            let input = $input;
            let deps = deps(&port, &fs, &store, &clock, true);

            // Act
            let result = plan_alias_upsert(&deps, &$roots, &input);

            // Assert
            assert_eq!(result, Err($error));
        }
    };
}

refused_upsert!(
    upsert_requires_mapped_namespace,
    [],
    AliasOverlayFile::default(),
    upsert(),
    ApplicationError::InvalidArgs(
        "Portable namespace 'global' is not mapped to any trusted root".into()
    )
);
refused_upsert!(
    upsert_requires_supported_schema,
    [global_root()],
    AliasOverlayFile {
        schema_version: 9,
        ..Default::default()
    },
    upsert(),
    ApplicationError::InvalidArgs(
        "Cannot upsert into unsupported overlay schema_version 9; migrate or replace explicitly"
            .into()
    )
);
refused_upsert!(upsert_rejects_malformed_source, [global_root()], AliasOverlayFile {
    malformed_entries: vec![QuarantinedAliasEntry { namespace: "global".into(), scope_root_id: None,
        skill_id: "guide".into(), reason: QuarantineReason::MalformedEntry, message: "invalid entry".into() }],
    ..Default::default()
}, upsert(), ApplicationError::InvalidArgs("Cannot upsert while central alias overlay has malformed entries; fix or replace explicitly".into()));
refused_upsert!(
    upsert_rejects_stale_text_pin,
    [global_root()],
    AliasOverlayFile::default(),
    AliasUpsertInput {
        expected_text_digest: Some(tagged(b"old")),
        ..upsert()
    },
    ApplicationError::PreImageMismatch(
        "expected_text_digest does not match live SKILL.md text digest for 'guide'".into()
    )
);

#[test]
fn enabled_status_and_export_return_portable_overlay() -> Result<(), String> {
    // Arrange
    let fs = fixture_fs();
    let store = MemoryStore::publisher();
    let file = overlay_file(vec![entry("global", SKILL)]);
    let port = OverlayPort::new(file.clone());
    let clock = FixedClock::at(100);
    let deps = deps(&port, &fs, &store, &clock, true);
    let roots = [global_root()];

    // Act
    let status = overlay_status(&deps, &roots).map_err(|error| error.to_string())?;
    let portable = export_alias_overlay(&deps).map_err(|error| error.to_string())?;

    // Assert
    assert!(status.enabled);
    assert_eq!(status.active.len(), 1);
    assert_eq!(status.active[0].skill_id, SKILL);
    assert_eq!(portable, (file, port.image.raw_content));
    Ok(())
}

#[test]
fn import_rejects_unsupported_schema() {
    // Arrange
    let fs = fixture_fs();
    let store = MemoryStore::publisher();
    let mut port = OverlayPort::new(AliasOverlayFile::default());
    port.imports.insert(
        "import".into(),
        AliasOverlayFile {
            schema_version: 9,
            ..Default::default()
        },
    );
    let clock = FixedClock::at(100);
    let deps = deps(&port, &fs, &store, &clock, true);

    // Act
    let outcome = plan_alias_import(&deps, &[global_root()], "import");

    // Assert
    assert_eq!(
        outcome,
        Err(ApplicationError::InvalidArgs(
            "Unsupported imported overlay schema_version 9".into()
        ))
    );
}

macro_rules! apply_guard {
    ($test:ident, $change:expr, $backups:literal, $error:expr) => {
        #[test]
        fn $test() -> Result<(), String> {
            // Arrange
            let fs = fixture_fs();
            let store = MemoryStore::publisher();
            let mut port = OverlayPort::new(AliasOverlayFile::default());
            port.patch = PatchOutcome::PostImageMismatch;
            let clock = FixedClock::at(100);
            let deps = deps(&port, &fs, &store, &clock, true);
            let roots = [global_root()];
            let input = upsert();
            let plan =
                plan_alias_upsert(&deps, &roots, &input).map_err(|error| error.to_string())?;
            let mut guard = AliasApplyGuard {
                plan_id: plan.plan_id,
                expected_sha256: plan.pre_image_sha256,
                confirm_maintenance: true,
            };
            $change(&mut guard);

            // Act
            let result = apply_alias_upsert(&deps, &roots, &input, &guard);

            // Assert
            assert_eq!(result, Err($error));
            assert_eq!(port.backups.borrow().len(), $backups);
            assert_eq!(store.publish_calls.borrow().len(), 0);
            Ok(())
        }
    };
}

apply_guard!(
    requires_maintenance_confirmation,
    |guard: &mut AliasApplyGuard| guard.confirm_maintenance = false,
    0,
    ApplicationError::GuardedWriteRequired(
        "Confirm maintenance before applying alias overlay changes".into()
    )
);
apply_guard!(
    rejects_stale_pre_image,
    |guard: &mut AliasApplyGuard| guard.expected_sha256 = digest(b"old"),
    0,
    ApplicationError::PreImageMismatch(PATH.into())
);
apply_guard!(
    rejects_wrong_plan,
    |guard: &mut AliasApplyGuard| guard.plan_id = "old-plan".into(),
    0,
    ApplicationError::InvalidArgs(
        "Alias overlay plan_id does not match the live target and proposed image".into()
    )
);
apply_guard!(
    replacement_failure_prevents_reindex,
    |_: &mut AliasApplyGuard| {},
    1,
    ApplicationError::PostImageMismatch(PATH.into())
);

#[test]
fn rollback_preview_without_exact_backup_never_writes() {
    // Arrange
    let fs = fixture_fs();
    let store = MemoryStore::publisher();
    let mut port = OverlayPort::new(AliasOverlayFile::default());
    let expected = OverlayRollbackResult {
        applied: false,
        restored_exists: true,
        backup_id: "chosen".into(),
        digests: ImageDigests {
            pre_image_sha256: port.image.sha256.clone(),
            post_image_sha256: digest(b"earlier"),
        },
    };
    port.rollback.insert((None, false), expected.clone());
    let clock = FixedClock::at(100);
    let deps = deps(&port, &fs, &store, &clock, true);

    // Act
    let result = rollback_alias_overlay(&deps, &[global_root()], None, true);

    // Assert
    assert_eq!(result, Ok(Some(expected)));
    assert_eq!(*port.rollback_calls.borrow(), [(None, false)]);
    assert_eq!(port.backups.borrow().len(), 0);
}

#[test]
fn confirmed_rollback_publishes_the_restored_catalog() -> Result<(), String> {
    // Arrange
    let fs = fixture_fs();
    let store = MemoryStore::publisher();
    let mut port = OverlayPort::new(overlay_file(vec![entry("global", SKILL)]));
    let prior = snapshot(overlay_file(vec![]));
    let backup = "chosen-backup";
    let expected = OverlayRollbackResult {
        applied: true,
        restored_exists: true,
        backup_id: backup.into(),
        digests: ImageDigests {
            pre_image_sha256: port.image.sha256.clone(),
            post_image_sha256: prior.sha256.clone(),
        },
    };
    port.rollback.insert(
        (Some(backup.into()), false),
        OverlayRollbackResult {
            applied: false,
            ..expected.clone()
        },
    );
    port.rollback
        .insert((Some(backup.into()), true), expected.clone());
    port.restore_to.insert(backup.into(), prior.clone());
    let clock = FixedClock::at(100);
    let deps = deps(&port, &fs, &store, &clock, true);

    // Act
    let result = rollback_alias_overlay(&deps, &[global_root()], Some(backup), true);
    let publications = store.publish_calls.borrow();
    let recovery = port.backups.borrow();

    // Assert
    assert_eq!(result, Ok(Some(expected)));
    assert_eq!(recovery.len(), 1);
    assert_eq!(recovery[0].original_content, port.image.raw_content);
    assert_eq!(publications.len(), 1);
    assert_eq!(publications[0].catalog.revision, 1);
    assert_eq!(
        publications[0].records[0].governance.overlay_status,
        skill_issue_domain::governance::OverlayStatus::None
    );
    assert_eq!(
        publications[0]
            .overlay
            .as_ref()
            .map(|decision| decision.active.len()),
        Some(0)
    );
    Ok(())
}

refused_upsert!(
    upsert_rejects_other_skill_in_matching_root,
    [global_root()],
    AliasOverlayFile::default(),
    AliasUpsertInput {
        skill_id: "absent".into(),
        expected_text_digest: None,
        ..upsert()
    },
    ApplicationError::SkillNotFound("absent".into())
);

macro_rules! restored_image {
    ($test:ident, $exists:literal, $new_digest:expr, $result:expr) => {
        #[test]
        fn $test() {
            // Arrange
            let mut image = snapshot(overlay_file(vec![]));
            let result = OverlayRollbackResult {
                applied: true,
                restored_exists: true,
                backup_id: "backup".into(),
                digests: ImageDigests {
                    pre_image_sha256: digest(b"other"),
                    post_image_sha256: image.sha256.clone(),
                },
            };
            image.exists = $exists;
            image.sha256 = $new_digest;

            // Act
            let verified = result.verify_restored(&image);

            // Assert
            assert_eq!(verified, $result);
        }
    };
}

restored_image!(
    restoration_rejects_wrong_bytes,
    true,
    digest(b"wrong"),
    Err(ApplicationError::PostImageMismatch("backup".into()))
);
restored_image!(
    restoration_rejects_missing_file_even_with_expected_digest,
    false,
    digest(b"schema_version = 1\n"),
    Err(ApplicationError::PostImageMismatch("backup".into()))
);

#[test]
fn plan_identifier_distinguishes_absent_and_supplied_confirmation() {
    // Arrange
    let absent = skill_issue_application::ports::RepairPlanId::from("");
    let supplied = skill_issue_application::ports::RepairPlanId::from("plan-42");

    // Act
    let presence = (absent.is_empty(), supplied.is_empty(), supplied.as_str());

    // Assert
    assert_eq!(presence, (true, false, "plan-42"));
}
