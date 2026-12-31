//! Core data types for namespaced sessions, authoritative catalog, and receipts.

use std::cmp::Reverse;
use std::collections::BTreeMap;

pub use super::scoring_types::BindingReason;
use crate::DomainError;
use crate::activation::Tier;
use crate::governor::touch_set::TouchFocus;

/// Inclusive replay-horizon pruning window (7 days in milliseconds).
pub const PRUNE_HORIZON_MS: i64 = 604_800_000;
/// Maximum allowed positive clock skew for authenticated event timestamps (60 seconds).
pub const MAX_FUTURE_SKEW_MS: i64 = 60_000;
/// Idle expiry window required before an unpinned session may be retired (30 days).
pub const SESSION_RETIRE_TTL_MS: i64 = 30 * 86_400_000;

/// Checks replay horizon and future clock skew against trusted `now_ms`:
/// `event_ts_ms >= 0 && event_ts_ms > now_ms - PRUNE_HORIZON_MS && event_ts_ms <= now_ms + MAX_FUTURE_SKEW_MS`.
pub fn valid_event_time(event_ts_ms: i64, now_ms: i64) -> bool {
    let cut = now_ms.saturating_sub(PRUNE_HORIZON_MS);
    let max_ts = now_ms.saturating_add(MAX_FUTURE_SKEW_MS);
    event_ts_ms >= 0 && event_ts_ms > cut && event_ts_ms <= max_ts
}

pub use crate::identity::{
    HarnessNamespace, HostIdentity, ScopeKey, SessionKey, SessionRef, SkillKey,
};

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
    /// Shadowing scope priority (`project=100`, `extra=50`, `global=10`).
    pub scope_priority: u16,
    /// Owning canonical project root (`None` for global or user-global extra roots).
    pub project_key: Option<String>,
    /// Normalized relative path inside the root for deterministic tie-breaking.
    pub rel_path: String,
}

impl CatalogEntry {
    /// Convenience constructor for global-scope entries (priority 10, no project owner).
    pub fn global(key: SkillKey, digest: impl Into<String>, bytes: u64, available: bool) -> Self {
        let rel_path = format!("skills/{}/SKILL.md", key.skill_id);
        Self {
            key,
            digest: digest.into(),
            bytes,
            available,
            scope_priority: 10,
            project_key: None,
            rel_path,
        }
    }
}

/// Authoritative catalog snapshot guarded by monotonic revision.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveCatalog {
    /// Monotonic catalog revision.
    pub revision: u64,
    /// Active entries indexed by `(scope_root_id, skill_id)`.
    pub entries: BTreeMap<(String, String), CatalogEntry>,
}

impl ActiveCatalog {
    /// Resolves the active deterministic shadowing winner for `(project_root, skill_id)`.
    ///
    /// Inactive rows (`available == false`) are excluded BEFORE ranking (`M01`).
    pub fn active_winner(&self, project_root: &str, skill_id: &str) -> Option<&CatalogEntry> {
        self.entries
            .values()
            .filter(|e| {
                e.available
                    && e.key.skill_id == skill_id
                    && e.project_key
                        .as_deref()
                        .is_none_or(|owner| owner == project_root)
            })
            .min_by_key(|e| {
                (
                    Reverse(e.scope_priority),
                    e.key.scope_root_id.as_str(),
                    e.rel_path.as_str(),
                )
            })
    }

    /// Computes the active winner map (`skill_id -> winner`) visible to `project_root`.
    pub fn winners_for_project(&self, project_root: &str) -> BTreeMap<&str, &CatalogEntry> {
        let mut winners: BTreeMap<&str, &CatalogEntry> = BTreeMap::new();
        for entry in self.entries.values() {
            if !entry.available
                || !entry
                    .project_key
                    .as_deref()
                    .is_none_or(|owner| owner == project_root)
            {
                continue;
            }
            let rank = (
                Reverse(entry.scope_priority),
                entry.key.scope_root_id.as_str(),
                entry.rel_path.as_str(),
            );
            let replace = winners.get(entry.key.skill_id.as_str()).is_none_or(|cur| {
                let cur_rank = (
                    Reverse(cur.scope_priority),
                    cur.key.scope_root_id.as_str(),
                    cur.rel_path.as_str(),
                );
                rank < cur_rank
            });
            if replace {
                winners.insert(entry.key.skill_id.as_str(), entry);
            }
        }
        winners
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

/// Disjoint typed event receipt namespaces preventing aliasing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventReceipt {
    /// Initial session start.
    Start { source_id: String },
    /// Fork creating a distinct child identity.
    Fork { generation: u64, child: SessionKey },
    /// Context invalidation advancing generation.
    Invalidate { generation: u64, source_id: String },
    /// Session resume advancing generation with unverified prior delivery continuity.
    Resume { generation: u64, source_id: String },
    /// Turn skipped by governor.
    TurnSkipped { generation: u64, turn_seq: u64 },
    /// Turn scored commit.
    TurnScored { generation: u64, turn_seq: u64 },
    /// Invocation first so the ordered ledger can seek across retained generations.
    RequestLoad { invocation_id: u64, generation: u64 },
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
    /// Catalog revision observed at reservation time.
    pub catalog_revision: u64,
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
    /// Scored and eligible for recommendation.
    Eligible,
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
    /// Highest applied score observation sequence for this slot.
    pub applied_seq_floor: u64,
    /// Latest accepted score and eligibility.
    pub score: Option<ScoreObservation>,
    /// Redacted routing reason for the most recent scoring decision.
    pub last_reason: Option<BindingReason>,
}

/// Verified activation result for one catalog binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScoreObservation {
    /// Observed score in basis points.
    pub score_bps: u16,
    /// Smoothed score in basis points.
    pub ema_bps: u16,
    /// Verified activation tier.
    pub tier: Tier,
    /// Verdict of the current eligibility checks.
    pub eligible: bool,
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
            applied_seq_floor: 0,
            score: None,
            last_reason: None,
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
    pub(in crate::session) session_ref: SessionRef,
    pub(in crate::session) touch_focus: TouchFocus,
    /// Optional parent session key for forked children.
    pub parent_key: Option<SessionKey>,
    /// Active bindings indexed by `(scope_root_id, skill_id)`.
    pub bindings: BTreeMap<(String, String), BindingRecord>,
    /// Whether the operator pinned this session against retirement/pruning.
    pub pinned: bool,
    /// Most recent trusted activity timestamp in milliseconds.
    pub last_activity_ms: i64,
    /// Immutable authenticated creation time of this session.
    pub created_at_ms: i64,
    /// Latest authenticated compact or resume timestamp retained for this session.
    pub(super) generation_floor_ms: i64,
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
    /// Initializes session state for a validated reference, with empty bindings.
    pub fn new(session_ref: SessionRef) -> Result<Self, DomainError> {
        session_ref.validate()?;
        Ok(Self {
            session_ref,
            touch_focus: TouchFocus::default(),
            parent_key: None,
            bindings: BTreeMap::new(),
            pinned: false,
            last_activity_ms: 0,
            created_at_ms: 0,
            generation_floor_ms: 0,
            watermark_ms: -1,
            latest_prompt_ts_ms: -1,
            next_turn_seq: 1,
            last_applied_turn_seq: 0,
            cooldown_turns: 2,
        })
    }

    /// Restore the lower bound while rehydrating the retained ledger. Pruned entries
    /// are already covered by the inclusive watermark.
    pub fn restore_generation_floor(&mut self, receipt: &EventReceipt, stamp: i64) {
        if matches!(receipt, EventReceipt::Invalidate {generation, ..} | EventReceipt::Resume {generation, ..}
            if *generation < self.session_ref.generation)
        {
            self.generation_floor_ms = self.generation_floor_ms.max(stamp);
        }
    }

    /// Returns the validated reference for this live generation.
    pub fn session_ref(&self) -> &SessionRef {
        &self.session_ref
    }

    /// Returns the current workspace `TouchFocus` checkpoint.
    pub fn touch_focus(&self) -> TouchFocus {
        self.touch_focus
    }

    /// Restores a persisted `TouchFocus` checkpoint directly without synthetic replay.
    pub fn restore_touch_focus(&mut self, focus: TouchFocus) {
        self.touch_focus = focus;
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
