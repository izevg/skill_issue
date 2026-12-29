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
