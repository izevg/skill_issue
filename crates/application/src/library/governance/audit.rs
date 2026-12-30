//! Offline, deterministic, zero-network governance audit across active visible winners.

use std::collections::{BTreeMap, BTreeSet};

use skill_issue_domain::governance::{
    AuditSkillInput, CANONICAL_DOMAINS, CollisionCandidate, CompiledAliasEntry,
    EffectiveEvidenceStatus, HygieneSummary, OVERLAY_SCHEMA_VERSION, OverlayCompilation,
    QuarantinedAliasEntry, aggregate_hygiene, detect_scope_collisions,
};
use skill_issue_domain::safety::SkillIssueSeverity;

use super::compile::{compile_from_live_digests, empty_alias_set_digest};
use crate::ApplicationError;
use crate::ports::{
    AliasOverlayStorePort, GovernanceAuditSnapshot, GovernanceScopeObservation, IndexedSkillRecord,
    LibraryFsPort, RootKind, ScopedSkillRoot, SkillIssueRecord, StateStorePort,
};

/// Advisory disclaimer attached to session observation denominators.
pub const OBSERVATION_DISCLAIMER: &str =
    "Advisory session observations only; no causal relevance or automatic mutation is inferred.";

/// Injected read-only ports for offline governance audit (zero scorer/network ports).
pub struct AuditDeps<'a> {
    pub store: &'a dyn StateStorePort,
    pub fs: &'a dyn LibraryFsPort,
    pub overlay: Option<&'a dyn AliasOverlayStorePort>,
}

/// Structured governance blocker item (invalid frontmatter, containment, quarantine, ambiguity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GovernanceBlocker {
    pub kind: String,
    pub scope_root_id: Option<String>,
    pub namespace: Option<String>,
    pub skill_id: Option<String>,
    pub path: Option<String>,
    pub code: String,
    pub message: String,
}

/// Breakdown of active overlay entries by evaluated evidence tier.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvidenceBreakdown {
    pub operator_reviewed_untested: usize,
    pub local_replay_verified: usize,
    pub stale_unverified: usize,
}

/// Overlay status section included in `library audit` and `GET /api/v1/governance`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditOverlayReport {
    pub enabled: bool,
    pub refresh_required: bool,
    pub file_path: String,
    pub schema_version: u32,
    pub alias_set_digest: String,
    pub active_count: usize,
    pub quarantined_count: usize,
    pub evidence_breakdown: EvidenceBreakdown,
    pub active: Vec<CompiledAliasEntry>,
    pub quarantined: Vec<QuarantinedAliasEntry>,
}

/// Advisory facet counts and per-skill metadata across active visible winners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditFacetsReport {
    pub by_scope_tier: BTreeMap<String, usize>,
    pub by_domain: BTreeMap<String, usize>,
    pub by_role: BTreeMap<String, usize>,
    pub canonical_domains: Vec<String>,
    pub skills: Vec<IndexedSkillRecord>,
}

/// Advisory-only session observations grouped by scope, harness, capability, and generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GovernanceObservationsReport {
    pub advisory_only: bool,
    pub disclaimer: String,
    pub total_sessions: usize,
    pub by_scope: Vec<GovernanceScopeObservation>,
}

/// Complete offline governance report for one resolved project scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GovernanceAuditReport {
    pub project_root: String,
    pub catalog_revision: u64,
    pub alias_set_digest: String,
    pub blockers: Vec<GovernanceBlocker>,
    pub collisions: Vec<CollisionCandidate>,
    pub hygiene: HygieneSummary,
    pub facets: AuditFacetsReport,
    pub overlay: AuditOverlayReport,
    pub observations: GovernanceObservationsReport,
}

fn visible_root_ids(roots: &[ScopedSkillRoot], project_root: &str) -> BTreeSet<String> {
    roots
        .iter()
        .filter(|root| match root.scope_kind {
            RootKind::Global => true,
            RootKind::Extra => root
                .project_key
                .as_deref()
                .is_none_or(|key| key == project_root),
            RootKind::Project => root.project_key.as_deref() == Some(project_root),
        })
        .map(|root| root.scope_root_id.clone())
        .collect()
}

fn to_audit_input(rec: &IndexedSkillRecord) -> AuditSkillInput {
    AuditSkillInput {
        scope_root_id: rec.key.scope_root_id.clone(),
        skill_id: rec.key.skill_id.clone(),
        name: rec.name.clone(),
        description: rec.description.clone(),
        keywords: rec.keywords.clone(),
        effective_aliases: rec.governance.effective_aliases.clone(),
        roles: rec.governance.roles.clone(),
        domain: rec.governance.domain.clone(),
        requires: rec.requires.iter().map(|(_, id)| id.clone()).collect(),
        conflicts_with: rec
            .conflicts_with
            .iter()
            .map(|(_, id)| id.clone())
            .collect(),
    }
}

fn build_facets_report(winners: Vec<IndexedSkillRecord>) -> AuditFacetsReport {
    let mut by_scope_tier = BTreeMap::new();
    let mut by_domain = BTreeMap::new();
    let mut by_role = BTreeMap::new();
    for rec in &winners {
        *by_scope_tier
            .entry(rec.governance.scope_tier.as_str().to_owned())
            .or_insert(0) += 1;
        let domain_key = rec
            .governance
            .domain
            .clone()
            .unwrap_or_else(|| "unassigned".to_owned());
        *by_domain.entry(domain_key).or_insert(0) += 1;
        for role in &rec.governance.roles {
            *by_role.entry(role.clone()).or_insert(0) += 1;
        }
    }
    AuditFacetsReport {
        by_scope_tier,
        by_domain,
        by_role,
        canonical_domains: CANONICAL_DOMAINS
            .iter()
            .map(|&name| name.to_owned())
            .collect(),
        skills: winners,
    }
}

fn collect_issue_blockers(issues: &[SkillIssueRecord], blockers: &mut Vec<GovernanceBlocker>) {
    for issue in issues {
        if issue.severity != SkillIssueSeverity::Error {
            continue;
        }
        blockers.push(GovernanceBlocker {
            kind: "invalid_frontmatter".into(),
            scope_root_id: Some(issue.scope_root_id.clone()),
            namespace: None,
            skill_id: issue.skill_id.clone(),
            path: Some(issue.path.clone()),
            code: issue.code.wire_code().to_owned(),
            message: issue.message.clone(),
        });
    }
}

fn empty_overlay_report(file_path: String, alias_set_digest: String) -> AuditOverlayReport {
    AuditOverlayReport {
        enabled: false,
        refresh_required: false,
        file_path,
        schema_version: OVERLAY_SCHEMA_VERSION,
        alias_set_digest,
        active_count: 0,
        quarantined_count: 0,
        evidence_breakdown: EvidenceBreakdown::default(),
        active: Vec::new(),
        quarantined: Vec::new(),
    }
}

fn scoped_overlay_views(
    compiled: &OverlayCompilation,
    visible_roots: &BTreeSet<String>,
    visible_slots: &BTreeSet<(String, String)>,
) -> (
    Vec<CompiledAliasEntry>,
    Vec<QuarantinedAliasEntry>,
    BTreeSet<String>,
) {
    let scoped_ambiguous: BTreeSet<String> = compiled
        .ambiguous_namespaces
        .iter()
        .filter(|(_, roots)| roots.iter().any(|root_id| visible_roots.contains(root_id)))
        .map(|(ns, _)| ns.clone())
        .collect();
    let active: Vec<CompiledAliasEntry> = compiled
        .active
        .iter()
        .filter(|(slot, _)| visible_slots.contains(*slot))
        .map(|(_, entry)| entry.clone())
        .collect();
    let quarantined: Vec<QuarantinedAliasEntry> = compiled
        .quarantined
        .iter()
        .filter(|item| match item.scope_root_id.as_deref() {
            Some(root_id) => visible_roots.contains(root_id),
            None if compiled.ambiguous_namespaces.contains_key(&item.namespace) => {
                scoped_ambiguous.contains(&item.namespace)
            }
            None => true,
        })
        .cloned()
        .collect();
    (active, quarantined, scoped_ambiguous)
}

fn collect_scoped_overlay_blockers(
    scoped_ambiguous: &BTreeSet<String>,
    quarantined: &[QuarantinedAliasEntry],
    blockers: &mut Vec<GovernanceBlocker>,
) {
    for ns in scoped_ambiguous {
        blockers.push(GovernanceBlocker {
            kind: "ambiguous_namespace".into(),
            scope_root_id: None,
            namespace: Some(ns.clone()),
            skill_id: None,
            path: None,
            code: "AMBIGUOUS_NAMESPACE".into(),
            message: format!("portable namespace '{ns}' maps ambiguously to multiple roots"),
        });
    }
    for item in quarantined {
        blockers.push(GovernanceBlocker {
            kind: "quarantined_overlay".into(),
            scope_root_id: item.scope_root_id.clone(),
            namespace: Some(item.namespace.clone()),
            skill_id: Some(item.skill_id.clone()),
            path: None,
            code: item.reason.wire_code().to_owned(),
            message: item.message.clone(),
        });
    }
}

fn count_evidence(active: &[CompiledAliasEntry]) -> EvidenceBreakdown {
    let mut breakdown = EvidenceBreakdown::default();
    for entry in active {
        match entry.evidence_status {
            EffectiveEvidenceStatus::OperatorReviewedUntested => {
                breakdown.operator_reviewed_untested += 1;
            }
            EffectiveEvidenceStatus::LocalReplayVerified => breakdown.local_replay_verified += 1,
            EffectiveEvidenceStatus::StaleUnverified => breakdown.stale_unverified += 1,
        }
    }
    breakdown
}

struct ScopeFilter<'a> {
    all_roots: &'a [ScopedSkillRoot],
    visible_roots: &'a BTreeSet<String>,
    visible_slots: &'a BTreeSet<(String, String)>,
}

fn build_overlay_report(
    deps: &AuditDeps<'_>,
    snapshot: &GovernanceAuditSnapshot,
    scope: &ScopeFilter<'_>,
    overlay_enabled: bool,
    blockers: &mut Vec<GovernanceBlocker>,
) -> Result<AuditOverlayReport, ApplicationError> {
    let empty_digest = empty_alias_set_digest(|b| deps.fs.sha256_hex(b));
    let Some(overlay_port) = deps.overlay.filter(|_| overlay_enabled) else {
        return Ok(empty_overlay_report(String::new(), empty_digest));
    };
    let Some(compiled) = &snapshot.overlay else {
        if !snapshot.alias_set_digest.is_empty() && snapshot.alias_set_digest != empty_digest {
            return Err(ApplicationError::StoreUnavailable(
                "Refresh required for pre-publication overlay".into(),
            ));
        }
        let mut report = empty_overlay_report(overlay_port.overlay_path().to_owned(), empty_digest);
        report.enabled = true;
        report.refresh_required = true;
        return Ok(report);
    };
    // Compare the pending decision only. Every returned entry and diagnostic is published.
    let snap = overlay_port.read_overlay()?;
    let pending = compile_from_live_digests(
        &snap.parsed,
        scope.all_roots,
        &snapshot.all_active_skills,
        snapshot.replay_attestation.as_ref(),
        |b| overlay_port.sha256_hex(b),
    );
    let (active, quarantined, scoped_ambiguous) =
        scoped_overlay_views(compiled, scope.visible_roots, scope.visible_slots);
    collect_scoped_overlay_blockers(&scoped_ambiguous, &quarantined, blockers);
    Ok(AuditOverlayReport {
        enabled: true,
        refresh_required: pending != *compiled,
        file_path: overlay_port.overlay_path().to_owned(),
        schema_version: compiled.schema_version,
        alias_set_digest: snapshot.alias_set_digest.clone(),
        active_count: active.len(),
        quarantined_count: quarantined.len(),
        evidence_breakdown: count_evidence(&active),
        active,
        quarantined,
    })
}

/// Executes an offline, deterministic, zero-network governance audit for `project_root`.
pub fn audit_library(
    deps: &AuditDeps<'_>,
    roots: &[ScopedSkillRoot],
    project_root: &str,
    overlay_enabled: bool,
) -> Result<GovernanceAuditReport, ApplicationError> {
    let snapshot = deps.store.load_governance_audit_snapshot(project_root)?;
    let all_roots = if snapshot.all_roots.is_empty() {
        roots
    } else {
        &snapshot.all_roots
    };
    let visible_roots = visible_root_ids(all_roots, project_root);
    let visible_slots: BTreeSet<(String, String)> = snapshot
        .visible_winners
        .iter()
        .map(|rec| rec.key.slot_id())
        .collect();
    let issues: Vec<SkillIssueRecord> = snapshot
        .issues
        .iter()
        .filter(|issue| visible_roots.contains(&issue.scope_root_id))
        .cloned()
        .collect();
    let mut blockers = Vec::new();
    collect_issue_blockers(&issues, &mut blockers);
    let scope = ScopeFilter {
        all_roots,
        visible_roots: &visible_roots,
        visible_slots: &visible_slots,
    };
    let overlay = build_overlay_report(deps, &snapshot, &scope, overlay_enabled, &mut blockers)?;
    let audit_inputs: Vec<AuditSkillInput> = snapshot
        .visible_winners
        .iter()
        .map(to_audit_input)
        .collect();
    let collisions = detect_scope_collisions(&audit_inputs);
    let hygiene = aggregate_hygiene(issues.iter().map(|i| {
        (
            i.scope_root_id.as_str(),
            i.path.as_str(),
            i.severity,
            i.code,
        )
    }));
    let total_sessions = snapshot
        .observations
        .iter()
        .map(|row| row.session_count)
        .sum();
    let alias_set_digest = if snapshot.alias_set_digest.is_empty() {
        overlay.alias_set_digest.clone()
    } else {
        snapshot.alias_set_digest
    };
    Ok(GovernanceAuditReport {
        project_root: project_root.to_owned(),
        catalog_revision: snapshot.catalog_revision,
        alias_set_digest,
        blockers,
        collisions,
        hygiene,
        facets: build_facets_report(snapshot.visible_winners),
        overlay,
        observations: GovernanceObservationsReport {
            advisory_only: true,
            disclaimer: OBSERVATION_DISCLAIMER.to_owned(),
            total_sessions,
            by_scope: snapshot.observations,
        },
    })
}
