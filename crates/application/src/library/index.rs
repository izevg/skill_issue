//! Library scanner and catalog indexer (`~/.agents` + additive scoped roots).

use std::collections::BTreeMap;

use skill_issue_domain::safety::{
    SkillFrontmatter, SkillIssueSeverity, WalkOutcome, parse_and_validate_skill_md,
    walk_observations,
};
use skill_issue_domain::session::{ActiveCatalog, CatalogEntry, SkillKey};

use crate::ApplicationError;
use crate::ports::{
    IndexedSkillRecord, LibraryFsPort, RawSkillFile, ScopedSkillRoot, SkillIssueRecord,
    StateStorePort,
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
    /// Total active skill records committed.
    pub indexed_skills: usize,
    /// Total validation diagnostics recorded.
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
    let token_estimate = raw.bytes.div_ceil(4);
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
        token_estimate,
        resource_count: raw.resources.len(),
    };
    (record, entry)
}

fn index_one_root(
    deps: &IndexDeps<'_>,
    root: &ScopedSkillRoot,
    records: &mut Vec<IndexedSkillRecord>,
    entries: &mut BTreeMap<(String, String), CatalogEntry>,
) -> Result<(usize, usize), ApplicationError> {
    let files = deps.fs.scan_root(root)?;
    let mut issues = Vec::new();
    let mut rejected = 0_usize;
    for raw in files {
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
        for diag in &report.diagnostics {
            issues.push(SkillIssueRecord {
                path: raw.rel_path.clone(),
                skill_id: Some(report.resolved_id.clone()),
                severity: diag.severity,
                code: diag.code,
                message: diag.message.clone(),
                pre_image_sha256: raw.file_sha256.clone(),
            });
        }
        let has_error = report
            .diagnostics
            .iter()
            .any(|d| d.severity == SkillIssueSeverity::Error);
        if has_error {
            continue;
        }
        let fm = report.frontmatter.unwrap_or_default();
        let (rec, entry) = record_from_raw(root, raw, fm, report.resolved_id, report.recommendable);
        entries.insert(rec.key.slot_id(), entry);
        records.push(rec);
    }
    let issue_count = issues.len();
    deps.store
        .record_validation_issues(&root.scope_root_id, &issues)?;
    Ok((issue_count, rejected))
}

/// Scans configured trusted roots read-only and commits an atomic `ActiveCatalog` update.
pub fn index_library(
    deps: &IndexDeps<'_>,
    roots: &[ScopedSkillRoot],
) -> Result<IndexSummary, ApplicationError> {
    let mut registry = deps.store.load_registry()?;
    let old_catalog = registry.catalog.clone();
    let next_rev = old_catalog.revision.saturating_add(1);
    let mut records = Vec::new();
    let mut entries = BTreeMap::new();
    let mut total_issues = 0_usize;
    let mut total_rejected = 0_usize;
    for root in roots {
        let (issues, rejected) = index_one_root(deps, root, &mut records, &mut entries)?;
        total_issues += issues;
        total_rejected += rejected;
    }
    let new_catalog = ActiveCatalog {
        revision: next_rev,
        entries,
    };
    registry.apply_catalog_updated(old_catalog.revision, &old_catalog, new_catalog.clone());
    deps.store.replace_catalog(records, &new_catalog)?;
    deps.store.save_registry(&registry)?;
    Ok(IndexSummary {
        catalog_revision: next_rev,
        indexed_skills: new_catalog.entries.len(),
        issue_count: total_issues,
        rejected_paths: total_rejected,
    })
}
