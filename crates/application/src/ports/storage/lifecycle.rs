//! Domain transition evaluation shared by session storage adapters.

use skill_issue_domain::{
    activation::PolicyParams,
    governor::{InvocationConfig, SkipReason},
    session::{
        BindingStatus, DeliveryChannel, EventReceipt, FocusSnapshot, ScoreObservation, SessionRef,
        SessionRegistry, SkillKey, TransitionOutcome,
    },
};

use super::super::system::GlobalConfig;
use crate::ApplicationError;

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

impl From<&GlobalConfig> for SemanticControls {
    fn from(config: &GlobalConfig) -> Self {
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
    /// Resume an existing root session across unverified transcript continuity.
    Resume {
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

/// Durable result of applying an authenticated lifecycle occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleCommitOutcome {
    /// The transition committed during this call.
    Applied,
    /// The exact authenticated occurrence was committed earlier.
    CommittedReplay,
    /// The transition was rejected.
    Rejected,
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
    /// Optional single-flight owner token (`Some` when owned, `None` for pre-claim local skips).
    pub owner_token: Option<String>,
    /// Authenticated event timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Machine-readable skip/no-output reason.
    pub reason: SkipReason,
    /// True when unresolved substantive input invalidates any prior `StableAck` anchor.
    pub invalidate_anchor: bool,
    /// Drift has no accepted EMA observation and must be retained for the next score.
    pub reset_pending: bool,
}

impl LifecycleTransition {
    /// Evaluates this lifecycle transition against the registry inside the store transaction.
    pub fn apply_to(
        &self,
        reg: &mut SessionRegistry,
        now_ms: i64,
    ) -> Result<TransitionOutcome, ApplicationError> {
        match self {
            Self::Start(m) => reg
                .start_session(
                    m.session.clone(),
                    EventReceipt::Start {
                        source_id: m.source_id.clone(),
                    },
                    m.event_ts_ms,
                    now_ms,
                )
                .map_err(ApplicationError::Domain),
            Self::Compact { meta, expected_gen } => reg
                .compact_generation(
                    &meta.session,
                    *expected_gen,
                    EventReceipt::Invalidate {
                        generation: *expected_gen,
                        source_id: meta.source_id.clone(),
                    },
                    meta.event_ts_ms,
                    now_ms,
                )
                .map_err(ApplicationError::Domain),
            Self::Resume { meta, expected_gen } => reg
                .resume_session(
                    &meta.session,
                    *expected_gen,
                    EventReceipt::Resume {
                        generation: *expected_gen,
                        source_id: meta.source_id.clone(),
                    },
                    meta.event_ts_ms,
                    now_ms,
                )
                .map_err(ApplicationError::Domain),
            Self::Fork {
                parent,
                child,
                event_ts_ms,
            } => Ok(reg.fork_session(
                parent,
                child.clone(),
                EventReceipt::Fork {
                    generation: parent.generation,
                    child: child.key.clone(),
                },
                *event_ts_ms,
                now_ms,
            )),
            Self::Retire(m) => Ok(reg.retire_session(
                &m.session,
                EventReceipt::Retire {
                    generation: m.session.generation,
                    source_id: m.source_id.clone(),
                },
                m.event_ts_ms,
                now_ms,
            )),
        }
    }
}
