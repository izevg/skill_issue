//! Core data types for namespaced sessions, authoritative catalog, and receipts.

use std::collections::BTreeMap;

use crate::DomainError;

/// Inclusive replay-horizon pruning window (7 days in milliseconds).
pub const PRUNE_HORIZON_MS: i64 = 604_800_000;

/// Verified harness namespace isolating session IDs across coding agents.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HarnessNamespace {
    /// OpenAI Codex harness.
    Codex,
    /// Claude Code harness.
    Claude,
    /// Cursor harness.
    Cursor,
    /// Antigravity harness.
    Antigravity,
    /// Other explicitly named harness.
    Custom(String),
}

impl HarnessNamespace {
    /// True when the harness identifier is non-empty.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Custom(name) => !name.is_empty(),
            Self::Codex | Self::Claude | Self::Cursor | Self::Antigravity => true,
        }
    }
}

/// Typed host session identity distinguishing root from child/subagent sessions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HostIdentity {
    /// Top-level session ID.
    Root(String),
    /// Subagent/child session ID.
    Child(String),
}

impl HostIdentity {
    /// True when the underlying host identifier is non-empty.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Root(id) | Self::Child(id) => !id.is_empty(),
        }
    }
}

/// Namespaced session lookup key (matches Lean `SessionKey`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionKey {
    /// Harness namespace.
    pub harness: HarnessNamespace,
    /// Typed root or child host identity.
    pub host: HostIdentity,
}

/// Project and worktree scope isolating sessions across repositories.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeKey {
    /// Canonical repository/project root identifier.
    pub project_root: String,
    /// Worktree identifier within the project.
    pub worktree_id: String,
}

impl ScopeKey {
    /// Constructs a scope key.
    pub fn new(project_root: impl Into<String>, worktree_id: impl Into<String>) -> Self {
        Self {
            project_root: project_root.into(),
            worktree_id: worktree_id.into(),
        }
    }

    /// True when both scope components are non-empty.
    pub fn is_valid(&self) -> bool {
        !self.project_root.is_empty() && !self.worktree_id.is_empty()
    }
}

/// Verified namespaced session reference including scope and generation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionRef {
    /// Harness-namespaced host identity.
    pub key: SessionKey,
    /// Project/worktree scope.
    pub scope: ScopeKey,
    /// Context generation (starts at 1 and increases monotonically).
    pub generation: u64,
}

impl SessionRef {
    /// Validates and constructs a root session reference at generation 1.
    pub fn try_root(
        harness: HarnessNamespace,
        scope: ScopeKey,
        host_id: impl Into<String>,
    ) -> Result<Self, DomainError> {
        let host = HostIdentity::Root(host_id.into());
        let candidate = Self {
            key: SessionKey { harness, host },
            scope,
            generation: 1,
        };
        candidate.validate()?;
        Ok(candidate)
    }

    /// Validates and constructs a child session reference at generation 1.
    pub fn try_child(
        harness: HarnessNamespace,
        scope: ScopeKey,
        child_id: impl Into<String>,
    ) -> Result<Self, DomainError> {
        let host = HostIdentity::Child(child_id.into());
        let candidate = Self {
            key: SessionKey { harness, host },
            scope,
            generation: 1,
        };
        candidate.validate()?;
        Ok(candidate)
    }

    /// Validates all identity fields and `generation >= 1`.
    pub fn validate(&self) -> Result<(), DomainError> {
        if !self.key.harness.is_valid() {
            return Err(DomainError::EmptyField("harness"));
        }
        if !self.key.host.is_valid() {
            return Err(DomainError::EmptyField("host_id"));
        }
        if !self.scope.is_valid() {
            return Err(DomainError::EmptyField("scope"));
        }
        if self.generation < 1 {
            return Err(DomainError::EmptyField("generation"));
        }
        Ok(())
    }

    /// Returns a copy targeting `generation`.
    pub fn with_generation(&self, generation: u64) -> Self {
        Self {
            key: self.key.clone(),
            scope: self.scope.clone(),
            generation,
        }
    }
}

/// Scoped skill identity bound to its content/catalog version hash.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkillKey {
    /// Winning catalog root identifier (`global`, `extra:*`, `project:*`).
    pub scope_root_id: String,
    /// Stable skill identifier.
    pub skill_id: String,
    /// Canonical catalog fingerprint/version hash for this skill revision.
    pub version_hash: String,
}

impl SkillKey {
    /// Constructs a versioned scoped skill key.
    pub fn new(
        scope_root_id: impl Into<String>,
        skill_id: impl Into<String>,
        version_hash: impl Into<String>,
    ) -> Self {
        Self {
            scope_root_id: scope_root_id.into(),
            skill_id: skill_id.into(),
            version_hash: version_hash.into(),
        }
    }

    /// Returns the unversioned `(scope_root_id, skill_id)` map key.
    pub fn slot_id(&self) -> (String, String) {
        (self.scope_root_id.clone(), self.skill_id.clone())
    }

    /// True when all key components are non-empty.
    pub fn is_valid(&self) -> bool {
        !self.scope_root_id.is_empty() && !self.skill_id.is_empty() && !self.version_hash.is_empty()
    }
}

/// Authoritative catalog entry separated from per-session bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    /// Active scoped key and fingerprint.
    pub key: SkillKey,
    /// Canonical file digest.
    pub digest: String,
    /// Canonical UTF-8 byte count.
    pub bytes: u64,
    /// Whether the skill is currently readable and active.
    pub available: bool,
}

/// Authoritative catalog snapshot guarded by monotonic revision.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveCatalog {
    /// Monotonic catalog revision.
    pub revision: u64,
    /// Active entries indexed by `(scope_root_id, skill_id)`.
    pub entries: BTreeMap<(String, String), CatalogEntry>,
}

/// Verified delivery channel for full skill contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeliveryChannel {
    /// Delivered via stdio MCP `load_skill`.
    Mcp,
    /// Delivered via CLI JSON `skill-issue load`.
    Cli,
    /// Delivered via verified full native file read.
    Native,
}

/// Disjoint typed event receipt namespaces preventing aliasing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventReceipt {
    /// Initial session start.
    Start { source_id: String },
    /// Fork creating a distinct child identity.
    Fork { generation: u64, child: SessionKey },
    /// Context invalidation advancing generation.
    Invalidate { generation: u64, source_id: String },
    /// Turn skipped by governor.
    TurnSkipped { generation: u64, turn_seq: u64 },
    /// Turn scored commit.
    TurnScored { generation: u64, turn_seq: u64 },
    /// Correlated load request.
    RequestLoad { generation: u64, invocation_id: u64 },
    /// Correlated terminal load result.
    LoadTerminal {
        generation: u64,
        invocation_id: u64,
        class: TerminalClass,
    },
    /// Unsolicited verified native read.
    NativeRead { generation: u64, tool_id: String },
    /// Session retirement.
    Retire { generation: u64, source_id: String },
}

/// Disjoint terminal report classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TerminalClass {
    /// Full verified model-visible delivery.
    FullSuccess,
    /// Correlated partial read.
    Partial,
    /// Correlated failure.
    Failed,
    /// Scheduler-reported timeout after deadline.
    TimedOut,
}

/// Immutable origin key fencing native read promotion across timeout/failure.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NativeOriginKey {
    /// Namespaced session key.
    pub session: SessionKey,
    /// Originating generation.
    pub generation: u64,
    /// Authenticated immutable host tool-use identifier.
    pub tool_id: String,
}

/// Retained pending native origin preventing late receipt reinterpretation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingNativeOrigin {
    /// Originating invocation ID.
    pub invocation_id: u64,
    /// Recorded terminal class once closed (retained across replay horizon).
    pub terminal: Option<TerminalClass>,
}

/// Reserved turn sequence awaiting score or skip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnReservation {
    /// Authenticated immutable prompt event timestamp.
    pub event_ts_ms: i64,
    /// Allocated generation-scoped turn sequence.
    pub turn_seq: u64,
    /// Digest of the prompt payload.
    pub request_digest: String,
    /// True once finalized by `TurnScored` or `TurnSkipped`.
    pub finalized: bool,
}

/// Pending load correlation slot while awaiting a terminal receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSlot {
    /// Immutable invocation identifier.
    pub invocation_id: u64,
    /// Delivery channel used for the load request.
    pub channel: DeliveryChannel,
    /// Expected catalog fingerprint/version hash.
    pub version_hash: String,
    /// Session generation at request time.
    pub generation: u64,
    /// Staged canonical UTF-8 byte count.
    pub expected_bytes: u64,
    /// Digest of the full staged canonical bytes.
    pub expected_digest: String,
    /// Inclusive deadline timestamp in milliseconds.
    pub deadline_ms: i64,
    /// Whether the staged request covered the whole file.
    pub whole_file: bool,
    /// Optional authenticated host tool-use ID (mandatory for `Native`).
    pub tool_id: Option<String>,
}

/// Lifecycle state of a single `(session, skill)` binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingStatus {
    /// Tracked without active recommendation or verified delivery.
    Fresh,
    /// Recommended via push hook; not yet verified as delivered.
    Recommended,
    /// Correlated whole-file load requested and awaiting terminal confirmation.
    LoadPending(PendingSlot),
    /// Full canonical content verified as visible in the active context generation.
    Delivered,
    /// Correlated load failed, returned partial data, or timed out.
    LoadUnknown,
    /// Invalidated by generation compaction, catalog change, or deactivation.
    Deactivated,
}

/// Tracked metadata for a single skill binding within a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingRecord {
    /// Active scoped key and version hash.
    pub key: SkillKey,
    /// Session generation to which this binding belongs.
    pub generation: u64,
    /// Current delivery status.
    pub status: BindingStatus,
    /// Channel that produced verified delivery, if any.
    pub delivered_via: Option<DeliveryChannel>,
    /// Verified delivery receipt timestamp in milliseconds.
    pub delivered_at_ms: Option<i64>,
    /// Turn sequence when last recommended.
    pub last_recommended_turn: Option<u64>,
    /// Total recommendation count in this generation.
    pub rec_count: u32,
    /// Armed re-entry flag after dropping below `required_exit_bps`.
    pub reentry_armed: bool,
}

impl BindingRecord {
    /// Creates a `Fresh` binding record for the given key and generation.
    pub fn fresh(key: SkillKey, generation: u64) -> Self {
        Self {
            key,
            generation,
            status: BindingStatus::Fresh,
            delivered_via: None,
            delivered_at_ms: None,
            last_recommended_turn: None,
            rec_count: 0,
            reentry_armed: false,
        }
    }
}

/// Immutable terminal load outcome paired with its pending correlation data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalPayload {
    /// Verified full model-visible receipt matching staged bytes and digest.
    FullSuccess {
        /// Digest of observed full canonical bytes.
        digest: String,
        /// Byte count of observed full canonical bytes.
        bytes: u64,
        /// Receipt timestamp in milliseconds.
        receipt_ts_ms: i64,
        /// Confirmed whole-file untransformed visibility.
        whole_untransformed: bool,
    },
    /// Correlated partial read result.
    Partial { reason: String },
    /// Correlated load failure.
    Failed { reason: String },
    /// Scheduler-reported timeout strictly after deadline.
    TimedOut { sampled_ms: i64 },
}

impl TerminalPayload {
    /// Returns the disjoint terminal class.
    pub fn class(&self) -> TerminalClass {
        match self {
            Self::FullSuccess { .. } => TerminalClass::FullSuccess,
            Self::Partial { .. } => TerminalClass::Partial,
            Self::Failed { .. } => TerminalClass::Failed,
            Self::TimedOut { .. } => TerminalClass::TimedOut,
        }
    }
}

/// Complete pure state for a single live session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionState {
    /// Verified session reference and current generation.
    pub session_ref: SessionRef,
    /// Optional parent session key for forked children.
    pub parent_key: Option<SessionKey>,
    /// Active bindings indexed by `(scope_root_id, skill_id)`.
    pub bindings: BTreeMap<(String, String), BindingRecord>,
    /// Inclusive replay watermark timestamp (`event_ts <= watermark` rejected).
    pub watermark_ms: i64,
    /// Latest reserved prompt timestamp.
    pub latest_prompt_ts_ms: i64,
    /// Next generation-scoped turn sequence (starts at 1).
    pub next_turn_seq: u64,
    /// Highest committed turn sequence fencing older completions.
    pub last_applied_turn_seq: u64,
    /// Default cooldown turns before an armed re-entry may push again.
    pub cooldown_turns: u64,
}

impl SessionState {
    /// Initializes a live session at generation 1 with empty bindings.
    pub fn new(session_ref: SessionRef) -> Self {
        Self {
            session_ref,
            parent_key: None,
            bindings: BTreeMap::new(),
            watermark_ms: -1,
            latest_prompt_ts_ms: -1,
            next_turn_seq: 1,
            last_applied_turn_seq: 0,
            cooldown_turns: 2,
        }
    }
}

/// Why a candidate was suppressed from push recommendation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuppressionReason {
    /// Verified delivery exists for the exact `(skill_id, version_hash, generation)`.
    AlreadyDelivered,
    /// Correlated whole-file load is currently pending.
    LoadPending,
    /// Binding is already recommended with no explicit re-ask and no cooled-down re-entry.
    AlreadyRecommended,
}

/// Result of checking push suppression for a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuppressionDecision {
    /// Candidate is eligible for push recommendation.
    Allow,
    /// Candidate must be suppressed.
    Suppress(SuppressionReason),
}

/// Result of applying a single event to the session registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionOutcome {
    /// Event was admitted and mutated registry state.
    Applied,
    /// Event was rejected before mutating state.
    NoOp,
}
