//! Offline zero-network `skill-issue library audit` and shared JSON serializer.

use std::path::PathBuf;

use serde_json::{Value, json};
use skill_issue_application::{library::GovernanceAuditReport, ports::IndexedSkillRecord};
use skill_issue_domain::governance::{CompiledAliasEntry, QuarantinedAliasEntry};

use crate::{
    output::{Failure, ResultOutput},
    runtime::{Local, Runtime},
};

pub(crate) fn run(project_root: Option<PathBuf>) -> Result<ResultOutput, Failure> {
    let runtime = Runtime::open(Local::discover()?)?;
    let project = match project_root {
        Some(path) => crate::project::resolve_project_root(&path)?
            .into_os_string()
            .into_string()
            .map_err(|_| Failure::usage("Project root path must be valid UTF-8"))?,
        None => runtime.project().to_owned(),
    };
    let report = runtime.audit(&project)?;
    Ok(audit_report_json(&report).into())
}

/// Shared governance fields appended to catalog skill items in audit, `/api/v1/skills`,
/// `/api/v1/snapshot`, and `/api/v1/status`.
pub(crate) fn skill_governance_fields(record: &IndexedSkillRecord) -> Value {
    let text_digest = if record.governance.text_digest.is_empty() {
        record.digest.as_str()
    } else {
        record.governance.text_digest.as_str()
    };
    json!({
        "text_digest": text_digest,
        "roles": record.governance.roles,
        "domain": record.governance.domain,
        "scope_tier": record.governance.scope_tier.as_str(),
        "effective_aliases": record.governance.effective_aliases,
        "overlay_status": record.governance.overlay_status.as_str(),
        "evidence_status": record.governance.evidence_status.map(|s| s.as_str()),
    })
}

fn compiled_entry_json(entry: &CompiledAliasEntry) -> Value {
    json!({
        "namespace": entry.namespace,
        "scope_root_id": entry.scope_root_id,
        "skill_id": entry.skill_id,
        "expected_text_digest": entry.expected_text_digest,
        "aliases": entry.aliases,
        "roles": entry.roles,
        "domain": entry.domain,
        "evidence_status": entry.evidence_status.as_str(),
        "approved_at_ms": entry.approved_at_ms,
        "alias_digest": entry.alias_digest,
    })
}

fn quarantined_entry_json(entry: &QuarantinedAliasEntry) -> Value {
    json!({
        "namespace": entry.namespace,
        "scope_root_id": entry.scope_root_id,
        "skill_id": entry.skill_id,
        "reason_code": entry.reason.wire_code(),
        "message": entry.message,
    })
}

fn blockers_json(report: &GovernanceAuditReport) -> Vec<Value> {
    report
        .blockers
        .iter()
        .map(|b| {
            json!({
                "kind": b.kind,
                "scope_root_id": b.scope_root_id,
                "namespace": b.namespace,
                "skill_id": b.skill_id,
                "path": b.path,
                "code": b.code,
                "message": b.message,
            })
        })
        .collect()
}

fn collisions_json(report: &GovernanceAuditReport) -> Vec<Value> {
    report
        .collisions
        .iter()
        .map(|c| {
            json!({
                "scope_root_a": c.scope_root_a,
                "skill_a": c.skill_a,
                "scope_root_b": c.scope_root_b,
                "skill_b": c.skill_b,
                "relation": c.relation.as_str(),
                "overlap_bps": c.overlap_bps,
                "shared_terms": c.shared_terms,
                "shared_keywords": c.shared_keywords,
                "reason": c.reason,
            })
        })
        .collect()
}

fn hygiene_json(report: &GovernanceAuditReport) -> Value {
    let by_code: Vec<Value> = report
        .hygiene
        .by_code
        .iter()
        .map(|g| {
            json!({
                "code": g.code.wire_code(),
                "total_count": g.total_count,
                "unique_files": g.unique_files,
                "sample_paths": g.sample_paths,
            })
        })
        .collect();
    json!({
        "total_warnings": report.hygiene.total_warnings,
        "unique_affected_files": report.hygiene.unique_affected_files,
        "by_code": by_code,
    })
}

fn facets_json(report: &GovernanceAuditReport) -> Value {
    let skills: Vec<Value> = report
        .facets
        .skills
        .iter()
        .map(|rec| {
            let mut base = json!({
                "scope_root_id": rec.key.scope_root_id,
                "skill_id": rec.key.skill_id,
                "path": rec.rel_path,
                "name": rec.name,
                "content_fingerprint": rec.key.version_hash,
            });
            if let (Some(dst), Some(src)) = (
                base.as_object_mut(),
                skill_governance_fields(rec).as_object(),
            ) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            }
            base
        })
        .collect();
    json!({
        "by_scope_tier": report.facets.by_scope_tier,
        "by_domain": report.facets.by_domain,
        "by_role": report.facets.by_role,
        "canonical_domains": report.facets.canonical_domains,
        "healthy_skills": report.facets.healthy_skills,
        "affected_skills": report.facets.affected_skills,
        "skills": skills,
    })
}

fn overlay_json(report: &GovernanceAuditReport) -> Value {
    let active: Vec<Value> = report
        .overlay
        .active
        .iter()
        .map(compiled_entry_json)
        .collect();
    let quarantined: Vec<Value> = report
        .overlay
        .quarantined
        .iter()
        .map(quarantined_entry_json)
        .collect();
    json!({
        "enabled": report.overlay.enabled,
        "refresh_required": report.overlay.refresh_required,
        "file_path": report.overlay.file_path,
        "schema_version": report.overlay.schema_version,
        "alias_set_digest": report.overlay.alias_set_digest,
        "active_count": report.overlay.active_count,
        "quarantined_count": report.overlay.quarantined_count,
        "evidence_breakdown": {
            "operator_reviewed_untested": report.overlay.evidence_breakdown.operator_reviewed_untested,
            "local_replay_verified": report.overlay.evidence_breakdown.local_replay_verified,
            "stale_unverified": report.overlay.evidence_breakdown.stale_unverified,
        },
        "active": active,
        "quarantined": quarantined,
    })
}

fn observations_json(report: &GovernanceAuditReport) -> Value {
    let by_scope: Vec<Value> = report
        .observations
        .by_scope
        .iter()
        .map(|o| {
            json!({
                "project_root": o.project_root,
                "harness_id": o.harness_id,
                "capability": o.capability,
                "context_generation": o.context_generation,
                "session_count": o.session_count,
                "delivered_bindings": o.bindings.delivered,
                "recommended_bindings": o.bindings.recommended,
                "unknown_bindings": o.bindings.unknown,
                "pinned_count": o.pinned_count,
                "muted_count": o.muted_count,
            })
        })
        .collect();
    json!({
        "advisory_only": report.observations.advisory_only,
        "disclaimer": report.observations.disclaimer,
        "total_sessions": report.observations.total_sessions,
        "by_scope": by_scope,
    })
}

/// Serializes `GovernanceAuditReport` into the frozen Phase 1A/1B JSON contract.
pub(crate) fn audit_report_json(report: &GovernanceAuditReport) -> Value {
    json!({
        "schema_version": "1",
        "project_root": report.project_root,
        "catalog_revision": report.catalog_revision,
        "alias_set_digest": report.alias_set_digest,
        "blockers": blockers_json(report),
        "collisions": collisions_json(report),
        "hygiene": hygiene_json(report),
        "facets": facets_json(report),
        "overlay": overlay_json(report),
        "observations": observations_json(report),
    })
}
