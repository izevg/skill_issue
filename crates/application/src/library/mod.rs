//! Library indexing, read-only validation, and opt-in backup-first surgical repair.

pub mod index;
pub mod repair;
pub mod validate;

use std::cmp::Ordering;

pub use index::{IndexDeps, IndexSummary, index_library};
pub use repair::{RepairDeps, RepairMode, RepairOutcome, RepairRequest, repair_skill};
pub use validate::{ValidateDeps, ValidateSummary, validate_library};

/// Canonical duplicate-skill precedence: `(priority DESC, scope_root_id ASC, rel_path ASC)`.
pub(super) fn compare_shadowing(
    a_prio: u16,
    a_root: &str,
    a_rel: &str,
    b_prio: u16,
    b_root: &str,
    b_rel: &str,
) -> Ordering {
    b_prio
        .cmp(&a_prio)
        .then_with(|| a_root.cmp(b_root))
        .then_with(|| a_rel.cmp(b_rel))
}
