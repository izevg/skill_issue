//! Library scanner and atomic catalog indexer with deterministic duplicate resolution.

use std::collections::BTreeMap;

use skill_issue_domain::safety::{
    SkillFrontmatter, SkillIssueCode, SkillIssueSeverity, WalkOutcome, parse_and_validate_skill_md,
    walk_observations,
};
use skill_issue_domain::session::{ActiveCatalog, CatalogEntry, SkillKey};

use super::{duplicate_indices, duplicate_message};
use crate::ApplicationError;
use crate::ports::{
    CatalogPublishOutcome, CatalogPublishRequest, IndexedSkillRecord, LibraryFsPort, RawSkillFile,
    ScopedSkillRoot, SkillIssueRecord, StateStorePort,
};

/// Injected ports required to index configured trusted roots.
pub struct IndexDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Read-only filesystem scanner.
    pub fs: &'a dyn LibraryFsPort,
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
        available: recommendable,
        scope_priority: root.priority,
        project_key: root.project_key.clone(),
        rel_path: raw.rel_path.clone(),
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
        available: recommendable,
        token_estimate: raw.bytes.div_ceil(4),
        resource_count: raw.resources.len(),
        resources: raw.resources,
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
    for raw in fs.scan_root(root)? {
        let walk = walk_observations(
            raw.root_obj_id,
            &raw.root_name,
            &raw.rel_path,
            &raw.observations,
        );
        if !matches!(walk, WalkOutcome::Ok { .. }) {
            rejected += 1;
            continue;
        }
        let report = parse_and_validate_skill_md(&raw.content, &raw.dir_slug);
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

/// Scans configured trusted roots read-only, resolves duplicates deterministically,
/// and publishes catalog revision, winning rows, diagnostics, and registry update atomically.
pub fn index_library(
    deps: &IndexDeps<'_>,
    roots: &[ScopedSkillRoot],
) -> Result<IndexSummary, ApplicationError> {
    let expected_revision = deps.store.health_check()?.catalog_revision;
    let mut scanned = Vec::new();
    let mut issues_map = BTreeMap::new();
    let mut total_rejected = 0_usize;
    for root in roots {
        total_rejected += scan_one_root(deps.fs, root, &mut scanned, &mut issues_map)?;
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
    let indexed_skills = records.len();
    let issue_count: usize = issues_map.values().map(Vec::len).sum();
    let issues_by_root: Vec<(String, Vec<SkillIssueRecord>)> = issues_map.into_iter().collect();
    let next_rev = expected_revision.saturating_add(1);
    let outcome = deps.store.publish_catalog_atomic(&CatalogPublishRequest {
        expected_revision,
        records,
        roots: roots.to_vec(),
        catalog: ActiveCatalog {
            revision: next_rev,
            entries,
        },
        issues_by_root,
    })?;
    match outcome {
        CatalogPublishOutcome::Published { revision } => Ok(IndexSummary {
            catalog_revision: revision,
            indexed_skills,
            issue_count,
            rejected_paths: total_rejected,
        }),
        CatalogPublishOutcome::RevisionConflict => Err(ApplicationError::PreImageMismatch(
            "catalog revision changed during indexing".into(),
        )),
    }
}
