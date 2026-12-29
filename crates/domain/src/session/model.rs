//! Core data types for session identity, skill bindings, and FSM events.

use std::collections::{BTreeMap, BTreeSet};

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

/// Verified session reference including scope, optional child ID, and generation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionRef {
    /// Project/worktree scope.
    pub scope: ScopeKey,
    /// Host-issued session identifier (never derived from CWD).
    pub session_id: String,
    /// Optional subagent/child session identifier.
    pub child_id: Option<String>,
    /// Context generation (starts at 1 and increases monotonically).
    pub generation: u64,
}

impl SessionRef {
    /// Creates a root session reference starting at generation 1.
    pub fn root(scope: ScopeKey, session_id: impl Into<String>) -> Self {
        Self {
            scope,
            session_id: session_id.into(),
            child_id: None,
            generation: 1,
        }
    }

    /// Creates a child session reference starting at generation 1.
    pub fn child(
        scope: ScopeKey,
        session_id: impl Into<String>,
        child_id: impl Into<String>,
    ) -> Self {
        Self {
            scope,
            session_id: session_id.into(),
            child_id: Some(child_id.into()),
            generation: 1,
        }
    }

    /// True when scope, session ID, optional child ID, and generation are valid.
    pub fn is_valid(&self) -> bool {
        let child_ok = self.child_id.as_deref().is_none_or(|c| !c.is_empty());
        self.scope.is_valid() && !self.session_id.is_empty() && child_ok && self.generation >= 1
    }

    /// Returns the identity key without generation for session lookup and tombstones.
    pub fn identity(&self) -> (ScopeKey, String, Option<String>) {
        (
            self.scope.clone(),
            self.session_id.clone(),
            self.child_id.clone(),
        )
    }

    /// True when `other` matches this session's exact scope, ID, child ID, and generation.
    pub fn matches_exact(&self, other: &Self) -> bool {
        self == other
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

    /// True when all key components are non-empty.
    pub fn is_valid(&self) -> bool {
        !self.scope_root_id.is_empty() && !self.skill_id.is_empty() && !self.version_hash.is_empty()
    }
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
    Partial {
        /// Diagnostic reason.
        reason: String,
    },
    /// Correlated load failure.
    Failed {
        /// Diagnostic reason.
        reason: String,
    },
    /// Scheduler-reported timeout strictly after deadline.
    TimedOut {
        /// Sampled scheduler timestamp in milliseconds.
        sampled_ms: i64,
    },
}

/// Events accepted by the pure session state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// Record a push recommendation for `key` at `turn_seq`.
    EmitRecommendation {
        /// Target session reference (exact generation required).
        target: SessionRef,
        /// Immutable event identifier for replay deduplication.
        event_id: String,
        /// Target scoped skill key.
        key: SkillKey,
        /// Turn sequence allocating this recommendation.
        turn_seq: u64,
        /// Explicit same-turn user re-ask override.
        explicit_reask: bool,
    },
    /// Stage a correlated load request.
    RequestLoad {
        /// Target session reference (exact generation required).
        target: SessionRef,
        /// Immutable event identifier.
        event_id: String,
        /// Target scoped skill key.
        key: SkillKey,
        /// Pending correlation slot.
        slot: PendingSlot,
    },
    /// Apply a correlated terminal load report.
    LoadTerminal {
        /// Target session reference (exact generation required).
        target: SessionRef,
        /// Immutable event identifier.
        event_id: String,
        /// Target scoped skill key.
        key: SkillKey,
        /// Invocation identifier matching the active pending slot.
        invocation_id: u64,
        /// Channel matching the active pending slot.
        channel: DeliveryChannel,
        /// Terminal outcome evidence.
        payload: TerminalPayload,
    },
    /// Observe an unsolicited verified full native read.
    NativeReadObserved {
        /// Target session reference (exact generation required).
        target: SessionRef,
        /// Immutable event identifier.
        event_id: String,
        /// Target scoped skill key.
        key: SkillKey,
        /// Authenticated host tool-use identifier.
        tool_id: String,
        /// Digest of full canonical bytes.
        digest: String,
        /// Byte count of full canonical bytes.
        bytes: u64,
        /// Receipt timestamp in milliseconds.
        receipt_ts_ms: i64,
        /// Confirmed whole-file untransformed visibility.
        whole_untransformed: bool,
    },
    /// Advance active binding version hash (catalog update), invalidating prior delivery.
    CatalogUpdated {
        /// Target session reference (exact generation required).
        target: SessionRef,
        /// Immutable event identifier.
        event_id: String,
        /// New active versioned key for the same `(scope_root_id, skill_id)`.
        new_key: SkillKey,
    },
    /// Deactivate a binding explicitly.
    Deactivate {
        /// Target session reference (exact generation required).
        target: SessionRef,
        /// Immutable event identifier.
        event_id: String,
        /// Target scoped skill key.
        key: SkillKey,
    },
    /// Arm or clear re-entry on a `Recommended` binding after EMA drops below exit threshold.
    SetReentryArmed {
        /// Target session reference (exact generation required).
        target: SessionRef,
        /// Immutable event identifier.
        event_id: String,
        /// Target scoped skill key.
        key: SkillKey,
        /// Desired flag value.
        armed: bool,
    },
}

/// Complete pure state for a single live (or retired) session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionState {
    /// Verified session reference and current generation.
    pub session_ref: SessionRef,
    /// Optional parent session identity for forked children.
    pub parent_id: Option<(ScopeKey, String, Option<String>)>,
    /// True once retired; tombstoned sessions never revive (`THM-SM-07`).
    pub retired: bool,
    /// Active bindings indexed by `(scope_root_id, skill_id)`.
    pub bindings: BTreeMap<(String, String), BindingRecord>,
    /// Deduplicated immutable event identifiers already applied.
    pub seen_events: BTreeSet<String>,
    /// Seen invocation identifiers preventing reuse.
    pub seen_invocations: BTreeSet<u64>,
    /// Retained `(generation, tool_id)` origins from pending native loads.
    pub pending_native_origins: BTreeSet<(u64, String)>,
    /// Default cooldown turns before an armed re-entry may push again.
    pub cooldown_turns: u64,
}

impl SessionState {
    /// Initializes a live session at generation 1 with empty bindings.
    pub fn new(session_ref: SessionRef) -> Self {
        Self {
            session_ref,
            parent_id: None,
            retired: false,
            bindings: BTreeMap::new(),
            seen_events: BTreeSet::new(),
            seen_invocations: BTreeSet::new(),
            pending_native_origins: BTreeSet::new(),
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

/// Result of applying a single event to a session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionOutcome {
    /// Event was admitted and mutated session state.
    Applied,
    /// Event was rejected (stale generation, wrong scope/child, duplicate, retired, or invalid).
    NoOp,
}
