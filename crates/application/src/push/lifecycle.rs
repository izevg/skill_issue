//! Session lifecycle use cases committing session transitions before claiming update notices.

use skill_issue_domain::session::{SessionRef, TransitionOutcome};
use skill_issue_domain::update::Event as UpdateEvent;

use crate::ApplicationError;
use crate::ports::{LifecycleTransition, SessionEventMeta, StateStorePort, UpdatePort};

/// Injected ports required to process session lifecycle events.
pub struct LifecycleDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Optional updater port used for idempotent one-time session-start notices.
    pub update: Option<&'a dyn UpdatePort>,
}

/// Normalized lifecycle event emitted by a trusted host bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleEvent {
    /// Start a new root session at generation 1.
    SessionStart {
        /// Target root session reference.
        session: SessionRef,
        /// Immutable host start event identifier.
        source_id: String,
        /// Authenticated event timestamp in milliseconds.
        event_ts_ms: i64,
    },
    /// Advance generation and reset `TouchFocus` on context compaction/clear.
    CompactGeneration {
        /// Target session reference carrying `expected_gen`.
        session: SessionRef,
        /// Expected current generation before increment.
        expected_gen: u64,
        /// Immutable compaction occurrence identifier.
        source_id: String,
        /// Authenticated event timestamp in milliseconds.
        event_ts_ms: i64,
    },
    /// Fork a fresh child session with empty bindings and empty focus.
    ForkSession {
        /// Existing live parent session reference.
        parent: SessionRef,
        /// New child session reference at generation 1.
        child: SessionRef,
        /// Authenticated event timestamp in milliseconds.
        event_ts_ms: i64,
    },
    /// Permanently retire a session while preserving rolling-minute debits.
    RetireSession {
        /// Target session reference to tombstone.
        session: SessionRef,
        /// Immutable retirement event identifier.
        source_id: String,
        /// Authenticated event timestamp in milliseconds.
        event_ts_ms: i64,
    },
}

/// Outcome of applying a lifecycle event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleOutcome {
    /// Whether the event mutated the session registry.
    pub transition: TransitionOutcome,
    /// Optional one-time pending self-update notice claimed AFTER `SessionStart` commits.
    pub update_notice: Option<UpdateEvent>,
}

fn claim_notice_best_effort(
    update_port: Option<&dyn UpdatePort>,
    claim_key: &str,
) -> Option<UpdateEvent> {
    let port = update_port?;
    port.claim_pending_notice(claim_key).unwrap_or_default()
}

/// Applies one normalized lifecycle event atomically; claims update notice only AFTER commit.
pub fn handle_lifecycle_event(
    deps: &LifecycleDeps<'_>,
    event: LifecycleEvent,
) -> Result<LifecycleOutcome, ApplicationError> {
    let (cmd, claim_key) = match event {
        LifecycleEvent::SessionStart {
            session,
            source_id,
            event_ts_ms,
        } => {
            let key = format!(
                "{:?}:{:?}:{}",
                session.key.harness, session.key.host, source_id
            );
            (
                LifecycleTransition::Start(SessionEventMeta {
                    session,
                    source_id,
                    event_ts_ms,
                }),
                Some(key),
            )
        }
        LifecycleEvent::CompactGeneration {
            session,
            expected_gen,
            source_id,
            event_ts_ms,
        } => (
            LifecycleTransition::Compact {
                meta: SessionEventMeta {
                    session,
                    source_id,
                    event_ts_ms,
                },
                expected_gen,
            },
            None,
        ),
        LifecycleEvent::ForkSession {
            parent,
            child,
            event_ts_ms,
        } => (
            LifecycleTransition::Fork {
                parent,
                child,
                event_ts_ms,
            },
            None,
        ),
        LifecycleEvent::RetireSession {
            session,
            source_id,
            event_ts_ms,
        } => (
            LifecycleTransition::Retire(SessionEventMeta {
                session,
                source_id,
                event_ts_ms,
            }),
            None,
        ),
    };
    let transition = deps.store.apply_lifecycle(&cmd)?;
    let update_notice = if transition == TransitionOutcome::Applied {
        claim_key.and_then(|k| claim_notice_best_effort(deps.update, &k))
    } else {
        None
    };
    Ok(LifecycleOutcome {
        transition,
        update_notice,
    })
}
