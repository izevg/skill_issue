//! Library indexing, read-only validation, opt-in backup-first surgical repair, and governance.

pub mod governance;
pub mod index;
pub mod repair;
pub mod validate;

pub use governance::{
    AliasApplyGuard, AliasApplyOutcome, AliasPlanReport, AliasStatusReport, AliasUpsertInput,
    AliasesDeps, AuditDeps, AuditFacetsReport, AuditOverlayReport, EvidenceBreakdown,
    GovernanceAuditReport, GovernanceBlocker, GovernanceObservationsReport, apply_alias_import,
    apply_alias_upsert, audit_library, compile_library_overlay, empty_alias_set_digest,
    export_alias_overlay, namespace_bindings_for_roots, overlay_status, plan_alias_import,
    plan_alias_upsert, rollback_alias_overlay, scope_tier_for_kind,
};
pub use index::{
    IndexDeps, IndexSummary, IndexWithOverlaySummary, index_library, index_library_with_overlay,
};
pub use repair::{
    RepairDeps, RepairMode, RepairOutcome, RepairRequest, SkillRepairPlan, plan_skill_repair,
    plan_skill_repair_with_keywords, repair_skill, resolve_repair_skill,
};
pub use validate::{ValidateDeps, ValidateSummary, validate_library};

use std::collections::{BTreeMap, BTreeSet};

use skill_issue_domain::safety::{
    SkillValidationReport, WalkOutcome, find_missing_resource_refs_in_root,
    parse_and_validate_skill_md, walk_observations,
};

use crate::ApplicationError;
use crate::ports::{LibraryFsPort, RawSkillFile, ScopedSkillRoot};

fn is_contained_raw(raw: &RawSkillFile) -> bool {
    matches!(
        walk_observations(
            raw.root_obj_id,
            &raw.root_name,
            &raw.rel_path,
            &raw.observations,
        ),
        WalkOutcome::Ok { .. }
    )
}

fn insert_file_and_ancestors(
    known_files: &mut BTreeSet<String>,
    known_dirs: &mut BTreeSet<String>,
    rel_path: &str,
) {
    if rel_path.is_empty() {
        return;
    }
    known_files.insert(rel_path.to_owned());
    for (idx, _) in rel_path.match_indices('/') {
        known_dirs.insert(rel_path[..idx].to_owned());
    }
}

pub(crate) struct RootPathLookup<'a> {
    fs: &'a dyn LibraryFsPort,
    root: &'a ScopedSkillRoot,
    known_files: BTreeSet<String>,
    known_dirs: BTreeSet<String>,
    probed: BTreeMap<String, bool>,
}

impl<'a> RootPathLookup<'a> {
    pub(crate) fn new(
        fs: &'a dyn LibraryFsPort,
        root: &'a ScopedSkillRoot,
        raw_files: &[RawSkillFile],
    ) -> Self {
        let mut known_files = BTreeSet::new();
        let mut known_dirs = BTreeSet::new();
        for raw in raw_files.iter().filter(|raw| is_contained_raw(raw)) {
            insert_file_and_ancestors(&mut known_files, &mut known_dirs, &raw.rel_path);
            let skill_dir = raw.rel_path.rsplit_once('/').map_or("", |(dir, _)| dir);
            for res in &raw.resources {
                let full = if skill_dir.is_empty() {
                    res.rel_path.clone()
                } else {
                    format!("{skill_dir}/{}", res.rel_path)
                };
                insert_file_and_ancestors(&mut known_files, &mut known_dirs, &full);
            }
        }
        Self {
            fs,
            root,
            known_files,
            known_dirs,
            probed: BTreeMap::new(),
        }
    }

    fn lookup_known(&self, rel_path: &str) -> Option<bool> {
        if let Some(dir) = rel_path.strip_suffix('/') {
            if self.known_dirs.contains(dir) {
                return Some(true);
            }
            return self.known_files.contains(dir).then_some(false);
        }
        (self.known_files.contains(rel_path) || self.known_dirs.contains(rel_path)).then_some(true)
    }

    fn contains(&mut self, rel_path: &str) -> Result<bool, ApplicationError> {
        if let Some(exists) = self.lookup_known(rel_path) {
            return Ok(exists);
        }
        if let Some(&exists) = self.probed.get(rel_path) {
            return Ok(exists);
        }
        let exists = self.fs.path_exists_in_root(self.root, rel_path)?;
        self.probed.insert(rel_path.to_owned(), exists);
        Ok(exists)
    }
}

pub(crate) fn validate_raw_skill(
    raw: &RawSkillFile,
    lookup: &mut RootPathLookup<'_>,
) -> Result<Option<SkillValidationReport>, ApplicationError> {
    if !is_contained_raw(raw) {
        return Ok(None);
    }
    let mut report = parse_and_validate_skill_md(&raw.content, &raw.dir_slug);
    let existing: BTreeSet<&str> = raw.resources.iter().map(|r| r.rel_path.as_str()).collect();
    let mut lookup_err = None;
    let missing =
        find_missing_resource_refs_in_root(&raw.content, &raw.rel_path, &existing, |candidate| {
            if lookup_err.is_some() {
                return false;
            }
            match lookup.contains(candidate) {
                Ok(exists) => exists,
                Err(err) => {
                    lookup_err = Some(err);
                    false
                }
            }
        });
    if let Some(err) = lookup_err {
        return Err(err);
    }
    report.diagnostics.extend(missing);
    Ok(Some(report))
}

fn duplicate_indices<'a>(
    entries: impl Iterator<Item = (usize, &'a str, &'a str, &'a str)>,
) -> Vec<(usize, usize)> {
    let mut entries: Vec<_> = entries.collect();
    entries.sort_by_key(|&(index, root, id, path)| (root, id, path, index));
    let mut duplicates = Vec::new();
    for group in entries.chunk_by(|a, b| (a.1, a.2) == (b.1, b.2)) {
        if let Some((winner, losers)) = group.split_first() {
            duplicates.extend(losers.iter().map(|loser| (loser.0, winner.0)));
        }
    }
    duplicates
}

fn duplicate_message(skill_id: &str, winner_path: &str) -> String {
    format!("duplicate skill_id '{skill_id}' shadowed by {winner_path}")
}
