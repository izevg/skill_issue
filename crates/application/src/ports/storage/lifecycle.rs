//! Domain transition evaluation shared by session storage adapters.

use skill_issue_domain::{
    governor::SkipReason,
    session::{EventReceipt, SessionRef, SessionRegistry, TransitionOutcome},
};

use crate::ApplicationError;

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
