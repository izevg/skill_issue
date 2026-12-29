//! Conditional, transactional durable state store and disposable scorer cache ports.

use skill_issue_domain::breaker::{BreakerParams, BreakerState, CompletionOutcome};
use skill_issue_domain::governor::{
    AbstractCacheKey, CacheBatch, CommittedPermit, GrantRequest, SkipReason, TouchSet,
    VerifiedNativeReadWitness,
};
use skill_issue_domain::retrieval::LexicalEvidence;
use skill_issue_domain::safety::{SkillIssueCode, SkillIssueSeverity};
use skill_issue_domain::session::{
    ActiveCatalog, BindingStatus, DeliveryChannel, FocusSnapshot, PendingSlot, ScoreObservation,
    SessionRef, SessionRegistry, SkillKey, TerminalPayload, TransitionOutcome,
};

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

/// FTS5 lexical candidate paired with raw BM25 and structural evidence.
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

/// Explicit outcome of a fenced durable mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FenceResult<T> {
    /// Live fence matched and the mutation committed atomically.
    Accepted(T),
    /// Fence check failed (stale owner, epoch, generation, or revision); state untouched.
    StaleFence,
}

/// Outcome of transactional endpoint-keyed permit admission and consumption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermitAdmission {
    /// Unique permit admitted and consumed atomically against live durable counters.
    Admitted(CommittedPermit),
    /// Admission denied by hard gate, breaker, lease, embargo, or finite budget cap.
    Denied(SkipReason),
}

/// Half-open probe lease fence attached to an outbound POST admission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeFence {
    /// Claimed owner identifier.
    pub owner: String,
    /// Monotonic fence epoch captured at claim.
    pub epoch: u64,
}

/// Transactional per-POST admission request partitioned by `endpoint_key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostDebitRequest {
    /// Canonical endpoint identity partitioning rolling 60s minute debits.
    pub endpoint_key: String,
    /// Pure governor grant inputs (scope, timestamp, deadline, config).
    pub grant: GrantRequest,
    /// Optional half-open probe lease fence rechecked inside the write transaction.
    pub probe_fence: Option<ProbeFence>,
}

/// Request to atomically claim an expired/open breaker probe lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimProbeRequest {
    /// Canonical endpoint identity.
    pub endpoint_key: String,
    /// Breaker tuning parameters.
    pub params: BreakerParams,
    /// Unique owner identifier for the probe lease.
    pub owner: String,
    /// Current timestamp in milliseconds.
    pub now_ms: i64,
}

/// Granted half-open probe lease metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedProbe {
    /// Persisted half-open breaker state.
    pub breaker: BreakerState,
    /// Granted lease owner.
    pub owner: String,
    /// Granted monotonic fence epoch.
    pub epoch: u64,
}

/// Optional lease owner and monotonic epoch fencing breaker completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakerFence {
    /// Optional half-open lease owner (`None` when admitted in `Closed`).
    pub owner: Option<String>,
    /// Captured fence epoch.
    pub epoch: u64,
}

/// Fenced breaker completion request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakerFinalizeRequest {
    /// Canonical endpoint identity.
    pub endpoint_key: String,
    /// Breaker tuning parameters.
    pub params: BreakerParams,
    /// Captured lease owner and fence epoch.
    pub fence: BreakerFence,
    /// Classified outcome (`Http429`, `Auth`, `Success`, etc.).
    pub outcome: CompletionOutcome,
    /// Current timestamp in milliseconds.
    pub now_ms: i64,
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
    /// Non-empty normalized topic signature terms.
    pub topic_terms: Vec<String>,
    /// True when a later substantive prompt has not been resolved semantically.
    pub unresolved_substantive: bool,
}

/// Persisted push debounce mark scoped to generation and exact authorized batch identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebounceMark {
    /// Session context generation.
    pub generation: u64,
    /// Exact authorized batch identity digest/body signature.
    pub batch_identity: String,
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
    /// Active bindings belonging to this exact generation.
    pub bindings: Vec<BindingSnapshot>,
}

/// Request to atomically reserve a turn and acquire single-flight ownership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservePromptRequest {
    /// Verified session reference and generation.
    pub session: SessionRef,
    /// Immutable prompt event ID.
    pub prompt_id: String,
    /// Prompt payload digest.
    pub request_digest: String,
    /// Authenticated immutable event timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Single-flight owner token claiming this turn.
    pub owner_token: String,
}

/// Outcome of conditional single-flight prompt reservation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptReservationOutcome {
    /// Turn reserved and single-flight claim acquired.
    Reserved {
        /// Allocated turn sequence.
        turn_seq: u64,
        /// Granted owner token.
        owner_token: String,
        /// Catalog revision frozen at reservation time.
        catalog_revision: u64,
    },
    /// Duplicate, stale, tombstoned, or invalid session reference.
    Duplicate,
    /// Another active owner holds the turn single-flight slot.
    InFlight,
}

/// Conditional atomic commit for a scored push turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoredTurnCommit {
    /// Target session reference.
    pub session: SessionRef,
    /// Prompt event ID.
    pub prompt_id: String,
    /// Reserved turn sequence.
    pub turn_seq: u64,
    /// Single-flight owner token acquired at reservation.
    pub owner_token: String,
    /// Catalog revision frozen for scoring.
    pub catalog_revision: u64,
    /// Privacy policy revision frozen for scoring.
    pub policy_revision: u32,
    /// Canonical endpoint identity used for scoring.
    pub endpoint_key: String,
    /// Verified observations keyed by active catalog binding.
    pub observations: Vec<(SkillKey, ScoreObservation)>,
    /// Final packed recommendation keys with explicit re-ask flag.
    pub final_list: Vec<(SkillKey, bool)>,
    /// Snapshot of workspace focus used for scoring.
    pub focus: Option<FocusSnapshot>,
    /// True only for complete accepted batches; false preserves focus on partial batches.
    pub consume_focus: bool,
    /// True on substantive topic/goal reset.
    pub reset_covered: bool,
    /// Policy required-exit threshold in basis points.
    pub required_exit_bps: u16,
    /// Authenticated prompt timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Updated complete-semantic anchor (`None` on partial batches).
    pub new_anchor: Option<SemanticAnchor>,
    /// Optional debounce mark persisted atomically.
    pub debounce_mark: Option<DebounceMark>,
}

/// Conditional atomic commit for a skipped/degraded push turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedTurnCommit {
    /// Target session reference.
    pub session: SessionRef,
    /// Prompt event ID.
    pub prompt_id: String,
    /// Reserved turn sequence.
    pub turn_seq: u64,
    /// Single-flight owner token acquired at reservation.
    pub owner_token: String,
    /// Authenticated event timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Machine-readable skip/no-output reason.
    pub reason: SkipReason,
    /// True when unresolved substantive input invalidates any prior `StableAck` anchor.
    pub invalidate_anchor: bool,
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

/// Shared metadata for session-scoped lifecycle commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEventMeta {
    /// Target session reference.
    pub session: SessionRef,
    /// Immutable host event identifier.
    pub source_id: String,
    /// Authenticated event timestamp in milliseconds.
    pub event_ts_ms: i64,
}

/// Atomic lifecycle transition command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleTransition {
    /// Start root session at generation 1.
    Start(SessionEventMeta),
    /// Increment context generation and clear focus.
    Compact {
        /// Target session and immutable event metadata.
        meta: SessionEventMeta,
        /// Expected current generation.
        expected_gen: u64,
    },
    /// Fork fresh child session at generation 1.
    Fork {
        /// Existing live parent session.
        parent: SessionRef,
        /// New child session.
        child: SessionRef,
        /// Event timestamp in milliseconds.
        event_ts_ms: i64,
    },
    /// Permanently tombstone session preserving rolling-minute debits.
    Retire(SessionEventMeta),
}

/// Atomic catalog publish bundle (revision + rows + diagnostics + registry update).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogPublishRequest {
    /// Expected current catalog revision.
    pub expected_revision: u64,
    /// Winning deduplicated skill metadata rows.
    pub records: Vec<IndexedSkillRecord>,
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

/// Authoritative conditional durable state store port (object-safe, synchronous).
pub trait StateStorePort {
    /// Transactional endpoint-keyed per-POST permit admission and consumption.
    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> Result<PermitAdmission, ApplicationError>;
    /// Loads circuit breaker state for `endpoint_key` (closed if absent).
    fn load_breaker(&self, endpoint_key: &str) -> Result<BreakerState, ApplicationError>;
    /// Atomically claims an open/expired half-open probe lease.
    fn claim_breaker_probe(
        &self,
        req: &ClaimProbeRequest,
    ) -> Result<Option<ClaimedProbe>, ApplicationError>;
    /// Atomically finalizes a breaker outcome under live epoch/owner fence.
    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> Result<FenceResult<BreakerState>, ApplicationError>;
    /// Loads a read-only snapshot of the full registry for diagnostics/tests.
    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError>;
    /// Reads an authoritative session snapshot verifying exact scope and generation.
    fn load_session_snapshot(
        &self,
        session: &SessionRef,
        now_ms: u64,
    ) -> Result<Option<SessionSnapshot>, ApplicationError>;
    /// Atomically reserves a prompt turn and acquires single-flight ownership.
    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError>;
    /// Conditionally commits a scored turn preserving concurrent newer touches.
    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError>;
    /// Conditionally commits a skipped/degraded turn with typed reason.
    fn commit_skipped_turn(
        &self,
        commit: &SkippedTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError>;
    /// OR-sets verified workspace touch bits in the addressed live generation.
    fn record_workspace_touch(
        &self,
        session: &SessionRef,
        touch: TouchSet,
        event_ms: u64,
    ) -> Result<bool, ApplicationError>;
    /// Loads the persisted debounce mark for the addressed session generation.
    fn load_debounce_mark(
        &self,
        session: &SessionRef,
    ) -> Result<Option<DebounceMark>, ApplicationError>;
    /// Persists the debounce mark for the addressed session generation.
    fn record_debounce_mark(
        &self,
        session: &SessionRef,
        mark: &DebounceMark,
    ) -> Result<(), ApplicationError>;
    /// Stages a correlated load request atomically against current catalog state.
    fn stage_load_request(
        &self,
        session: &SessionRef,
        key: &SkillKey,
        slot: PendingSlot,
        event_ts_ms: i64,
    ) -> Result<TransitionOutcome, ApplicationError>;
    /// Commits a correlated terminal load report against the pending slot.
    fn apply_load_terminal_report(
        &self,
        commit: &LoadTerminalCommit,
    ) -> Result<TransitionOutcome, ApplicationError>;
    /// Commits an unsolicited verified native full read.
    fn apply_native_read_event(
        &self,
        commit: &NativeReadCommit,
    ) -> Result<TransitionOutcome, ApplicationError>;
    /// Applies a session lifecycle transition atomically.
    fn apply_lifecycle(
        &self,
        event: &LifecycleTransition,
    ) -> Result<TransitionOutcome, ApplicationError>;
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
    /// Atomically publishes catalog revision, winning rows, diagnostics, and registry update.
    fn publish_catalog_atomic(
        &self,
        req: &CatalogPublishRequest,
    ) -> Result<CatalogPublishOutcome, ApplicationError>;
    /// Checks SQLite WAL mode, FTS5 availability, and aggregate counts.
    fn health_check(&self) -> Result<StoreHealth, ApplicationError>;
}

/// Disposable `scores.sqlite3` cache port storing validated numeric observations only.
pub trait ScorerCachePort {
    /// Looks up a cached batch by exact `AbstractCacheKey`.
    fn get_cached_batch(
        &self,
        key: &AbstractCacheKey,
    ) -> Result<Option<CacheBatch>, CacheLookupError>;
    /// Persists a validated complete batch (best-effort after fenced acceptance).
    fn put_cached_batch(&self, batch: &CacheBatch) -> Result<(), CacheLookupError>;
}
