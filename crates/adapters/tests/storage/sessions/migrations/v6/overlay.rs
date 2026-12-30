use std::{fs, path::Path};

use skill_issue_adapters::{
    config::CentralAliasOverlayStore, library_fs::ContainedLibraryFs, sqlite_store::SqliteStore,
};
use skill_issue_application::{
    ApplicationError,
    library::{
        AliasApplyGuard, AliasPlanReport, AliasUpsertInput, AliasesDeps, AuditDeps, IndexDeps,
        apply_alias_import, apply_alias_upsert, audit_library, index_library_with_overlay,
        plan_alias_import, plan_alias_upsert,
    },
    ports::{AliasOverlayStorePort, RootKind, ScopedSkillRoot, StateStorePort},
};
use skill_issue_domain::governance::{EvidencePins, EvidenceStatus, QuarantineReason};

use super::super::super::{
    TestResult,
    catalog::{retrieval_root, write_custom_skill},
    database,
};

pub(super) fn setup_single_skill(
    dir: &tempfile::TempDir,
    store: &SqliteStore,
) -> TestResult<(ScopedSkillRoot, ContainedLibraryFs, String)> {
    let root_dir = dir.path().join("global");
    write_custom_skill(&root_dir, "tool", "Tool", "Run tool", "tool", "body")?;
    let root = retrieval_root(&root_dir, RootKind::Global, "global", 10, None)?;
    let fs_port = ContainedLibraryFs::new([root.clone()], dir.path().join("backups"))?
        .with_cache_dir(dir.path().join("cache"))?;
    index_library_with_overlay(
        &IndexDeps {
            store,
            fs: &fs_port,
        },
        std::slice::from_ref(&root),
        None,
        None,
    )?;
    let digest = store
        .load_skill_record("/proj", "tool")?
        .ok_or("missing tool")?
        .digest;
    Ok((root, fs_port, digest))
}

pub(super) fn tool_input(alias: &str) -> AliasUpsertInput {
    AliasUpsertInput {
        namespace: "global".into(),
        skill_id: "tool".into(),
        aliases: vec![alias.into()],
        roles: Vec::new(),
        domain: None,
        expected_text_digest: None,
        evidence_status: EvidenceStatus::OperatorReviewedUntested,
        pins: EvidencePins::default(),
    }
}

pub(super) fn overlay_store_at(
    dir: &tempfile::TempDir,
    path: &Path,
) -> TestResult<CentralAliasOverlayStore> {
    Ok(CentralAliasOverlayStore::new(
        path,
        dir.path().join("backups"),
        dir.path().join("cache"),
    )?)
}

pub(super) fn confirm_guard(plan: &AliasPlanReport) -> AliasApplyGuard {
    AliasApplyGuard {
        plan_id: plan.plan_id.clone(),
        expected_sha256: plan.pre_image_sha256.clone(),
        confirm_maintenance: true,
    }
}

#[test]
fn import_plan_rejects_approval_timestamp_drift_from_zero_to_one() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    let (root, fs_port, digest) = setup_single_skill(&dir, &store)?;
    let overlay_store = overlay_store_at(&dir, &dir.path().join("config/aliases.toml"))?;
    let deps = AliasesDeps {
        overlay: &overlay_store,
        fs: &fs_port,
        store: &store,
        clock: clock.as_ref(),
        overlay_enabled: true,
    };
    let unapproved = format!(
        "schema_version = 1\n\n[[entries]]\nnamespace = \"global\"\nskill_id = \"tool\"\nexpected_text_digest = \"{digest}\"\naliases = [\"tablegrab\"]\nevidence_status = \"operator_reviewed_untested\"\napproved_at_ms = 0\n"
    );
    let mutated = unapproved.replace("approved_at_ms = 0", "approved_at_ms = 1");
    let plan = plan_alias_import(&deps, std::slice::from_ref(&root), &unapproved)?;

    // Act
    let err = apply_alias_import(
        &deps,
        std::slice::from_ref(&root),
        &mutated,
        &confirm_guard(&plan),
    );

    // Assert
    assert!(matches!(err, Err(ApplicationError::InvalidArgs(_))));
    assert!(
        store
            .query_lexical_candidates("/proj", "tablegrab")?
            .is_empty()
    );
    Ok(())
}

#[test]
fn overlay_rollback_binds_canonical_target_and_restores_empty_vs_absent_distinctly() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    let (root, fs_port, _) = setup_single_skill(&dir, &store)?;
    let path_a = dir.path().join("config/aliases-a.toml");
    let path_b = dir.path().join("config/aliases-b.toml");
    fs::create_dir_all(dir.path().join("config"))?;
    fs::write(&path_a, "")?;
    let store_a = overlay_store_at(&dir, &path_a)?;
    let deps_a = AliasesDeps {
        overlay: &store_a,
        fs: &fs_port,
        store: &store,
        clock: clock.as_ref(),
        overlay_enabled: true,
    };
    let input = tool_input("targetbound");
    let plan = plan_alias_upsert(&deps_a, std::slice::from_ref(&root), &input)?;
    let applied = apply_alias_upsert(
        &deps_a,
        std::slice::from_ref(&root),
        &input,
        &confirm_guard(&plan),
    )?;
    fs::copy(&path_a, &path_b)?;
    let store_b = overlay_store_at(&dir, &path_b)?;

    // Act
    let cross_explicit = store_b.rollback(Some(&applied.backup_id), true);
    let cross_latest = store_b.rollback(None, false)?;
    let restored_empty = store_a.rollback(Some(&applied.backup_id), true)?;
    let empty_still_exists = path_a.try_exists()?;
    let empty_len = fs::metadata(&path_a)?.len();

    // Assert
    assert!(matches!(
        cross_explicit,
        Err(ApplicationError::PreImageMismatch(_))
    ));
    assert!(cross_latest.is_none());
    assert_eq!(restored_empty.as_ref().map(|r| r.applied), Some(true));
    assert!(empty_still_exists);
    assert_eq!(empty_len, 0);
    Ok(())
}

#[test]
fn backup_persistence_error_prevents_overlay_replacement() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    let (root, fs_port, _) = setup_single_skill(&dir, &store)?;
    let overlay_path = dir.path().join("config/aliases.toml");
    let blocking_backup_file = dir.path().join("blocked-backups");
    fs::write(&blocking_backup_file, "not-a-directory")?;
    let overlay_store = CentralAliasOverlayStore::new(
        &overlay_path,
        &blocking_backup_file,
        dir.path().join("cache"),
    )?;
    let deps = AliasesDeps {
        overlay: &overlay_store,
        fs: &fs_port,
        store: &store,
        clock: clock.as_ref(),
        overlay_enabled: true,
    };
    let input = tool_input("neverwritten");
    let plan = plan_alias_upsert(&deps, std::slice::from_ref(&root), &input)?;

    // Act
    let err = apply_alias_upsert(
        &deps,
        std::slice::from_ref(&root),
        &input,
        &confirm_guard(&plan),
    );

    // Assert
    assert!(matches!(err, Err(ApplicationError::IoError(_))));
    assert!(!overlay_path.try_exists()?);
    Ok(())
}

#[test]
fn disabled_overlay_apply_and_audit_never_activate_aliases_in_fts() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    let (root, fs_port, _) = setup_single_skill(&dir, &store)?;
    let overlay_store = overlay_store_at(&dir, &dir.path().join("config/aliases.toml"))?;
    let deps = AliasesDeps {
        overlay: &overlay_store,
        fs: &fs_port,
        store: &store,
        clock: clock.as_ref(),
        overlay_enabled: false,
    };
    let input = tool_input("disabledalias");
    let plan = plan_alias_upsert(&deps, std::slice::from_ref(&root), &input)?;

    // Act
    let applied = apply_alias_upsert(
        &deps,
        std::slice::from_ref(&root),
        &input,
        &confirm_guard(&plan),
    )?;
    let hits = store.query_lexical_candidates("/proj", "disabledalias")?;
    let audit = audit_library(
        &AuditDeps {
            store: &store,
            fs: &fs_port,
            overlay: Some(&overlay_store),
        },
        std::slice::from_ref(&root),
        "/proj",
        false,
    )?;

    // Assert
    assert_eq!(plan.active_count, 0);
    assert_eq!(plan.alias_set_digest, applied.alias_set_digest);
    assert_eq!(applied.active_count, 0);
    assert!(hits.is_empty());
    assert!(!audit.overlay.enabled);
    assert_eq!(audit.overlay.active_count, 0);
    Ok(())
}

#[test]
fn malformed_overlay_entry_quarantines_while_valid_sibling_indexes_into_fts() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let (root, fs_port, digest) = setup_single_skill(&dir, &store)?;
    let overlay_path = dir.path().join("config/aliases.toml");
    fs::create_dir_all(dir.path().join("config"))?;
    let raw = format!(
        "schema_version = 1\n\n[[entries]]\nnamespace = \"global\"\nskill_id = \"tool\"\nexpected_text_digest = \"{digest}\"\naliases = [\"siblingok\"]\nevidence_status = \"operator_reviewed_untested\"\napproved_at_ms = 100\n\n[[entries]]\nnamespace = \"global\"\nskill_id = \"broken\"\naliases = [\"neverbroken\"]\nevidence_status = \"operator_reviewed_untested\"\napproved_at_ms = 100\n"
    );
    fs::write(&overlay_path, raw)?;
    let overlay_store = overlay_store_at(&dir, &overlay_path)?;

    // Act
    let parsed = overlay_store.read_overlay()?.parsed;
    let indexed = index_library_with_overlay(
        &IndexDeps {
            store: &store,
            fs: &fs_port,
        },
        std::slice::from_ref(&root),
        Some(&parsed),
        None,
    )?;
    let hits = store.query_lexical_candidates("/proj", "siblingok")?;
    let audit = audit_library(
        &AuditDeps {
            store: &store,
            fs: &fs_port,
            overlay: Some(&overlay_store),
        },
        std::slice::from_ref(&root),
        "/proj",
        true,
    )?;

    // Assert
    assert_eq!(indexed.active_aliases, 1);
    assert_eq!(indexed.quarantined_aliases.len(), 1);
    assert_eq!(
        indexed.quarantined_aliases[0].reason,
        QuarantineReason::InvalidTextDigest
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(audit.overlay.active_count, 1);
    assert_eq!(audit.overlay.quarantined_count, 1);
    Ok(())
}

#[test]
fn upsert_refuses_unsupported_overlay_schema_version_without_activating_entries() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    let (root, fs_port, digest) = setup_single_skill(&dir, &store)?;
    let overlay_path = dir.path().join("config/aliases.toml");
    fs::create_dir_all(dir.path().join("config"))?;
    let v2 = format!(
        "schema_version = 2\n\n[[entries]]\nnamespace = \"global\"\nskill_id = \"tool\"\nexpected_text_digest = \"{digest}\"\naliases = [\"v2old\"]\nevidence_status = \"operator_reviewed_untested\"\napproved_at_ms = 100\n"
    );
    fs::write(&overlay_path, v2)?;
    let overlay_store = overlay_store_at(&dir, &overlay_path)?;
    let deps = AliasesDeps {
        overlay: &overlay_store,
        fs: &fs_port,
        store: &store,
        clock: clock.as_ref(),
        overlay_enabled: true,
    };

    // Act
    let err = plan_alias_upsert(&deps, std::slice::from_ref(&root), &tool_input("newalias"));

    // Assert
    assert!(matches!(err, Err(ApplicationError::InvalidArgs(_))));
    assert!(store.query_lexical_candidates("/proj", "v2old")?.is_empty());
    Ok(())
}

#[test]
fn failed_rollback_publication_restores_live_overlay_and_fts() -> TestResult {
    use skill_issue_application::library::rollback_alias_overlay;
    let (dir, store, clock) = database()?;
    let (root, fs_port, _) = setup_single_skill(&dir, &store)?;
    let path = dir.path().join("config/aliases.toml");
    let overlay = overlay_store_at(&dir, &path)?;
    let roots = std::slice::from_ref(&root);
    let (deps, applied, before) =
        super::recovery::prepare(&overlay, &fs_port, &store, clock.as_ref(), roots)?;

    let result = rollback_alias_overlay(&deps, roots, Some(&applied.backup_id), true);
    let after = fs::read(&path);
    let health = store.health_check()?;
    let hits = store.query_lexical_candidates("/proj", "survivesrollback")?;

    assert!(matches!(result, Err(ApplicationError::StoreUnavailable(_))));
    assert_eq!(after?, before);
    assert_eq!(health.catalog_revision, applied.catalog_revision);
    assert_eq!(health.alias_set_digest, applied.alias_set_digest);
    assert_eq!(hits[0].record.key.skill_id, "tool");
    Ok(())
}
