//! Guarded central alias overlay status, plan, apply, rollback, export, and import use cases.

mod plan;

use std::collections::BTreeMap;

use skill_issue_domain::governance::{
    AliasOverlayFile, CompiledAliasEntry, EvidencePins, EvidenceStatus, OVERLAY_SCHEMA_VERSION,
    QuarantinedAliasEntry,
};
use skill_issue_domain::safety::PatchOutcome;

use super::compile::{compile_library_overlay, empty_alias_set_digest};
use crate::ApplicationError;
use crate::library::index::{IndexDeps, index_library_with_overlay, scan_winning_records};
use crate::ports::{
    AliasOverlayStorePort, ClockPort, ImageDigests, LibraryFsPort, OverlayReplaceRequest,
    OverlayRollbackResult, RepairPlanId, ScopedSkillRoot, StateStorePort,
};
use plan::{PreparedChange, prepare_import, prepare_upsert};
pub use plan::{plan_alias_import, plan_alias_upsert};

/// Injected ports for guarded central alias overlay operations.
pub struct AliasesDeps<'a> {
    pub overlay: &'a dyn AliasOverlayStorePort,
    pub fs: &'a dyn LibraryFsPort,
    pub store: &'a dyn StateStorePort,
    pub clock: &'a dyn ClockPort,
    /// Single opt-in enablement policy shared with `index refresh` and `library audit`.
    pub overlay_enabled: bool,
}

/// Operator input for upserting one portable alias overlay entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasUpsertInput {
    pub namespace: String,
    pub skill_id: String,
    pub aliases: Vec<String>,
    pub roles: Vec<String>,
    pub domain: Option<String>,
    pub expected_text_digest: Option<String>,
    pub evidence_status: EvidenceStatus,
    pub pins: EvidencePins,
}

/// Operator confirmation guard required to mutate the central alias overlay file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasApplyGuard {
    pub plan_id: RepairPlanId,
    pub expected_sha256: String,
    pub confirm_maintenance: bool,
}

/// Live status report for the central alias overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasStatusReport {
    pub enabled: bool,
    pub overlay_path: String,
    pub exists: bool,
    pub schema_version: u32,
    pub alias_set_digest: String,
    pub active: Vec<CompiledAliasEntry>,
    pub quarantined: Vec<QuarantinedAliasEntry>,
    pub ambiguous_namespaces: BTreeMap<String, Vec<String>>,
}

/// Dry-run preview plan for an overlay edit or untrusted import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasPlanReport {
    pub plan_id: RepairPlanId,
    pub overlay_path: String,
    pub pre_image_sha256: String,
    pub post_image_sha256: String,
    pub diff: String,
    pub proposed_content: String,
    pub alias_set_digest: String,
    pub active_count: usize,
    pub quarantined: Vec<QuarantinedAliasEntry>,
}

/// Result of a guarded overlay mutation + atomic catalog reindex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasApplyOutcome {
    pub plan_id: RepairPlanId,
    pub backup_id: String,
    pub pre_image_sha256: String,
    pub post_image_sha256: String,
    pub catalog_revision: u64,
    pub alias_set_digest: String,
    pub active_count: usize,
    pub quarantined: Vec<QuarantinedAliasEntry>,
}

impl AliasStatusReport {
    /// Disabled status requires no overlay file access.
    pub fn disabled(fs: &dyn LibraryFsPort) -> Self {
        Self {
            enabled: false,
            overlay_path: String::new(),
            exists: false,
            schema_version: OVERLAY_SCHEMA_VERSION,
            alias_set_digest: empty_alias_set_digest(|b| fs.sha256_hex(b)),
            active: Vec::new(),
            quarantined: Vec::new(),
            ambiguous_namespaces: BTreeMap::new(),
        }
    }
}

/// Inspects live overlay status against scanned trusted roots without modifying files.
pub fn overlay_status(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
) -> Result<AliasStatusReport, ApplicationError> {
    if !deps.overlay_enabled {
        return Ok(AliasStatusReport::disabled(deps.fs));
    }
    let snap = deps.overlay.read_overlay()?;
    let (records, _, _) = scan_winning_records(deps.fs, roots)?;
    let attestation = deps.store.load_local_replay_attestation()?;
    let compiled =
        compile_library_overlay(&snap.parsed, roots, &records, attestation.as_ref(), |b| {
            deps.overlay.sha256_hex(b)
        });
    Ok(AliasStatusReport {
        enabled: true,
        overlay_path: deps.overlay.overlay_path().to_owned(),
        exists: snap.exists,
        schema_version: snap.parsed.schema_version,
        alias_set_digest: compiled.alias_set_digest,
        active: compiled.active.into_values().collect(),
        quarantined: compiled.quarantined,
        ambiguous_namespaces: compiled.ambiguous_namespaces,
    })
}

/// Exports the current central overlay as portable versioned TOML (zero local paths).
pub fn export_alias_overlay(
    deps: &AliasesDeps<'_>,
) -> Result<(AliasOverlayFile, String), ApplicationError> {
    let snap = deps.overlay.read_overlay()?;
    let rendered = deps.overlay.render_overlay(&snap.parsed)?;
    Ok((snap.parsed, rendered))
}

/// Applies an operator-confirmed alias upsert with durable backup, atomic replace, and reindex.
pub fn apply_alias_upsert(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    input: &AliasUpsertInput,
    guard: &AliasApplyGuard,
) -> Result<AliasApplyOutcome, ApplicationError> {
    let prepared = prepare_upsert(deps, roots, input)?;
    execute_guarded_overlay_write(deps, roots, prepared, guard)
}

/// Applies a validated, operator-confirmed untrusted import with backup, atomic replace, and reindex.
pub fn apply_alias_import(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    raw_untrusted: &str,
    guard: &AliasApplyGuard,
) -> Result<AliasApplyOutcome, ApplicationError> {
    let prepared = prepare_import(deps, roots, raw_untrusted)?;
    execute_guarded_overlay_write(deps, roots, prepared, guard)
}

/// Inspects or executes a durable rollback of the central alias overlay and reindexes.
pub fn rollback_alias_overlay(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    backup_id: Option<&str>,
    confirm: bool,
) -> Result<Option<OverlayRollbackResult>, ApplicationError> {
    let preview = deps.overlay.rollback(backup_id, false)?;
    let Some(plan) = preview.as_ref().filter(|_| confirm && backup_id.is_some()) else {
        return Ok(preview);
    };
    let live = deps.overlay.read_overlay()?;
    let recovery_id = deps
        .overlay
        .create_backup(&live.backup_for(plan.digests.clone(), plan.restored_exists)?)?;
    let restored = restore_backup(deps.overlay, &plan.backup_id)?;
    publish_restored(deps, roots, &restored)
        .map_err(|error| compensate(deps.overlay, recovery_id, error))?;
    Ok(Some(restored))
}

fn publish_restored(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    restored: &OverlayRollbackResult,
) -> Result<(), ApplicationError> {
    let image = deps.overlay.read_overlay()?;
    restored.verify_restored(&image)?;
    let attestation = deps.store.load_local_replay_attestation()?;
    index_library_with_overlay(
        &IndexDeps {
            store: deps.store,
            fs: deps.fs,
        },
        roots,
        deps.overlay_enabled.then_some(&image.parsed),
        attestation.as_ref(),
    )?;
    Ok(())
}

fn restore_backup(
    overlay: &dyn AliasOverlayStorePort,
    backup_id: &str,
) -> Result<OverlayRollbackResult, ApplicationError> {
    overlay
        .rollback(Some(backup_id), true)?
        .filter(|image| image.applied)
        .ok_or_else(|| ApplicationError::PreImageMismatch(backup_id.to_owned()))
}

fn compensate(
    overlay: &dyn AliasOverlayStorePort,
    backup_id: String,
    refresh: ApplicationError,
) -> ApplicationError {
    match restore_backup(overlay, &backup_id) {
        Ok(_) => refresh,
        Err(restore) => ApplicationError::OverlayRecovery {
            backup_id,
            refresh: Box::new(refresh),
            restore: Box::new(restore),
        },
    }
}

fn check_apply_guard(
    overlay_path: &str,
    plan: &AliasPlanReport,
    guard: &AliasApplyGuard,
) -> Result<(), ApplicationError> {
    if !guard.confirm_maintenance {
        return Err(ApplicationError::GuardedWriteRequired(
            "Confirm maintenance before applying alias overlay changes".into(),
        ));
    }
    if guard.expected_sha256 != plan.pre_image_sha256 {
        return Err(ApplicationError::PreImageMismatch(overlay_path.to_owned()));
    }
    if guard.plan_id != plan.plan_id {
        return Err(ApplicationError::InvalidArgs(
            "Alias overlay plan_id does not match the live target and proposed image".into(),
        ));
    }
    Ok(())
}

fn execute_guarded_overlay_write(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    prepared: PreparedChange,
    guard: &AliasApplyGuard,
) -> Result<AliasApplyOutcome, ApplicationError> {
    let PreparedChange {
        snap,
        attestation,
        next_file,
        plan,
    } = prepared;
    check_apply_guard(deps.overlay.overlay_path(), &plan, guard)?;
    let digests = ImageDigests {
        pre_image_sha256: plan.pre_image_sha256.clone(),
        post_image_sha256: plan.post_image_sha256.clone(),
    };
    let backup_id = deps
        .overlay
        .create_backup(&snap.backup_for(digests.clone(), true)?)?;
    let outcome = deps.overlay.apply_replacement(&OverlayReplaceRequest {
        plan_id: plan.plan_id.clone(),
        backup_id: backup_id.clone(),
        digests,
        proposed_content: plan.proposed_content,
    })?;
    verify_overlay_patch_outcome(outcome, deps.overlay.overlay_path())?;
    let index_deps = IndexDeps {
        store: deps.store,
        fs: deps.fs,
    };
    let active_overlay = deps.overlay_enabled.then_some(&next_file);
    let indexed =
        index_library_with_overlay(&index_deps, roots, active_overlay, attestation.as_ref())
            .map_err(|error| compensate(deps.overlay, backup_id.clone(), error))?;
    Ok(AliasApplyOutcome {
        plan_id: plan.plan_id,
        backup_id,
        pre_image_sha256: plan.pre_image_sha256,
        post_image_sha256: plan.post_image_sha256,
        catalog_revision: indexed.catalog_revision,
        alias_set_digest: indexed.alias_set_digest,
        active_count: indexed.active_aliases,
        quarantined: indexed.quarantined_aliases,
    })
}

fn verify_overlay_patch_outcome(outcome: PatchOutcome, path: &str) -> Result<(), ApplicationError> {
    match outcome {
        PatchOutcome::Applied => Ok(()),
        PatchOutcome::GuardedWriteRequired => {
            Err(ApplicationError::GuardedWriteRequired(path.to_owned()))
        }
        PatchOutcome::PreImageMismatch => Err(ApplicationError::PreImageMismatch(path.to_owned())),
        PatchOutcome::PostImageMismatch => {
            Err(ApplicationError::PostImageMismatch(path.to_owned()))
        }
        PatchOutcome::ParseFailed => Err(ApplicationError::InvalidArgs("parse failed".into())),
    }
}
