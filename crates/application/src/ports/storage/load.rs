//! Conditional staging contract for canonical skill content.

use skill_issue_domain::session::{PendingSlot, SessionRef, SkillKey};

use super::{ResourceEntry, ScopedSkillRoot};

/// Verified file and manifest binding submitted to the stage transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadStageCommit {
    /// Authenticated session scope and generation.
    pub session: SessionRef,
    /// Selected active catalog key naming the root, skill, and computed fingerprint.
    pub key: SkillKey,
    /// Trusted descriptor of the scoped winning root used for the read.
    pub root: ScopedSkillRoot,
    /// Target relative path inside the winning root.
    pub rel_path: String,
    /// Catalog resource manifest used when computing the staged fingerprint.
    pub resources: Vec<ResourceEntry>,
    /// Canonical file digest and byte count, plus delivery correlation.
    pub slot: PendingSlot,
    /// Current authenticated stage timestamp.
    pub event_ts_ms: i64,
}

/// Transaction result for a bound canonical file read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadStageOutcome {
    /// A new pending slot was committed.
    Staged,
    /// The active binding was already delivered.
    AlreadyDelivered,
    /// Another invocation owns the pending slot.
    PendingConflict,
    /// The verified scope or generation changed before commit.
    StaleScope,
    /// The canonical file, manifest fingerprint, or scoped winner changed.
    CatalogMismatch,
    /// The request receipt was already committed.
    DuplicateReceipt,
}
