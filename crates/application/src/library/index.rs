//! Library scanner and atomic catalog indexer with deterministic duplicate resolution.

use std::collections::{BTreeMap, BTreeSet};

use skill_issue_domain::governance::{
    AliasOverlayFile, DomainInferenceInput, OverlayStatus, QuarantinedAliasEntry,
    infer_advisory_domain,
};
use skill_issue_domain::safety::{SkillFrontmatter, SkillIssueCode, SkillIssueSeverity};
use skill_issue_domain::session::{ActiveCatalog, CatalogEntry, SkillKey};

use super::governance::{
    apply_overlay_to_records, compile_library_overlay, empty_alias_set_digest, scope_tier_for_kind,
};
use super::{RootPathLookup, duplicate_indices, duplicate_message, validate_raw_skill};
use crate::ApplicationError;
use crate::ports::{
    CatalogPublishOutcome, CatalogPublishRequest, IndexedSkillRecord, LibraryFsPort,
    LocalReplayAttestation, RawSkillFile, ScopedSkillRoot, SkillGovernanceMeta, SkillIssueRecord,
    StateStorePort,
};

/// Injected ports required to index configured trusted roots.
pub struct IndexDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Read-only filesystem scanner.
    pub fs: &'a dyn LibraryFsPort,
}

/// Summary returned after committing an atomic catalog update with optional alias overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexWithOverlaySummary {
    /// New catalog revision number.
    pub catalog_revision: u64,
    /// Total active winning skill records committed.
    pub indexed_skills: usize,
    /// Total validation diagnostics recorded (including duplicates).
    pub issue_count: usize,
    /// Number of candidate files rejected by containment checks.
    pub rejected_paths: usize,
    /// Active compiled `alias_set_digest`.
    pub alias_set_digest: String,
    /// Number of active overlay entries compiled into FTS5.
    pub active_aliases: usize,
    /// Overlay entries quarantined and excluded from FTS5.
    pub quarantined_aliases: Vec<QuarantinedAliasEntry>,
}

fn record_from_raw(
    root: &ScopedSkillRoot,
    raw: RawSkillFile,
    fm: SkillFrontmatter,
    resolved_id: String,
    recommendable: bool,
) -> (IndexedSkillRecord, CatalogEntry) {
    let key = SkillKey::new(
        root.scope_root_id.clone(),
        resolved_id,
        raw.content_fingerprint,
    );
    let name = fm.name.unwrap_or_else(|| key.skill_id.clone());
    let description = fm.description.unwrap_or_default();
    let version = fm.version.unwrap_or_else(|| "0.0.0".to_string());
    let workflow_only = fm.tags.iter().any(|t| t == "workflow");
    let requires = fm
        .requires
        .into_iter()
        .map(|id| (root.scope_root_id.clone(), id))
        .collect();
    let conflicts_with = fm
        .conflicts_with
        .into_iter()
        .map(|id| (root.scope_root_id.clone(), id))
        .collect();
    let entry = CatalogEntry {
        key: key.clone(),
        digest: raw.file_sha256.clone(),
        bytes: raw.bytes,
        available: true,
        scope_priority: root.priority,
        project_key: root.project_key.clone(),
        rel_path: raw.rel_path.clone(),
    };
    let text_digest = raw.file_sha256.clone();
    let domain = fm.domain.or_else(|| {
        infer_advisory_domain(&DomainInferenceInput {
            rel_path: &raw.rel_path,
            skill_id: &key.skill_id,
            description: &description,
            keywords: &fm.keywords,
            tags: &fm.tags,
        })
    });
    let governance = SkillGovernanceMeta {
        text_digest,
        roles: fm.roles,
        domain,
        scope_tier: scope_tier_for_kind(root.scope_kind),
        effective_aliases: Vec::new(),
        overlay_status: OverlayStatus::None,
        evidence_status: None,
    };
    let record = IndexedSkillRecord {
        key,
        rel_path: raw.rel_path,
        scope_priority: root.priority,
        name,
        description,
        version,
        keywords: fm.keywords,
        tags: fm.tags,
        requires,
        conflicts_with,
        workflow_only,
        pinned: false,
        muted: false,
        digest: raw.file_sha256,
        bytes: raw.bytes,
        available: true,
        recommendable,
        token_estimate: raw.bytes.div_ceil(4),
        resource_count: raw.resources.len(),
        resources: raw.resources,
        governance,
    };
    (record, entry)
}

fn dup_issue(loser: &IndexedSkillRecord, winner: &IndexedSkillRecord) -> SkillIssueRecord {
    SkillIssueRecord {
        scope_root_id: loser.key.scope_root_id.clone(),
        path: loser.rel_path.clone(),
        skill_id: Some(loser.key.skill_id.clone()),
        severity: SkillIssueSeverity::Error,
        code: SkillIssueCode::DuplicateSkillId,
        message: duplicate_message(&loser.key.skill_id, &winner.rel_path),
        pre_image_sha256: loser.digest.clone(),
    }
}

fn scan_one_root(
    fs: &dyn LibraryFsPort,
    root: &ScopedSkillRoot,
    scanned: &mut Vec<(IndexedSkillRecord, CatalogEntry)>,
    issues_map: &mut BTreeMap<String, Vec<SkillIssueRecord>>,
) -> Result<usize, ApplicationError> {
    let mut rejected = 0_usize;
    let (raw_files, scan_issues) = fs.scan_root_with_issues(root)?;
    issues_map
        .entry(root.scope_root_id.clone())
        .or_default()
        .extend(scan_issues);
    let mut lookup = RootPathLookup::new(fs, root, &raw_files);
    for raw in raw_files {
        let Some(report) = validate_raw_skill(&raw, &mut lookup)? else {
            rejected += 1;
            continue;
        };
        let root_issues = issues_map.entry(root.scope_root_id.clone()).or_default();
        for diag in &report.diagnostics {
            root_issues.push(SkillIssueRecord {
                scope_root_id: root.scope_root_id.clone(),
                path: raw.rel_path.clone(),
                skill_id: Some(report.resolved_id.clone()),
                severity: diag.severity,
                code: diag.code,
                message: diag.message.clone(),
                pre_image_sha256: raw.file_sha256.clone(),
            });
        }
        if report
            .diagnostics
            .iter()
            .any(|d| d.severity == SkillIssueSeverity::Error)
        {
            continue;
        }
        let fm = report.frontmatter.unwrap_or_default();
        let (rec, entry) = record_from_raw(root, raw, fm, report.resolved_id, report.recommendable);
        scanned.push((rec, entry));
    }
    Ok(rejected)
}

/// Summary returned after committing an atomic catalog update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexSummary {
    /// New catalog revision number.
    pub catalog_revision: u64,
    /// Total active winning skill records committed.
    pub indexed_skills: usize,
    /// Total validation diagnostics recorded (including duplicates).
    pub issue_count: usize,
    /// Number of candidate files rejected by containment checks.
    pub rejected_paths: usize,
}

pub(super) type ScannedLibrary = (
    Vec<IndexedSkillRecord>,
    BTreeMap<(String, String), CatalogEntry>,
    (BTreeMap<String, Vec<SkillIssueRecord>>, usize),
);

pub(super) fn scan_winning_records(
    fs: &dyn LibraryFsPort,
    roots: &[ScopedSkillRoot],
) -> Result<ScannedLibrary, ApplicationError> {
    let mut scanned = Vec::new();
    let mut issues_map = BTreeMap::new();
    let mut total_rejected = 0_usize;
    for root in roots {
        total_rejected += scan_one_root(fs, root, &mut scanned, &mut issues_map)?;
    }
    let duplicates: BTreeMap<_, _> =
        duplicate_indices(scanned.iter().enumerate().map(|(i, (rec, _))| {
            (
                i,
                rec.key.scope_root_id.as_str(),
                rec.key.skill_id.as_str(),
                rec.rel_path.as_str(),
            )
        }))
        .into_iter()
        .collect();
    for (&loser, &winner) in &duplicates {
        let (rec, _) = &scanned[loser];
        issues_map
            .entry(rec.key.scope_root_id.clone())
            .or_default()
            .push(dup_issue(rec, &scanned[winner].0));
    }
    let mut records = Vec::new();
    let mut entries = BTreeMap::new();
    for (_, (rec, entry)) in scanned
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !duplicates.contains_key(i))
    {
        entries.insert(rec.key.slot_id(), entry);
        records.push(rec);
    }
    Ok((records, entries, (issues_map, total_rejected)))
}

/// Scans configured trusted roots read-only, resolves duplicates deterministically,
/// and publishes catalog revision, winning rows, diagnostics, and registry update atomically.
pub fn index_library(
    deps: &IndexDeps<'_>,
    roots: &[ScopedSkillRoot],
) -> Result<IndexSummary, ApplicationError> {
    let summary = index_library_with_overlay(deps, roots, None, None)?;
    Ok(IndexSummary {
        catalog_revision: summary.catalog_revision,
        indexed_skills: summary.indexed_skills,
        issue_count: summary.issue_count,
        rejected_paths: summary.rejected_paths,
    })
}

fn suppress_overlay_satisfied_keywords(
    records: &[IndexedSkillRecord],
    issues_map: &mut BTreeMap<String, Vec<SkillIssueRecord>>,
) {
    let satisfied: BTreeSet<(&str, &str)> = records
        .iter()
        .filter(|rec| {
            rec.governance.overlay_status == OverlayStatus::Active
                && !rec.governance.effective_aliases.is_empty()
        })
        .map(|rec| (rec.key.scope_root_id.as_str(), rec.rel_path.as_str()))
        .collect();
    if satisfied.is_empty() {
        return;
    }
    for issues in issues_map.values_mut() {
        issues.retain(|issue| {
            !(issue.code == SkillIssueCode::MissingKeywords
                && satisfied.contains(&(issue.scope_root_id.as_str(), issue.path.as_str())))
        });
    }
}

/// Scans configured trusted roots, compiles an optional central alias overlay, and publishes
/// atomically while preserving `delivery_identity` (`content_fingerprint`) on alias-only updates.
pub fn index_library_with_overlay(
    deps: &IndexDeps<'_>,
    roots: &[ScopedSkillRoot],
    overlay: Option<&AliasOverlayFile>,
    attestation: Option<&LocalReplayAttestation>,
) -> Result<IndexWithOverlaySummary, ApplicationError> {
    let expected_revision = deps.store.health_check()?.catalog_revision;
    let (mut records, entries, (mut issues_map, total_rejected)) =
        scan_winning_records(deps.fs, roots)?;
    let compiled = overlay.map(|file| {
        compile_library_overlay(file, roots, &records, attestation, |b| {
            deps.fs.sha256_hex(b)
        })
    });
    let alias_set_digest = match &compiled {
        Some(result) => {
            apply_overlay_to_records(&mut records, result);
            suppress_overlay_satisfied_keywords(&records, &mut issues_map);
            result.alias_set_digest.clone()
        }
        None => empty_alias_set_digest(|b| deps.fs.sha256_hex(b)),
    };
    let indexed_skills = records.len();
    let issue_count: usize = issues_map.values().map(Vec::len).sum();
    let issues_by_root: Vec<(String, Vec<SkillIssueRecord>)> = issues_map.into_iter().collect();
    let next_rev = expected_revision.saturating_add(1);
    let request = CatalogPublishRequest {
        expected_revision,
        records,
        roots: roots.to_vec(),
        catalog: ActiveCatalog {
            revision: next_rev,
            entries,
        },
        issues_by_root,
        alias_set_digest,
        overlay: compiled,
    };
    let outcome = deps.store.publish_catalog_atomic(&request)?;
    let (active_aliases, quarantined_aliases) = request
        .overlay
        .map(|overlay| (overlay.active.len(), overlay.quarantined))
        .unwrap_or_default();
    match outcome {
        CatalogPublishOutcome::Published { revision } => Ok(IndexWithOverlaySummary {
            catalog_revision: revision,
            indexed_skills,
            issue_count,
            rejected_paths: total_rejected,
            alias_set_digest: request.alias_set_digest,
            active_aliases,
            quarantined_aliases,
        }),
        CatalogPublishOutcome::RevisionConflict => Err(ApplicationError::PreImageMismatch(
            "catalog revision changed during indexing".into(),
        )),
    }
}
