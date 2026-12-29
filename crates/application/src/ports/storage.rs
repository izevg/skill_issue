//! Durable SQLite state store and disposable scorer cache port traits.

use skill_issue_domain::breaker::BreakerState;
use skill_issue_domain::governor::{AbstractCacheKey, CacheBatch, DebitLedger};
use skill_issue_domain::retrieval::LexicalEvidence;
use skill_issue_domain::safety::{SkillIssueCode, SkillIssueSeverity};
use skill_issue_domain::session::{ActiveCatalog, SessionKey, SessionRegistry, SkillKey};

use crate::ApplicationError;

/// Indexed skill metadata row returned by `StateStorePort`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedSkillRecord {
    /// Scoped skill identity bound to its content fingerprint/version hash.
    pub key: SkillKey,
    /// Normalized relative path inside the skill root.
    pub rel_path: String,
    /// Shadowing priority (`project=100`, `extra=50`, `global=10`).
    pub scope_priority: u16,
    /// Display name.
    pub name: String,
    /// Concise trigger scope description.
    pub description: String,
    /// Informational version label.
    pub version: String,
    /// Cross-lingual indexing keywords.
    pub keywords: Vec<String>,
    /// Grouping tags.
    pub tags: Vec<String>,
    /// Direct prerequisite `(scope_root_id, skill_id)` pairs.
    pub requires: Vec<(String, String)>,
    /// Symmetric conflict `(scope_root_id, skill_id)` pairs.
    pub conflicts_with: Vec<(String, String)>,
    /// Excluded from automatic push recommendations.
    pub workflow_only: bool,
    /// Operator-pinned flag.
    pub pinned: bool,
    /// Operator-muted flag.
    pub muted: bool,
    /// Canonical `SKILL.md` SHA-256 digest.
    pub digest: String,
    /// Canonical UTF-8 byte count of `SKILL.md`.
    pub bytes: u64,
    /// Whether the skill is currently readable and active.
    pub available: bool,
    /// Approximate token count for display/budgeting.
    pub token_estimate: u64,
    /// Number of indexed resource files under the skill directory.
    pub resource_count: usize,
}

/// FTS5 lexical candidate paired with its raw BM25 and structural evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct LexicalCandidateHit {
    /// Indexed skill metadata.
    pub record: IndexedSkillRecord,
    /// FTS5/BM25 and structural evidence from SQLite.
    pub evidence: LexicalEvidence,
}

/// Resource entry metadata inside a skill directory manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceEntry {
    /// Normalized relative path within the skill directory.
    pub rel_path: String,
    /// Resource kind (`reference`, `script`, `asset`, etc.).
    pub kind: String,
    /// Exact byte length.
    pub bytes: u64,
    /// SHA-256 hex digest of the file contents.
    pub sha256: String,
}

/// Loaded canonical `SKILL.md` payload and resource manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSkillContent {
    /// Skill catalog metadata.
    pub record: IndexedSkillRecord,
    /// Verbatim UTF-8 `SKILL.md` contents.
    pub content: String,
    /// SHA-256 hex digest computed over staged canonical bytes.
    pub file_sha256: String,
    /// Total canonical UTF-8 byte count.
    pub total_bytes: u64,
    /// Indexed resource manifest.
    pub resources: Vec<ResourceEntry>,
}

/// Persisted validation diagnostic row for `skill_issues`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillIssueRecord {
    /// Skill directory relative path.
    pub path: String,
    /// Resolved skill ID if valid.
    pub skill_id: Option<String>,
    /// Error or warning severity.
    pub severity: SkillIssueSeverity,
    /// Canonical issue code.
    pub code: SkillIssueCode,
    /// Human-readable English diagnostic.
    pub message: String,
    /// Pre-image SHA-256 digest of the inspected file.
    pub pre_image_sha256: String,
}

/// Summary health report for the durable SQLite store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreHealth {
    /// True when SQLite opened in WAL mode with FTS5 available.
    pub wal_and_fts_ok: bool,
    /// Current catalog revision.
    pub catalog_revision: u64,
    /// Total active indexed skill rows.
    pub indexed_skills: usize,
    /// Total recorded validation issues.
    pub issue_count: usize,
}

/// Error returned by the disposable scorer cache (treated as a cache miss on reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheLookupError {
    /// Short diagnostic message describing cache read/write failure.
    pub detail: String,
}

/// Authoritative durable state store port (object-safe, synchronous).
pub trait StateStorePort {
    /// Loads the authoritative `SessionRegistry`.
    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError>;
    /// Persists the updated `SessionRegistry`.
    fn save_registry(&self, registry: &SessionRegistry) -> Result<(), ApplicationError>;
    /// Loads the durable `DebitLedger`.
    fn load_ledger(&self) -> Result<DebitLedger, ApplicationError>;
    /// Persists the updated `DebitLedger`.
    fn save_ledger(&self, ledger: &DebitLedger) -> Result<(), ApplicationError>;
    /// Loads circuit breaker state for `endpoint_key` (returns closed state if absent).
    fn load_breaker(&self, endpoint_key: &str) -> Result<BreakerState, ApplicationError>;
    /// Persists circuit breaker state for `endpoint_key`.
    fn save_breaker(
        &self,
        endpoint_key: &str,
        state: &BreakerState,
    ) -> Result<(), ApplicationError>;
    /// Lists all active eligible skill records visible to `project_root`.
    fn list_eligible_skills(
        &self,
        project_root: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError>;
    /// Queries FTS5 lexical candidates and BM25 evidence for `query`.
    fn query_lexical_candidates(
        &self,
        project_root: &str,
        query: &str,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError>;
    /// Resolves a single active skill record by exact/canonical ID within `project_root`.
    fn load_skill_record(
        &self,
        project_root: &str,
        skill_id: &str,
    ) -> Result<Option<IndexedSkillRecord>, ApplicationError>;
    /// Replaces indexed skill metadata and commits the updated `ActiveCatalog`.
    fn replace_catalog(
        &self,
        records: Vec<IndexedSkillRecord>,
        catalog: &ActiveCatalog,
    ) -> Result<(), ApplicationError>;
    /// Loads the last admitted debounce batch key and timestamp for `session`.
    fn load_debounce_mark(
        &self,
        session: &SessionKey,
    ) -> Result<Option<(String, u64)>, ApplicationError>;
    /// Records the last admitted debounce batch key and timestamp for `session`.
    fn record_debounce_mark(
        &self,
        session: &SessionKey,
        batch_key: &str,
        admitted_ms: u64,
    ) -> Result<(), ApplicationError>;
    /// Replaces validation diagnostics recorded for `root_id`.
    fn record_validation_issues(
        &self,
        root_id: &str,
        issues: &[SkillIssueRecord],
    ) -> Result<(), ApplicationError>;
    /// Checks SQLite WAL mode, FTS5 table availability, and basic counts.
    fn health_check(&self) -> Result<StoreHealth, ApplicationError>;
}

/// Disposable `scores.sqlite3` cache port storing validated numeric observations only.
pub trait ScorerCachePort {
    /// Looks up a cached batch by exact 11-field `AbstractCacheKey`.
    fn get_cached_batch(
        &self,
        key: &AbstractCacheKey,
    ) -> Result<Option<CacheBatch>, CacheLookupError>;
    /// Persists a validated complete batch (best-effort after fenced acceptance).
    fn put_cached_batch(&self, batch: &CacheBatch) -> Result<(), CacheLookupError>;
}
