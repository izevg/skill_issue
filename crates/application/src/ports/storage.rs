//! Conditional, transactional durable state store and disposable scorer cache ports.

use skill_issue_domain::activation::PolicyParams;
use skill_issue_domain::breaker::BreakerState;
use skill_issue_domain::governor::{
    AbstractCacheKey, CacheBatch, InvocationConfig, TouchSet, VerifiedNativeReadWitness,
};
use skill_issue_domain::retrieval::LexicalEvidence;
use skill_issue_domain::safety::{SkillIssueCode, SkillIssueSeverity};
use skill_issue_domain::session::{
    ActiveCatalog, BindingStatus, CommittedTurnDecision, DeliveryChannel, FocusSnapshot,
    ScoreObservation, ScoredCandidateInput, SessionRef, SessionRegistry, SkillKey, TerminalPayload,
    TransitionOutcome,
};

use super::system::ScopedSkillRoot;
use crate::ApplicationError;

mod admission;
mod lifecycle;
mod load;
mod telemetry;

pub use admission::{
    BreakerFence, BreakerFinalizeRequest, ClaimProbeRequest, ClaimedProbe, DebitSessionFence,
    PermitAdmission, PostDebitRequest,
};
pub use lifecycle::{
    LifecycleCommitOutcome, LifecycleTransition, SessionEventMeta, SkippedTurnCommit,
};
pub use load::{LoadStageCommit, LoadStageOutcome};
pub use telemetry::RuntimeTelemetry;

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
    /// Whether the skill is currently readable and active in visible winner population `V`.
    pub available: bool,
    /// Whether the skill is eligible for semantic judging (nonblank description and active).
    pub recommendable: bool,
    /// Approximate token count for display/budgeting.
    pub token_estimate: u64,
    /// Number of indexed resource files under the skill directory.
    pub resource_count: usize,
    /// Sorted resource manifest used to verify the canonical skill fingerprint.
    pub resources: Vec<ResourceEntry>,
}

/// Stage 1 winner identity and controls. Payloads are fetched only after selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrievalSkill {
    /// Exact version of the winning slot.
    pub key: SkillKey,
    /// Active at the snapshot revision.
    pub available: bool,
    /// Eligible for semantic scoring before session controls.
    pub recommendable: bool,
    /// Restricted to explicit workflows.
    pub workflow_only: bool,
    /// Effective pin, including session overrides.
    pub pinned: bool,
    /// Effective mute, including session overrides.
    pub muted: bool,
}

impl From<&IndexedSkillRecord> for RetrievalSkill {
    fn from(record: &IndexedSkillRecord) -> Self {
        Self {
            key: record.key.clone(),
            available: record.available,
            recommendable: record.recommendable,
            workflow_only: record.workflow_only,
            pinned: record.pinned,
            muted: record.muted,
        }
    }
}

/// FTS5 lexical candidate paired with raw BM25 and structural evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct LexicalCandidateHit {
    /// Winning slot without resource or dependency payloads.
    pub record: RetrievalSkill,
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
    /// Root containing the inspected file.
    pub scope_root_id: String,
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

/// Explicit outcome of a fenced durable mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FenceResult<T> {
    /// Live fence matched and the mutation committed atomically.
    Accepted(T),
    /// Fence check failed (stale owner, epoch, generation, or revision); state untouched.
    StaleFence,
}

/// Controls that must stay stable for acknowledgment suppression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticControls {
    /// Effective activation thresholds and recommendation caps.
    pub activation: PolicyParams,
    /// Governor profile and effective limits.
    pub invocation: InvocationConfig,
    /// EMA smoothing weight.
    pub ema_alpha_bps: u16,
    /// Maximum shortlisted candidate count.
    pub shortlist_max: usize,
    /// Rendering budget for judge state.
    pub state_max_chars: usize,
}

impl From<&super::system::GlobalConfig> for SemanticControls {
    fn from(config: &super::system::GlobalConfig) -> Self {
        Self {
            activation: config.policy,
            invocation: config.invocation,
            ema_alpha_bps: config.ema_alpha_bps,
            shortlist_max: config.shortlist_max,
            state_max_chars: config.state_max_chars,
        }
    }
}

/// Persisted complete-semantic anchor governing `StableAck` eligibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticAnchor {
    /// Context generation when the anchor was established.
    pub generation: u64,
    /// Catalog revision when the anchor was established.
    pub catalog_revision: u64,
    /// Privacy policy revision when the anchor was established.
    pub policy_revision: u32,
    /// Canonical endpoint identity that produced the complete semantic score.
    pub endpoint_key: String,
    /// Relevant product controls at the time of the complete observation.
    pub controls: SemanticControls,
    /// Non-empty versioned irreversible topic signature token hashes (`R02`).
    pub topic_hashes: Vec<String>,
    /// True when a later substantive prompt has not been resolved semantically.
    pub unresolved_substantive: bool,
}

/// Persisted push debounce mark storing ONLY the irreversible versioned batch digest (`B02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebounceMark {
    /// Session context generation.
    pub generation: u64,
    /// Irreversible versioned digest of the authorized batch identity (zero prompt text).
    pub batch_digest: String,
    /// Timestamp when the batch was admitted.
    pub admitted_ms: u64,
}

/// Compact view of one binding inside a verified current session generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingSnapshot {
    /// Versioned scoped skill key.
    pub key: SkillKey,
    /// Binding lifecycle status.
    pub status: BindingStatus,
    /// Delivery channel if verified delivered.
    pub delivered_via: Option<DeliveryChannel>,
    /// Latest score observation if scored.
    pub score: Option<ScoreObservation>,
    /// Turn sequence when last recommended.
    pub last_recommended_turn: Option<u64>,
    /// Armed re-entry flag.
    pub reentry_armed: bool,
}

/// Authoritative snapshot for an exact matching `(SessionKey, ScopeKey, generation)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnapshot {
    /// Verified live session reference.
    pub session: SessionRef,
    /// Active catalog revision at read time.
    pub catalog_revision: u64,
    /// Highest applied turn sequence.
    pub last_applied_turn_seq: u64,
    /// Live unexpired strong touch snapshot.
    pub focus: Option<FocusSnapshot>,
    /// Exact domain material-delta flag (`pending.strong & !covered != 0`).
    pub has_material_delta: bool,
    /// Live weak workspace domain bitmask for Stage 1 enrichment.
    pub weak_touch_mask: u64,
    /// Complete semantic anchor, if any.
    pub anchor: Option<SemanticAnchor>,
    /// Unresolved topic drift requiring reset on the next accepted score.
    pub reset_pending: bool,
    /// Active bindings belonging to this exact generation.
    pub bindings: Vec<BindingSnapshot>,
}

/// Request to atomically reserve an immutable prompt turn identity and snapshot (`M04`, `M09`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservePromptRequest {
    /// Verified session reference and generation.
    pub session: SessionRef,
    /// Immutable prompt event ID.
    pub prompt_id: String,
    /// Optional independently verified host turn identifier (`M09`).
    pub host_turn_id: Option<String>,
    /// Prompt payload digest.
    pub request_digest: String,
    /// Authenticated immutable event timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Fresh substantive input invalidates the anchor even while another prompt owns scoring.
    pub substantive: bool,
    /// Unscored drift requires a later reset.
    pub reset_pending: bool,
    /// Single-flight owner token (used only when live-send ownership is claimed).
    pub owner_token: String,
}

/// Outcome of immutable prompt turn reservation (preceding local skips & cache hits).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptReservationOutcome {
    /// Turn reserved cleanly with consistent catalog revision and session snapshot.
    Reserved {
        /// Allocated turn sequence.
        turn_seq: u64,
        /// Reserved owner token.
        owner_token: String,
        /// Catalog revision frozen at reservation time.
        catalog_revision: u64,
        /// Post-reap session snapshot captured atomically with reservation (`R09`).
        snapshot: Box<SessionSnapshot>,
    },
    /// Duplicate, conflicting turn/digest, stale, tombstoned, or invalid session reference.
    Duplicate,
    /// Another active unexpired owner holds the turn single-flight slot.
    InFlight,
}

/// Request to claim exclusive live-send ownership at the final live-scoring gate (`B03`, `M04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimPromptOwnerRequest {
    /// Verified session reference and generation.
    pub session: SessionRef,
    /// Immutable prompt event ID.
    pub prompt_id: String,
    /// Reserved turn sequence.
    pub turn_seq: u64,
    /// Catalog revision frozen at reservation time.
    pub catalog_revision: u64,
    /// Single-flight owner token claiming live-send execution.
    pub owner_token: String,
    /// Durable fenced owner lease duration in milliseconds (`B03`).
    pub owner_lease_ms: u64,
    /// Whether this prompt is substantive (invalidates anchor on `InFlight` skip).
    pub substantive: bool,
    /// Whether unscored drift must remain pending on `InFlight` skip.
    pub reset_pending: bool,
    /// Authenticated immutable prompt event timestamp in milliseconds.
    pub event_ts_ms: i64,
}

/// Outcome of acquiring exclusive live-send ownership for a reserved turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptOwnerOutcome {
    /// Exclusive live-send lease acquired with durable expiry.
    Claimed,
    /// Another active unexpired owner holds the slot; this reservation was finalized `InFlight`.
    InFlight,
    /// Reservation, catalog revision, generation, or sequence floor became stale.
    StaleFence,
}

/// Conditional atomic commit for a scored push turn (`B09`, `M03`, `M05`, `M12`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoredTurnCommit {
    /// Target session reference.
    pub session: SessionRef,
    /// Prompt event ID.
    pub prompt_id: String,
    /// Reserved turn sequence.
    pub turn_seq: u64,
    /// Optional single-flight owner token (`Some` for live sends, `None` for authorized cache hits).
    pub owner_token: Option<String>,
    /// Catalog revision frozen for scoring.
    pub catalog_revision: u64,
    /// Privacy policy revision frozen for scoring.
    pub policy_revision: u32,
    /// Canonical endpoint identity used for scoring.
    pub endpoint_key: String,
    /// Non-empty verified candidate observations evaluated authoritatively inside the transaction.
    pub candidates: Vec<ScoredCandidateInput>,
    /// Activation policy parameters used for authoritative in-transaction packing.
    pub policy: PolicyParams,
    /// True when the user explicitly requested re-recommendation this turn.
    pub explicit_reask: bool,
    /// Snapshot of workspace focus used for scoring.
    pub focus: Option<FocusSnapshot>,
    /// Exact strong domain bits actually consumed in `READ DOMAINS` or retrieval.
    pub used_strong_mask: u64,
    /// Exact weak domain bits actually consumed in Stage 1 lexical retrieval.
    pub used_weak_mask: u64,
    /// True only for complete accepted batches; false preserves focus on partial batches.
    pub consume_focus: bool,
    /// True on substantive topic/goal reset (expires prior recommendations & replaces covered).
    pub topic_reset: bool,
    /// True when an explicit goal change discards prior-task snapshot touches (`R10`).
    pub goal_change: bool,
    /// Authenticated prompt timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Updated complete-semantic anchor (`None` on incomplete/partial batches).
    pub new_anchor: Option<SemanticAnchor>,
    /// Whether an unresolved substantive turn invalidates a previous complete anchor.
    pub invalidate_anchor: bool,
    /// Whether the session should reset topic-dependent state on the next scored turn.
    pub reset_pending: bool,
}

/// Correlated terminal delivery report committed against live store state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadTerminalCommit {
    /// Target session reference.
    pub session: SessionRef,
    /// Target scoped skill key.
    pub key: SkillKey,
    /// Correlated invocation ID.
    pub invocation_id: u64,
    /// Delivery channel.
    pub channel: DeliveryChannel,
    /// Terminal payload evidence.
    pub payload: TerminalPayload,
    /// Proof-carrying witness (required for `DeliveryChannel::Native` `FullSuccess`).
    pub native_witness: Option<VerifiedNativeReadWitness>,
    /// Immutable gateway tool ID, absent for a bound server invocation.
    pub mcp_tool_id: Option<String>,
    /// Authenticated event timestamp in milliseconds.
    pub event_ts_ms: i64,
}

/// Unsolicited native full-read delivery commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeReadCommit {
    /// Target session reference.
    pub session: SessionRef,
    /// Target scoped skill key.
    pub key: SkillKey,
    /// Proof-carrying witness minted by `verify_native_promotion`.
    pub witness: VerifiedNativeReadWitness,
    /// Immutable host receipt timestamp in milliseconds.
    pub receipt_ts_ms: i64,
    /// Authenticated event timestamp in milliseconds.
    pub event_ts_ms: i64,
}

/// Atomic catalog publish bundle (revision + rows + diagnostics + registry update).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogPublishRequest {
    /// Expected current catalog revision.
    pub expected_revision: u64,
    /// Winning deduplicated skill metadata rows.
    pub records: Vec<IndexedSkillRecord>,
    /// Trusted root descriptors associated with the published catalog.
    pub roots: Vec<ScopedSkillRoot>,
    /// Authoritative next `ActiveCatalog` snapshot.
    pub catalog: ActiveCatalog,
    /// Validation diagnostics grouped by `scope_root_id`.
    pub issues_by_root: Vec<(String, Vec<SkillIssueRecord>)>,
}

/// Result of atomic catalog publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogPublishOutcome {
    /// Published cleanly under the new monotonic revision.
    Published {
        /// Newly committed catalog revision.
        revision: u64,
    },
    /// Current revision did not match `expected_revision`; caller must re-scan.
    RevisionConflict,
}

/// Result of a durable state-store operation.
pub type StoreResult<T> = Result<T, ApplicationError>;

/// Authoritative conditional durable state store port (object-safe, synchronous).
pub trait StateStorePort {
    /// Records an optional redacted observation without affecting operation admission.
    fn record_runtime_telemetry(
        &self,
        _session: Option<&SessionRef>,
        _observation: RuntimeTelemetry,
    ) -> StoreResult<()> {
        Ok(())
    }

    /// Transactional endpoint-keyed per-POST permit admission and consumption.
    fn admit_and_consume_post_permit(&self, req: &PostDebitRequest)
    -> StoreResult<PermitAdmission>;
    /// Loads circuit breaker state for `endpoint_key` (closed if absent).
    fn load_breaker(&self, endpoint_key: &str) -> StoreResult<BreakerState>;
    /// Atomically claims an open/expired half-open probe lease.
    fn claim_breaker_probe(&self, req: &ClaimProbeRequest) -> StoreResult<Option<ClaimedProbe>>;
    /// Atomically finalizes a breaker outcome under live epoch/owner fence.
    /// When the request references an embargo, verify both consumed permits
    /// were issued to the same operation under the original closed fence and
    /// that the referenced 429 post-image is still current.
    /// When the 429 carries an already observed auth permit, verify the same
    /// permit relationship and publish only the combined result.
    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> StoreResult<FenceResult<BreakerState>>;
    /// Loads a read-only snapshot of the full registry for diagnostics/tests.
    fn load_registry(&self) -> StoreResult<SessionRegistry>;
    /// Reads an authoritative session snapshot verifying exact scope and generation.
    fn load_session_snapshot(
        &self,
        session: &SessionRef,
        now_ms: u64,
    ) -> StoreResult<Option<SessionSnapshot>>;
    /// Atomically reserves the immutable prompt identity (and reaps expired owners)
    /// without blocking local skips or authorized cache hits (`M04`, `B03`).
    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> StoreResult<PromptReservationOutcome>;
    /// Claims exclusive live-send ownership with a durable expiry at the final live-send gate,
    /// reaping expired owners and finalizing `InFlight` if another unexpired owner is active.
    fn claim_prompt_owner(&self, req: &ClaimPromptOwnerRequest) -> StoreResult<PromptOwnerOutcome>;
    /// Releases only the matching owner and finalizes any still-unresolved reservation as skipped.
    /// A completed or superseded owner is harmless. This cleanup is safe to retry.
    fn finish_prompt(&self, commit: &SkippedTurnCommit) -> StoreResult<()>;
    /// Conditionally commits a scored turn, returning the authoritative committed decision (`B09`).
    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> StoreResult<FenceResult<CommittedTurnDecision>>;
    /// Conditionally commits a skipped/degraded turn with typed reason.
    fn commit_skipped_turn(&self, commit: &SkippedTurnCommit) -> StoreResult<FenceResult<()>>;
    /// OR-sets workspace touches once per authenticated tool ID in the addressed generation.
    fn record_workspace_touch(
        &self,
        session: &SessionRef,
        tool_id: &str,
        touch: TouchSet,
        event_ms: u64,
    ) -> StoreResult<bool>;
    /// Loads the persisted irreversible debounce mark for the addressed session generation.
    fn load_debounce_mark(&self, session: &SessionRef) -> StoreResult<Option<DebounceMark>>;
    /// Stages a correlated load in a transaction that verifies the scoped winner,
    /// canonical file digest and manifest-bound fingerprint against the active catalog.
    fn stage_load_request(&self, commit: &LoadStageCommit) -> StoreResult<LoadStageOutcome>;
    /// Commits a correlated terminal load report against the pending slot.
    fn apply_load_terminal_report(
        &self,
        commit: &LoadTerminalCommit,
    ) -> StoreResult<TransitionOutcome>;
    /// Commits an unsolicited verified native full read.
    fn apply_native_read_event(&self, commit: &NativeReadCommit) -> StoreResult<TransitionOutcome>;
    /// Applies a session lifecycle transition or verifies an exact committed replay atomically.
    fn apply_lifecycle(&self, event: &LifecycleTransition) -> StoreResult<LifecycleCommitOutcome>;
    /// Lists all active eligible skill records visible to `project_root`.
    fn list_eligible_skills(&self, project_root: &str) -> StoreResult<Vec<IndexedSkillRecord>>;
    /// Atomically reads the current catalog revision together with eligible skills (`M11`).
    fn list_eligible_skills_with_revision(
        &self,
        project_root: &str,
    ) -> StoreResult<(u64, Vec<RetrievalSkill>)>;
    /// Atomically reads the current catalog revision together with all pull-searchable winners.
    fn list_pull_skills_with_revision(
        &self,
        project_root: &str,
    ) -> StoreResult<(u64, Vec<RetrievalSkill>)>;
    /// Lists all registered skill roots (global, project, and configured extra roots) (`M05`).
    fn list_skill_roots(&self) -> StoreResult<Vec<ScopedSkillRoot>> {
        Ok(Vec::new())
    }
    /// Lists persisted library validation issues across all roots or one scope root.
    fn list_skill_issues(
        &self,
        _scope_root_id: Option<&str>,
    ) -> StoreResult<Vec<SkillIssueRecord>> {
        Ok(Vec::new())
    }
    /// Queries FTS5 lexical candidates and BM25 evidence for `query`.
    fn query_lexical_candidates(
        &self,
        project_root: &str,
        query: &str,
    ) -> StoreResult<Vec<LexicalCandidateHit>>;
    /// Atomically queries scope-isolated semantic lexical candidates at `expected_revision`.
    fn query_lexical_candidates_at_revision(
        &self,
        project_root: &str,
        query: &str,
        expected_revision: u64,
    ) -> StoreResult<Vec<LexicalCandidateHit>>;
    /// Atomically lists all pull-searchable active winners (including blank descriptions) at `revision`.
    fn list_pull_skills_at_revision(
        &self,
        project_root: &str,
        revision: u64,
    ) -> StoreResult<Vec<RetrievalSkill>>;
    /// Atomically queries scope-isolated pull-searchable lexical candidates at `expected_revision`.
    fn query_pull_lexical_candidates_at_revision(
        &self,
        project_root: &str,
        query: &str,
        expected_revision: u64,
    ) -> StoreResult<Vec<LexicalCandidateHit>>;
    /// Resolves a single active skill record by exact/canonical ID within `project_root`.
    fn load_skill_record(
        &self,
        project_root: &str,
        skill_id: &str,
    ) -> StoreResult<Option<IndexedSkillRecord>>;
    /// Resolves a trusted root descriptor for the current catalog.
    fn load_skill_root(&self, scope_root_id: &str) -> StoreResult<Option<ScopedSkillRoot>>;
    /// Atomically reads eligible skills only if `revision` is still active.
    fn list_eligible_skills_at_revision(
        &self,
        project_root: &str,
        revision: u64,
    ) -> StoreResult<Vec<RetrievalSkill>>;
    /// Atomically reads active winners with the operator's current session-scoped controls.
    fn list_session_skills_at_revision(
        &self,
        session: &SessionRef,
        revision: u64,
    ) -> StoreResult<Vec<RetrievalSkill>>;
    /// Fetches fenced visible winners in the requested order. Rejects missing or stale keys.
    fn hydrate_winners_at_revision(
        &self,
        project_root: &str,
        revision: u64,
        keys: &[SkillKey],
    ) -> StoreResult<Vec<IndexedSkillRecord>>;
    /// Atomically publishes catalog revision, winning rows, diagnostics, and registry update.
    fn publish_catalog_atomic(
        &self,
        req: &CatalogPublishRequest,
    ) -> StoreResult<CatalogPublishOutcome>;
    /// Checks SQLite WAL mode, FTS5 availability, and aggregate counts.
    fn health_check(&self) -> StoreResult<StoreHealth>;
}

/// Disposable `scores.sqlite3` cache port storing validated numeric observations only.
pub trait ScorerCachePort {
    /// Computes the irreversible versioned hex digest of `key` for debounce/cache identity (`B02`).
    fn batch_key_digest(&self, key: &AbstractCacheKey) -> String;
    /// Computes a versioned irreversible per-scope token digest for topic drift (`R02`).
    fn hash_topic_token(&self, scope_key: &str, token: &str) -> String;
    /// Looks up a cached batch by exact `AbstractCacheKey`.
    fn get_cached_batch(
        &self,
        key: &AbstractCacheKey,
    ) -> Result<Option<CacheBatch>, CacheLookupError>;
    /// Persists a validated complete batch (best-effort after fenced acceptance).
    fn put_cached_batch(&self, batch: &CacheBatch) -> Result<(), CacheLookupError>;
}
