//! Library scanner and atomic catalog indexer with deterministic duplicate resolution.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use skill_issue_domain::safety::{
    SkillFrontmatter, SkillIssueCode, SkillIssueSeverity, WalkOutcome, parse_and_validate_skill_md,
    walk_observations,
};
use skill_issue_domain::session::{ActiveCatalog, CatalogEntry, SkillKey};

use super::compare_shadowing;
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
    };
    (record, entry)
}

fn dup_issue(loser: &IndexedSkillRecord, winner: &IndexedSkillRecord) -> SkillIssueRecord {
    SkillIssueRecord {
        path: loser.rel_path.clone(),
        skill_id: Some(loser.key.skill_id.clone()),
        severity: SkillIssueSeverity::Warning,
        code: SkillIssueCode::DuplicateKey,
        message: format!(
            "duplicate skill_id '{}' shadowed by {}",
            loser.key.skill_id, winner.rel_path
        ),
        pre_image_sha256: loser.digest.clone(),
    }
}

fn resolve_winner(
    winners: &mut BTreeMap<String, (IndexedSkillRecord, CatalogEntry)>,
    issues_map: &mut BTreeMap<String, Vec<SkillIssueRecord>>,
    rec: IndexedSkillRecord,
    entry: CatalogEntry,
) {
    let skill_id = rec.key.skill_id.clone();
    match winners.get(&skill_id) {
        None => {
            winners.insert(skill_id, (rec, entry));
        }
        Some((cur, _)) => {
            let cmp = compare_shadowing(
                rec.scope_priority,
                &rec.key.scope_root_id,
                &rec.rel_path,
                cur.scope_priority,
                &cur.key.scope_root_id,
                &cur.rel_path,
            );
            if cmp == Ordering::Less {
                let diag = dup_issue(cur, &rec);
                issues_map
                    .entry(cur.key.scope_root_id.clone())
                    .or_default()
                    .push(diag);
                winners.insert(skill_id, (rec, entry));
            } else {
                let diag = dup_issue(&rec, cur);
                issues_map
                    .entry(rec.key.scope_root_id.clone())
                    .or_default()
                    .push(diag);
            }
        }
    }
}

fn scan_one_root(
    fs: &dyn LibraryFsPort,
    root: &ScopedSkillRoot,
    winners: &mut BTreeMap<String, (IndexedSkillRecord, CatalogEntry)>,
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
        resolve_winner(winners, issues_map, rec, entry);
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
    let mut winners = BTreeMap::new();
    let mut issues_map = BTreeMap::new();
    let mut total_rejected = 0_usize;
    for root in roots {
        total_rejected += scan_one_root(deps.fs, root, &mut winners, &mut issues_map)?;
    }
    let mut records = Vec::with_capacity(winners.len());
    let mut entries = BTreeMap::new();
    for (_, (rec, entry)) in winners {
        entries.insert(rec.key.slot_id(), entry);
        records.push(rec);
    }
    let issue_count: usize = issues_map.values().map(Vec::len).sum();
    let issues_by_root: Vec<(String, Vec<SkillIssueRecord>)> = issues_map.into_iter().collect();
    let next_rev = expected_revision.saturating_add(1);
    let outcome = deps.store.publish_catalog_atomic(&CatalogPublishRequest {
        expected_revision,
        records,
        catalog: ActiveCatalog {
            revision: next_rev,
            entries,
        },
        issues_by_root,
    })?;
    match outcome {
        CatalogPublishOutcome::Published { revision } => Ok(IndexSummary {
            catalog_revision: revision,
            indexed_skills: entries_len_from_rev(deps.store, revision),
            issue_count,
            rejected_paths: total_rejected,
        }),
        CatalogPublishOutcome::RevisionConflict => Err(ApplicationError::PreImageMismatch(
            "catalog revision changed during indexing".into(),
        )),
    }
}

fn entries_len_from_rev(store: &dyn StateStorePort, _rev: u64) -> usize {
    store.health_check().map_or(0, |h| h.indexed_skills)
}
