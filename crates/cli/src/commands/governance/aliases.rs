//! Guarded CLI handlers for `skill-issue library aliases` (status/plan/apply/rollback/export/import).

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

#[cfg(test)]
#[path = "tests/aliases.rs"]
mod tests;

use serde_json::{Value, json};
use skill_issue_application::library::{
    AliasApplyGuard, AliasApplyOutcome, AliasPlanReport, AliasStatusReport, AliasUpsertInput,
    AliasesDeps, apply_alias_import, apply_alias_upsert, export_alias_overlay, overlay_status,
    plan_alias_import, plan_alias_upsert, rollback_alias_overlay,
};
use skill_issue_domain::governance::{EvidencePins, EvidenceStatus, QuarantinedAliasEntry};

use crate::{
    args::{AliasEntryArgs, AliasesAction},
    output::{Failure, ResultOutput},
    runtime::{Local, Runtime},
};

pub(crate) fn run(action: AliasesAction) -> Result<ResultOutput, Failure> {
    let runtime = Runtime::open(Local::discover()?)?;
    let enabled = runtime.aliases.enabled;
    if !enabled && matches!(action, AliasesAction::Status { .. }) {
        return Ok(status(AliasStatusReport::disabled(&runtime.fs)).into());
    }
    let overlay_store = runtime.local.paths.overlay_store(&runtime.aliases)?;
    let deps = AliasesDeps {
        overlay: &overlay_store,
        fs: &runtime.fs,
        store: &runtime.store,
        clock: &runtime.clock,
        overlay_enabled: enabled,
    };
    dispatch(&runtime, &deps, action)
}

fn dispatch(
    runtime: &Runtime,
    deps: &AliasesDeps<'_>,
    action: AliasesAction,
) -> Result<ResultOutput, Failure> {
    let roots = &runtime.roots;
    match action {
        AliasesAction::Status { .. } => Ok(status(overlay_status(deps, roots)?).into()),
        AliasesAction::Plan { entry, .. } => {
            let input = upsert_input(entry);
            Ok(plan_json(plan_alias_upsert(deps, roots, &input)?).into())
        }
        AliasesAction::Apply {
            entry,
            plan_id,
            expect_sha256,
            confirm_maintenance,
            ..
        } => {
            let input = upsert_input(entry);
            let guard = AliasApplyGuard {
                plan_id: plan_id.into(),
                expected_sha256: expect_sha256,
                confirm_maintenance,
            };
            Ok(apply_json(apply_alias_upsert(deps, roots, &input, &guard)?).into())
        }
        AliasesAction::Rollback {
            backup_id,
            confirm_maintenance,
            ..
        } => rollback(deps, roots, backup_id.as_deref(), confirm_maintenance).map(Into::into),
        AliasesAction::Export { out, json: as_json } => export(runtime, deps, out, as_json),
        AliasesAction::Import {
            file,
            apply,
            plan_id,
            expect_sha256,
            confirm_maintenance,
            ..
        } => import_overlay(
            deps,
            roots,
            ImportParams {
                file,
                apply,
                plan_id,
                expect_sha256,
                confirm_maintenance,
            },
        )
        .map(Into::into),
    }
}

fn upsert_input(entry: AliasEntryArgs) -> AliasUpsertInput {
    AliasUpsertInput {
        namespace: entry.namespace,
        skill_id: entry.skill,
        aliases: entry.aliases,
        roles: entry.roles,
        domain: entry.domain,
        expected_text_digest: entry.expected_text_digest,
        evidence_status: EvidenceStatus::OperatorReviewedUntested,
        pins: EvidencePins::default(),
    }
}

fn quarantined_json(items: &[QuarantinedAliasEntry]) -> Vec<Value> {
    items
        .iter()
        .map(|q| {
            json!({
                "namespace": q.namespace,
                "scope_root_id": q.scope_root_id,
                "skill_id": q.skill_id,
                "reason_code": q.reason.wire_code(),
                "message": q.message,
            })
        })
        .collect()
}

fn status(report: AliasStatusReport) -> Value {
    let active: Vec<Value> = report
        .active
        .iter()
        .map(|e| {
            json!({
                "namespace": e.namespace,
                "scope_root_id": e.scope_root_id,
                "skill_id": e.skill_id,
                "expected_text_digest": e.expected_text_digest,
                "aliases": e.aliases,
                "roles": e.roles,
                "domain": e.domain,
                "evidence_status": e.evidence_status.as_str(),
                "approved_at_ms": e.approved_at_ms,
                "alias_digest": e.alias_digest,
            })
        })
        .collect();
    json!({
        "schema_version": "1",
        "enabled": report.enabled,
        "overlay_path": report.overlay_path,
        "exists": report.exists,
        "overlay_schema_version": report.schema_version,
        "alias_set_digest": report.alias_set_digest,
        "active_count": active.len(),
        "quarantined_count": report.quarantined.len(),
        "active": active,
        "quarantined": quarantined_json(&report.quarantined),
        "ambiguous_namespaces": report.ambiguous_namespaces,
    }
    )
}

fn plan_json(plan: AliasPlanReport) -> Value {
    json!({
        "schema_version": "1",
        "status": "planned",
        "plan_id": plan.plan_id.as_str(),
        "overlay_path": plan.overlay_path,
        "pre_image_sha256": plan.pre_image_sha256,
        "post_image_sha256": plan.post_image_sha256,
        "diff": plan.diff,
        "proposed_content": plan.proposed_content,
        "alias_set_digest": plan.alias_set_digest,
        "active_count": plan.active_count,
        "quarantined": quarantined_json(&plan.quarantined),
    })
}

fn apply_json(outcome: AliasApplyOutcome) -> Value {
    json!({
        "schema_version": "1",
        "status": "applied",
        "plan_id": outcome.plan_id.as_str(),
        "backup_id": outcome.backup_id,
        "pre_image_sha256": outcome.pre_image_sha256,
        "post_image_sha256": outcome.post_image_sha256,
        "catalog_revision": outcome.catalog_revision,
        "alias_set_digest": outcome.alias_set_digest,
        "active_count": outcome.active_count,
        "quarantined": quarantined_json(&outcome.quarantined),
    })
}

fn rollback(
    deps: &AliasesDeps<'_>,
    roots: &[skill_issue_application::ports::ScopedSkillRoot],
    backup_id: Option<&str>,
    confirm: bool,
) -> Result<Value, Failure> {
    if confirm && backup_id.is_none() {
        return Err(Failure::usage("Confirmed rollback requires --backup-id"));
    }
    let restored = rollback_alias_overlay(deps, roots, backup_id, confirm)?.ok_or_else(|| {
        Failure::new(
            4,
            "BACKUP_NOT_FOUND",
            "Backup did not match the live central alias overlay",
        )
    })?;
    if restored.applied {
        return Ok(json!({
            "schema_version": "1",
            "status": "rolled_back",
            "backup_id": restored.backup_id,
        }));
    }
    let mut failure = Failure::new(
        6,
        "GUARDED_WRITE_REQUIRED",
        &format!(
            "Confirm backup {} to restore post-image {}",
            restored.backup_id, restored.digests.post_image_sha256
        ),
    );
    failure.envelope["error"]["details"] = json!({
        "backup_id": restored.backup_id,
        "pre_image_sha256": restored.digests.pre_image_sha256,
        "post_image_sha256": restored.digests.post_image_sha256,
    });
    Err(failure)
}

fn resolve_export_path(path: &Path) -> Result<PathBuf, Failure> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let parent = abs
        .parent()
        .ok_or_else(|| Failure::usage("Export destination must have a parent directory"))?;
    let name = abs
        .file_name()
        .ok_or_else(|| Failure::usage("Export destination must include a filename"))?;
    let canonical_parent = dunce::canonicalize(parent).map_err(|_| {
        Failure::usage("Export destination parent directory does not exist or is unreadable")
    })?;
    Ok(canonical_parent.join(name))
}

fn protected_prefixes(runtime: &Runtime, deps: &AliasesDeps<'_>) -> Vec<PathBuf> {
    let mut protected = vec![
        runtime.local.paths.config_file.clone(),
        runtime.local.paths.aliases_file.clone(),
        PathBuf::from(deps.overlay.overlay_path()),
        runtime.local.paths.backups_dir.clone(),
        runtime.local.paths.cache_dir.clone(),
        runtime.local.paths.state_db.clone(),
    ];
    if let Some(cfg_dir) = runtime.local.paths.config_file.parent() {
        protected.push(cfg_dir.to_path_buf());
    }
    for root in &runtime.roots {
        protected.push(PathBuf::from(&root.root_path));
    }
    protected.push(PathBuf::from(&runtime.global_root.root_path));
    protected
        .into_iter()
        .map(|p| dunce::canonicalize(&p).unwrap_or(p))
        .collect()
}

fn check_export_target(
    runtime: &Runtime,
    deps: &AliasesDeps<'_>,
    resolved: &Path,
) -> Result<(), Failure> {
    for protected in protected_prefixes(runtime, deps) {
        if resolved.starts_with(&protected) {
            return Err(Failure::new(
                6,
                "GUARDED_WRITE_REQUIRED",
                "Refusing to export alias overlay into a protected skill root, config, overlay, backup, cache, or state path",
            ));
        }
    }
    match fs::symlink_metadata(resolved) {
        Ok(_) => Err(Failure::new(
            6,
            "GUARDED_WRITE_REQUIRED",
            "Export destination already exists; refusing to overwrite existing file or symlink",
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn write_exclusive_export(
    runtime: &Runtime,
    deps: &AliasesDeps<'_>,
    dest: &Path,
    bytes: &[u8],
) -> Result<(), Failure> {
    let resolved = resolve_export_path(dest)?;
    check_export_target(runtime, deps, &resolved)?;
    let mut file = create_export(&resolved)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn create_export(resolved: &Path) -> Result<File, Failure> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(resolved)
        .map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                Failure::new(
                    6,
                    "GUARDED_WRITE_REQUIRED",
                    "Export destination already exists; refusing to overwrite existing file or symlink",
                )
            } else {
                Failure::from(err)
            }
        })
}

fn export(
    runtime: &Runtime,
    deps: &AliasesDeps<'_>,
    out: Option<PathBuf>,
    as_json: bool,
) -> Result<ResultOutput, Failure> {
    let (file, rendered) = export_alias_overlay(deps)?;
    if let Some(path) = out {
        write_exclusive_export(runtime, deps, &path, rendered.as_bytes())?;
        return Ok(json!({
            "schema_version": "1",
            "exported": true,
            "path": path,
            "entry_count": file.entries.len(),
        })
        .into());
    }
    if as_json {
        return Ok(json!({
            "schema_version": "1",
            "overlay_schema_version": file.schema_version,
            "entry_count": file.entries.len(),
            "toml": rendered,
        })
        .into());
    }
    Ok(ResultOutput::Text(rendered))
}

struct ImportParams {
    file: PathBuf,
    apply: bool,
    plan_id: Option<String>,
    expect_sha256: Option<String>,
    confirm_maintenance: bool,
}

fn import_overlay(
    deps: &AliasesDeps<'_>,
    roots: &[skill_issue_application::ports::ScopedSkillRoot],
    params: ImportParams,
) -> Result<Value, Failure> {
    let raw = fs::read_to_string(&params.file)?;
    if !params.apply {
        return Ok(plan_json(plan_alias_import(deps, roots, &raw)?));
    }
    let guard = AliasApplyGuard {
        plan_id: params.plan_id.unwrap_or_default().into(),
        expected_sha256: params.expect_sha256.unwrap_or_default(),
        confirm_maintenance: params.confirm_maintenance,
    };
    Ok(apply_json(apply_alias_import(deps, roots, &raw, &guard)?))
}
