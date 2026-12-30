//! Overlay mutation planning, schema validation, and canonical plan digest binding.

use skill_issue_domain::governance::{
    AliasOverlayEntry, AliasOverlayFile, OVERLAY_SCHEMA_VERSION, OverlayCompilation,
    normalize_aliases, normalize_domain, normalize_roles,
};

use super::super::compile::{compile_library_overlay, namespace_bindings_for_roots, unified_diff};
use super::{AliasPlanReport, AliasUpsertInput, AliasesDeps};
use crate::ApplicationError;
use crate::library::index::scan_winning_records;
use crate::ports::{
    AliasOverlayStorePort, IndexedSkillRecord, LocalReplayAttestation, RepairPlanId,
    ScopedSkillRoot, StoredOverlaySnapshot,
};

#[derive(Clone, Copy)]
pub(super) enum PlanDigestMode<'a> {
    UpsertTarget(&'a str, &'a str),
    ExactImport,
}

pub(super) struct PreparedChange {
    pub(super) snap: StoredOverlaySnapshot,
    pub(super) attestation: Option<LocalReplayAttestation>,
    pub(super) next_file: AliasOverlayFile,
    pub(super) plan: AliasPlanReport,
}

/// Computes a dry-run preview plan for upserting one portable alias entry.
pub fn plan_alias_upsert(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    input: &AliasUpsertInput,
) -> Result<AliasPlanReport, ApplicationError> {
    Ok(prepare_upsert(deps, roots, input)?.plan)
}

/// Validates an untrusted imported overlay file and builds a dry-run preview plan.
pub fn plan_alias_import(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    raw_untrusted: &str,
) -> Result<AliasPlanReport, ApplicationError> {
    Ok(prepare_import(deps, roots, raw_untrusted)?.plan)
}

pub(super) fn prepare_upsert(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    input: &AliasUpsertInput,
) -> Result<PreparedChange, ApplicationError> {
    let snap = deps.overlay.read_overlay()?;
    let (records, _, _) = scan_winning_records(deps.fs, roots)?;
    let attestation = deps.store.load_local_replay_attestation()?;
    let next_file = build_upserted_file(&snap.parsed, roots, &records, input, deps.clock.now_ms())?;
    let mode = PlanDigestMode::UpsertTarget(&input.namespace, &input.skill_id);
    let plan = build_plan(
        deps,
        roots,
        &records,
        (&snap, &next_file, attestation.as_ref()),
        mode,
    )?;
    Ok(PreparedChange {
        snap,
        attestation,
        next_file,
        plan,
    })
}

pub(super) fn prepare_import(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    raw_untrusted: &str,
) -> Result<PreparedChange, ApplicationError> {
    let snap = deps.overlay.read_overlay()?;
    let next_file = deps.overlay.parse_untrusted_overlay(raw_untrusted)?;
    if next_file.schema_version != OVERLAY_SCHEMA_VERSION {
        return Err(ApplicationError::InvalidArgs(format!(
            "Unsupported imported overlay schema_version {}",
            next_file.schema_version
        )));
    }
    let (records, _, _) = scan_winning_records(deps.fs, roots)?;
    let attestation = deps.store.load_local_replay_attestation()?;
    let plan = build_plan(
        deps,
        roots,
        &records,
        (&snap, &next_file, attestation.as_ref()),
        PlanDigestMode::ExactImport,
    )?;
    Ok(PreparedChange {
        snap,
        attestation,
        next_file,
        plan,
    })
}

fn resolve_unique_root(
    roots: &[ScopedSkillRoot],
    namespace: &str,
) -> Result<String, ApplicationError> {
    let matching: Vec<String> = namespace_bindings_for_roots(roots)
        .into_iter()
        .filter(|b| b.namespace == namespace)
        .map(|b| b.scope_root_id)
        .collect();
    match matching.as_slice() {
        [only] => Ok(only.clone()),
        [] => Err(ApplicationError::InvalidArgs(format!(
            "Portable namespace '{namespace}' is not mapped to any trusted root"
        ))),
        _ => Err(ApplicationError::InvalidArgs(format!(
            "Portable namespace '{namespace}' is ambiguously mapped to multiple roots"
        ))),
    }
}

fn validate_upsert_source(current: &AliasOverlayFile) -> Result<(), ApplicationError> {
    if current.schema_version != OVERLAY_SCHEMA_VERSION {
        return Err(ApplicationError::InvalidArgs(format!(
            "Cannot upsert into unsupported overlay schema_version {}; migrate or replace explicitly",
            current.schema_version
        )));
    }
    if !current.malformed_entries.is_empty() {
        return Err(ApplicationError::InvalidArgs(
            "Cannot upsert while central alias overlay has malformed entries; fix or replace explicitly"
                .into(),
        ));
    }
    Ok(())
}

fn build_upserted_file(
    current: &AliasOverlayFile,
    roots: &[ScopedSkillRoot],
    records: &[IndexedSkillRecord],
    input: &AliasUpsertInput,
    now_ms: u64,
) -> Result<AliasOverlayFile, ApplicationError> {
    validate_upsert_source(current)?;
    let root_id = resolve_unique_root(roots, &input.namespace)?;
    let live = records
        .iter()
        .find(|r| r.key.scope_root_id == root_id && r.key.skill_id == input.skill_id)
        .ok_or_else(|| ApplicationError::SkillNotFound(input.skill_id.clone()))?;
    let expected_text_digest = input
        .expected_text_digest
        .clone()
        .unwrap_or_else(|| live.digest.clone());
    if expected_text_digest != live.digest {
        return Err(ApplicationError::PreImageMismatch(format!(
            "expected_text_digest does not match live SKILL.md text digest for '{}'",
            input.skill_id
        )));
    }
    let aliases = normalize_aliases(&input.aliases)
        .ok_or_else(|| ApplicationError::InvalidArgs("Invalid alias list".into()))?;
    let roles = normalize_roles(&input.roles)
        .ok_or_else(|| ApplicationError::InvalidArgs("Invalid advisory roles".into()))?;
    let domain = normalize_domain(input.domain.as_deref())
        .ok_or_else(|| ApplicationError::InvalidArgs("Invalid advisory domain".into()))?;
    let mut next = current.clone();
    next.entries
        .retain(|e| !(e.namespace == input.namespace && e.skill_id == input.skill_id));
    next.entries.push(AliasOverlayEntry {
        namespace: input.namespace.clone(),
        skill_id: input.skill_id.clone(),
        expected_text_digest,
        aliases,
        roles,
        domain,
        evidence_status: input.evidence_status,
        approved_at_ms: now_ms.max(1),
        pins: input.pins.clone(),
    });
    next.entries
        .sort_by(|a, b| (&a.namespace, &a.skill_id).cmp(&(&b.namespace, &b.skill_id)));
    Ok(next)
}

fn compiled_decision_digest(
    overlay: &dyn AliasOverlayStorePort,
    compiled: &OverlayCompilation,
) -> String {
    let mut buf = format!(
        "decision-v2:{}:{}:{}:",
        compiled.alias_set_digest,
        compiled.active.len(),
        compiled.quarantined.len()
    );
    for entry in compiled.active.values() {
        buf.push_str(&format!(
            "A:{}:{}:{}:{};",
            entry.scope_root_id,
            entry.skill_id,
            entry.alias_digest,
            entry.evidence_status.as_str()
        ));
    }
    for q in &compiled.quarantined {
        buf.push_str(&format!(
            "Q:{}:{}:{};",
            q.namespace,
            q.skill_id,
            q.reason.wire_code()
        ));
    }
    overlay.sha256_hex(buf.as_bytes())
}

fn plan_image_digest(
    overlay: &dyn AliasOverlayStorePort,
    proposed_file: &AliasOverlayFile,
    post_sha256: &str,
    mode: PlanDigestMode<'_>,
) -> Result<String, ApplicationError> {
    match mode {
        PlanDigestMode::ExactImport => Ok(post_sha256.to_owned()),
        PlanDigestMode::UpsertTarget(ns, skill_id) => {
            let mut normalized = proposed_file.clone();
            for entry in &mut normalized.entries {
                if entry.namespace == ns && entry.skill_id == skill_id {
                    entry.approved_at_ms = u64::from(entry.approved_at_ms > 0);
                }
            }
            let rendered = overlay.render_overlay(&normalized)?;
            Ok(overlay.sha256_hex(rendered.as_bytes()))
        }
    }
}

fn build_plan(
    deps: &AliasesDeps<'_>,
    roots: &[ScopedSkillRoot],
    records: &[IndexedSkillRecord],
    inputs: (
        &StoredOverlaySnapshot,
        &AliasOverlayFile,
        Option<&LocalReplayAttestation>,
    ),
    mode: PlanDigestMode<'_>,
) -> Result<AliasPlanReport, ApplicationError> {
    let (snap, proposed_file, attestation) = inputs;
    let proposed_content = deps.overlay.render_overlay(proposed_file)?;
    let post_sha256 = deps.overlay.sha256_hex(proposed_content.as_bytes());
    let disabled = AliasOverlayFile::default();
    let effective = if deps.overlay_enabled {
        proposed_file
    } else {
        &disabled
    };
    let compiled = compile_library_overlay(effective, roots, records, attestation, |b| {
        deps.overlay.sha256_hex(b)
    });
    let image_sha = plan_image_digest(deps.overlay, proposed_file, &post_sha256, mode)?;
    let decision_sha = compiled_decision_digest(deps.overlay, &compiled);
    let plan_input = format!(
        "alias-overlay-v3:{}:{}:{}:{}:{image_sha}:{decision_sha}",
        deps.overlay_enabled,
        deps.overlay.overlay_path(),
        snap.exists,
        snap.sha256
    );
    let plan_id = RepairPlanId::from(deps.overlay.sha256_hex(plan_input.as_bytes()));
    Ok(AliasPlanReport {
        plan_id,
        overlay_path: deps.overlay.overlay_path().to_owned(),
        pre_image_sha256: snap.sha256.clone(),
        post_image_sha256: post_sha256,
        diff: unified_diff(
            deps.overlay.overlay_path(),
            &snap.raw_content,
            &proposed_content,
        ),
        proposed_content,
        alias_set_digest: compiled.alias_set_digest,
        active_count: compiled.active.len(),
        quarantined: compiled.quarantined,
    })
}
