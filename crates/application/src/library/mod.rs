//! Library indexing, read-only validation, and opt-in backup-first surgical repair.

pub mod index;
pub mod repair;
pub mod validate;

pub use index::{IndexDeps, IndexSummary, index_library};
pub use repair::{
    RepairDeps, RepairMode, RepairOutcome, RepairRequest, SkillRepairPlan, plan_skill_repair,
    repair_skill, resolve_repair_skill,
};
pub use validate::{ValidateDeps, ValidateSummary, validate_library};

use std::collections::BTreeSet;

use skill_issue_domain::safety::{
    SkillValidationReport, WalkOutcome, find_missing_resource_refs, parse_and_validate_skill_md,
    walk_observations,
};

use crate::ports::RawSkillFile;

pub(crate) fn validate_raw_skill(raw: &RawSkillFile) -> Option<SkillValidationReport> {
    let walk = walk_observations(
        raw.root_obj_id,
        &raw.root_name,
        &raw.rel_path,
        &raw.observations,
    );
    if !matches!(walk, WalkOutcome::Ok { .. }) {
        return None;
    }
    let mut report = parse_and_validate_skill_md(&raw.content, &raw.dir_slug);
    let existing: BTreeSet<&str> = raw.resources.iter().map(|r| r.rel_path.as_str()).collect();
    report
        .diagnostics
        .extend(find_missing_resource_refs(&raw.content, &existing));
    Some(report)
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
