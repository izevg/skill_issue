//! Library indexing, read-only validation, and opt-in backup-first surgical repair.

pub mod index;
pub mod repair;
pub mod validate;

pub use index::{IndexDeps, IndexSummary, index_library};
pub use repair::{RepairDeps, RepairMode, RepairOutcome, RepairRequest, repair_skill};
pub use validate::{ValidateDeps, ValidateSummary, validate_library};
